use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;

use alacritty_terminal::event::{Event, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg, State};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::tty::{self, Pty, Shell};
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, NamedColor};
use godot::classes::control::{FocusMode, MouseFilter};
use godot::classes::notify::ControlNotification;
use godot::classes::{
    Control, DisplayServer, Font, IControl, InputEvent, InputEventKey, InputEventMouseButton,
    InputEventMouseMotion, InputEventScreenDrag, InputEventScreenTouch,
};
use godot::global::{Key, MouseButton};
use godot::prelude::*;

use crate::colors::{to_godot, Palette};
use crate::keys::{self, KeyInput};
use crate::listener::Listener;
use crate::render::{Fonts, Metrics, Renderer};

const DEFAULT_FONT_SIZE: i32 = 16;
const DEFAULT_SCROLLBACK: usize = 10_000;
const MOUSE_POINTER: i32 = -1;
// Touches that move less than this are taps, in pixels.
const TAP_SLOP: f32 = 12.0;
const WHEEL_LINES: f32 = 3.0;
const SHIFT_SCROLL_KEYS: [Key; 4] = [Key::PAGEUP, Key::PAGEDOWN, Key::HOME, Key::END];
const ZOOM_STEP: i32 = 2;
const MIN_FONT_SIZE: i32 = 6;
const MAX_FONT_SIZE: i32 = 96;

type TermLock = Arc<FairMutex<Term<Listener>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct GridSize {
    columns: usize,
    lines: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// The running process: its PTY event loop thread and the channel to it.
struct Session {
    sender: EventLoopSender,
    thread: Option<JoinHandle<(EventLoop<Pty, Listener>, State)>>,
}

impl Session {
    fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for Session {
    // Joining drops the PTY, which hangs up on the process and waits for it.
    fn drop(&mut self) {
        let _ = self.sender.send(Msg::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Pointer {
    index: i32,
    start: Vector2,
    moved: bool,
}

/// A terminal emulator: runs a program in a PTY and shows its screen.
///
/// Process events arrive in [method Node._process], so the node has to be in the tree. The process
/// is stopped when the node is freed, not when it leaves the tree, since the layout reparents
/// panels.
#[derive(GodotClass)]
#[class(base = Control)]
pub struct TerminalView {
    base: Base<Control>,
    session: Option<Session>,
    // Kept after the process exits, so its last screen stays visible.
    term: Option<TermLock>,
    events: Option<Receiver<Event>>,
    exit_code: i64,
    grid_size: GridSize,
    fonts: Option<Fonts>,
    // The configured size; zoom is added on top until it changes.
    font_size: i32,
    zoom: i32,
    metrics: Metrics,
    palette: Palette,
    scrollback_lines: usize,
    cursor_shape: CursorShape,
    osc52_copy: bool,
    ignore_escape: bool,
    pointer: Option<Pointer>,
    // Scroll distance not yet worth a whole line, in pixels.
    scroll_remainder: f32,
    // Last pointer position, where mouse wheel reports go.
    pointer_position: Vector2,
}

#[godot_api]
impl IControl for TerminalView {
    fn init(base: Base<Control>) -> Self {
        Self {
            base,
            session: None,
            term: None,
            events: None,
            exit_code: -1,
            grid_size: GridSize {
                columns: 80,
                lines: 24,
            },
            fonts: None,
            font_size: DEFAULT_FONT_SIZE,
            zoom: 0,
            metrics: Metrics::default(),
            palette: Palette::default(),
            scrollback_lines: DEFAULT_SCROLLBACK,
            cursor_shape: CursorShape::Block,
            osc52_copy: true,
            ignore_escape: false,
            pointer: None,
            scroll_remainder: 0.0,
            pointer_position: Vector2::ZERO,
        }
    }

    fn ready(&mut self) {
        let mut base = self.base_mut();
        base.set_focus_mode(FocusMode::ALL);
        base.set_clip_contents(true);
        base.set_mouse_filter(MouseFilter::STOP);
        drop(base);
        if self.fonts.is_none() {
            self.use_theme_font();
        }
        self.update_metrics();
    }

    fn process(&mut self, _delta: f64) {
        let events: Vec<Event> = match &self.events {
            Some(events) => events.try_iter().collect(),
            None => return,
        };
        let mut redraw = false;
        let mut exited = false;
        for event in events {
            match event {
                Event::Wakeup => redraw = true,
                Event::PtyWrite(text) => self.write(text.into_bytes()),
                Event::Title(title) => {
                    self.signals().title_changed().emit(&GString::from(&title));
                }
                Event::ResetTitle => self.signals().title_changed().emit(&GString::new()),
                Event::Bell => self.signals().bell().emit(),
                Event::ClipboardStore(_, text) => {
                    if self.osc52_copy {
                        DisplayServer::singleton().clipboard_set(&GString::from(&text));
                    }
                }
                // Only sent when the term's config allows pasting through OSC 52.
                Event::ClipboardLoad(_, format) => {
                    let text = DisplayServer::singleton().clipboard_get().to_string();
                    self.write(format(&text).into_bytes());
                }
                Event::ColorRequest(index, format) => {
                    if let Some(term) = &self.term {
                        let rgb = self.palette.get(term.lock().colors(), index);
                        self.write(format(rgb).into_bytes());
                    }
                }
                Event::TextAreaSizeRequest(format) => {
                    let size = self.window_size();
                    self.write(format(size).into_bytes());
                }
                Event::ChildExit(status) => self.exit_code = status.code().unwrap_or(-1) as i64,
                Event::Exit => exited = true,
                Event::MouseCursorDirty | Event::CursorBlinkingChange => {}
            }
        }
        // The loop also ends without an Exit event when reading the PTY fails.
        if exited || self.session.as_ref().is_some_and(|s| s.is_finished()) {
            self.session = None;
            self.events = None;
            redraw = true;
            let code = self.exit_code;
            self.signals().exited().emit(code);
        }
        if redraw {
            self.base_mut().queue_redraw();
        }
    }

    fn draw(&mut self) {
        let size = self.base().get_size();
        let mut canvas: Gd<Control> = self.to_gd().upcast();

        let Some(term) = self.term.clone() else {
            let bg = self
                .palette
                .get(&Default::default(), NamedColor::Background as usize);
            canvas.draw_rect(Rect2::new(Vector2::ZERO, size), to_godot(bg));
            return;
        };
        let Some(fonts) = &self.fonts else {
            return;
        };
        let term = term.lock();
        let bg = self
            .palette
            .get(term.colors(), NamedColor::Background as usize);
        canvas.draw_rect(Rect2::new(Vector2::ZERO, size), to_godot(bg));

        let focused = self.base().has_focus();
        let mut renderer = Renderer {
            canvas,
            fonts,
            font_size: self.zoomed_font_size(),
            metrics: self.metrics,
            palette: &self.palette,
            origin: self.origin(),
            focused,
        };
        renderer.draw(&*term);
    }

    fn gui_input(&mut self, event: Gd<InputEvent>) {
        let event = match event.try_cast::<InputEventKey>() {
            Ok(key) => {
                if key.is_pressed() && !self.is_ignored(&key) && self.handle_key(&key) {
                    self.base_mut().accept_event();
                }
                return;
            }
            Err(event) => event,
        };
        if self.handle_pointer(event) {
            self.base_mut().accept_event();
        }
    }

    fn on_notification(&mut self, what: ControlNotification) {
        match what {
            ControlNotification::RESIZED => self.update_grid_size(),
            ControlNotification::FOCUS_ENTER | ControlNotification::FOCUS_EXIT => {
                let focused = what == ControlNotification::FOCUS_ENTER;
                self.report_focus(focused);
                self.base_mut().queue_redraw();
            }
            ControlNotification::THEME_CHANGED if self.fonts.is_none() => {
                self.use_theme_font();
                self.update_metrics();
            }
            _ => {}
        }
    }
}

#[godot_api]
impl TerminalView {
    /// The window title the program set, empty when it reset it.
    #[signal]
    fn title_changed(title: GString);

    #[signal]
    fn bell();

    /// The process ended. [param exit_code] is -1 if it was killed by a signal. Its last screen
    /// stays visible.
    #[signal]
    fn exited(exit_code: i64);

    /// Tapped or clicked without dragging. The view takes focus by itself.
    #[signal]
    fn tapped();

    /// Starts [param program] with [param args] in a new PTY, stopping the running one first. An
    /// empty program runs the user's shell ($SHELL or the login shell on Unix, PowerShell on
    /// Windows). An empty [param cwd] keeps DreamDeck's. Returns an error message, empty on
    /// success.
    #[func]
    fn start(
        &mut self,
        program: GString,
        args: PackedStringArray,
        cwd: GString,
        env: VarDictionary,
    ) -> GString {
        self.stop();

        let cwd = cwd.to_string();
        // alacritty_terminal ignores a working directory it can't change to.
        if !cwd.is_empty() && !Path::new(&cwd).is_dir() {
            return GString::from(&format!("the working directory \"{cwd}\" doesn't exist"));
        }
        // Not through tty::setup_env, which sets them for all of DreamDeck.
        let mut env_map: HashMap<String, String> = HashMap::from([
            ("TERM".to_owned(), "xterm-256color".to_owned()),
            ("COLORTERM".to_owned(), "truecolor".to_owned()),
        ]);
        for (key, value) in env.iter_shared() {
            env_map.insert(key.to_string(), value.to_string());
        }
        let program = program.to_string();
        let is_shell = program.is_empty();
        let program = if is_shell {
            default_shell()
        } else {
            Some(program)
        };
        if let Some(program) = &program {
            if let Err(e) = check_program(
                program,
                &cwd,
                env_map.get("PATH").map(String::as_str),
                is_shell,
            ) {
                return GString::from(&e);
            }
        }
        let shell = program.map(|program| {
            let args = args.as_slice().iter().map(|a| a.to_string()).collect();
            command_shell(program, args)
        });
        let options = tty::Options {
            shell,
            working_directory: (!cwd.is_empty()).then(|| PathBuf::from(cwd)),
            drain_on_exit: true,
            env: env_map,
            // Standard C runtime quoting, so arguments with spaces stay whole.
            #[cfg(windows)]
            escape_args: true,
        };

        let pty = match tty::new(&options, self.window_size(), 0) {
            Ok(pty) => pty,
            Err(e) => return GString::from(&e.to_string()),
        };
        let (sender, receiver) = mpsc::channel();
        let listener = Listener(sender);
        let term = Term::new(self.term_config(), &self.grid_size, listener.clone());
        let term: TermLock = Arc::new(FairMutex::new(term));
        let event_loop = match EventLoop::new(term.clone(), listener, pty, true, false) {
            Ok(event_loop) => event_loop,
            Err(e) => return GString::from(&e.to_string()),
        };
        let sender = event_loop.channel();
        let thread = event_loop.spawn();

        self.session = Some(Session {
            sender,
            thread: Some(thread),
        });
        self.term = Some(term);
        self.events = Some(receiver);
        self.exit_code = -1;
        self.base_mut().queue_redraw();
        GString::new()
    }

    /// Ends the process. Its screen stays visible; [signal exited] isn't emitted.
    #[func]
    fn stop(&mut self) {
        self.session = None;
        self.events = None;
    }

    #[func]
    fn is_running(&self) -> bool {
        self.session.is_some()
    }

    /// Sends [param text] to the process. With [param paste] it's sent like a paste, which
    /// programs that support bracketed paste don't run line by line; otherwise like typing, so
    /// newlines become Enter.
    #[func]
    fn write_text(&mut self, text: GString, paste: bool) {
        let text = text.to_string();
        let bracketed = paste && self.mode().contains(TermMode::BRACKETED_PASTE);
        let bytes = if bracketed {
            // Without ESC, so the text can't end the paste early.
            format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r")
        };
        self.scroll(Scroll::Bottom);
        self.write(bytes.into_bytes());
    }

    /// Handles [param event] like a key typed into the terminal. Returns whether it was used.
    #[func]
    fn send_key(&mut self, event: Gd<InputEventKey>) -> bool {
        self.handle_key(&event)
    }

    /// Whether [param event] does anything in a terminal: sends something, scrolls, pastes or
    /// zooms.
    /// Keys like F13 or Ctrl+1 do nothing.
    #[func]
    fn is_key_used(&self, event: Gd<InputEventKey>) -> bool {
        let input = key_input(&event);
        is_scroll_key(&input)
            || is_paste_key(&input)
            || zoom_key(&input).is_some()
            || keys::to_bytes(&input, TermMode::empty()).is_some()
    }

    /// Sets the faces for regular, bold, italic and bold italic text. Cells are sized by
    /// [param regular].
    #[func]
    fn set_fonts(
        &mut self,
        regular: Gd<Font>,
        bold: Gd<Font>,
        italic: Gd<Font>,
        bold_italic: Gd<Font>,
    ) {
        self.fonts = Some(Fonts {
            regular,
            bold,
            italic,
            bold_italic,
        });
        self.update_metrics();
    }

    /// Sets the configured font size. Changing it also resets the zoom.
    #[func]
    fn set_font_size(&mut self, size: i32) {
        let size = size.max(1);
        if size == self.font_size {
            return;
        }
        self.font_size = size;
        self.zoom = 0;
        self.update_metrics();
    }

    /// Sets the 16 ANSI colors followed by foreground, background and cursor.
    #[func]
    fn set_palette(&mut self, colors: PackedColorArray) {
        let Some(mut palette) = Palette::from_godot(&colors) else {
            godot_error!(
                "Terminal: The palette needs 19 colors, got {}",
                colors.len()
            );
            return;
        };
        palette.bold_is_bright = self.palette.bold_is_bright;
        self.palette = palette;
        self.base_mut().queue_redraw();
    }

    /// Draws bold text in the bright variants of the first 8 colors.
    #[func]
    fn set_bold_is_bright(&mut self, enabled: bool) {
        self.palette.bold_is_bright = enabled;
        self.base_mut().queue_redraw();
    }

    #[func]
    fn set_scrollback_lines(&mut self, lines: i32) {
        self.scrollback_lines = lines.max(0) as usize;
        self.apply_term_config();
    }

    /// 0 block, 1 underline, 2 beam. Programs can change it while they run.
    #[func]
    fn set_cursor_style(&mut self, shape: i32) {
        self.cursor_shape = match shape {
            1 => CursorShape::Underline,
            2 => CursorShape::Beam,
            _ => CursorShape::Block,
        };
        self.apply_term_config();
    }

    /// Lets programs copy to the clipboard with OSC 52.
    #[func]
    fn set_osc52_copy(&mut self, enabled: bool) {
        self.osc52_copy = enabled;
        self.apply_term_config();
    }

    /// Ignores Escape without modifiers, leaving it to DreamDeck, which toggles the menu with it.
    /// Programs still get Escape from Ctrl+[.
    #[func]
    fn set_ignore_escape(&mut self, enabled: bool) {
        self.ignore_escape = enabled;
    }
}

impl TerminalView {
    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if let Some(session) = &self.session {
            let _ = session.sender.send(Msg::Input(bytes.into()));
        }
    }

    fn mode(&self) -> TermMode {
        self.term
            .as_ref()
            .map(|term| *term.lock().mode())
            .unwrap_or_default()
    }

    fn scroll(&mut self, scroll: Scroll) {
        if let Some(term) = &self.term {
            term.lock().scroll_display(scroll);
            self.base_mut().queue_redraw();
        }
    }

    fn term_config(&self) -> Config {
        Config {
            scrolling_history: self.scrollback_lines,
            default_cursor_style: CursorStyle {
                shape: self.cursor_shape,
                blinking: false,
            },
            osc52: if self.osc52_copy {
                Osc52::OnlyCopy
            } else {
                Osc52::Disabled
            },
            ..Default::default()
        }
    }

    fn apply_term_config(&mut self) {
        let config = self.term_config();
        if let Some(term) = &self.term {
            term.lock().set_options(config);
            self.base_mut().queue_redraw();
        }
    }

    fn use_theme_font(&mut self) {
        let Some(font) = self.base().get_theme_default_font() else {
            return;
        };
        self.fonts = Some(Fonts {
            regular: font.clone(),
            bold: font.clone(),
            italic: font.clone(),
            bold_italic: font,
        });
    }

    fn zoomed_font_size(&self) -> i32 {
        (self.font_size + self.zoom).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    }

    fn zoom_font(&mut self, zoom: Zoom) {
        let before = self.zoomed_font_size();
        self.zoom = match zoom {
            Zoom::In => self.zoom + ZOOM_STEP,
            Zoom::Out => self.zoom - ZOOM_STEP,
            Zoom::Reset => 0,
        };
        // Kept within the limits, so zooming back starts right away.
        self.zoom = self.zoomed_font_size() - self.font_size;
        if self.zoomed_font_size() != before {
            self.update_metrics();
        }
    }

    fn update_metrics(&mut self) {
        if let Some(fonts) = &self.fonts {
            self.metrics = Metrics::measure(&fonts.regular, self.zoomed_font_size());
        }
        self.update_grid_size();
        self.base_mut().queue_redraw();
    }

    fn update_grid_size(&mut self) {
        let size = self.base().get_size();
        // Hidden or not laid out yet: keep the last size, 80x24 at first.
        if size.x < 1.0 || size.y < 1.0 {
            return;
        }
        let grid_size = GridSize {
            columns: (size.x / self.metrics.cell_width).floor().max(2.0) as usize,
            lines: (size.y / self.metrics.cell_height).floor().max(1.0) as usize,
        };
        let changed = grid_size != self.grid_size;
        self.grid_size = grid_size;
        if changed {
            if let Some(term) = &self.term {
                term.lock().resize(grid_size);
            }
            if let Some(session) = &self.session {
                let _ = session.sender.send(Msg::Resize(self.window_size()));
            }
        }
        // The padding changes with every resize, not just with the grid.
        self.base_mut().queue_redraw();
    }

    fn window_size(&self) -> WindowSize {
        WindowSize {
            num_lines: self.grid_size.lines as u16,
            num_cols: self.grid_size.columns as u16,
            cell_width: self.metrics.cell_width as u16,
            cell_height: self.metrics.cell_height as u16,
        }
    }

    // Top left of the grid: the leftover pixels are split evenly around it.
    fn origin(&self) -> Vector2 {
        let size = self.base().get_size();
        let grid = Vector2::new(
            self.grid_size.columns as f32 * self.metrics.cell_width,
            self.grid_size.lines as f32 * self.metrics.cell_height,
        );
        let padding = ((size - grid) / 2.0).floor();
        Vector2::new(padding.x.max(0.0), padding.y.max(0.0))
    }

    fn report_focus(&self, focused: bool) {
        if let Some(term) = &self.term {
            let mut term = term.lock();
            term.is_focused = focused;
            if !term.mode().contains(TermMode::FOCUS_IN_OUT) {
                return;
            }
        }
        self.write(if focused {
            &b"\x1b[I"[..]
        } else {
            &b"\x1b[O"[..]
        });
    }

    // Escape left to DreamDeck, only when typed: an action still sends it.
    fn is_ignored(&self, event: &Gd<InputEventKey>) -> bool {
        self.ignore_escape
            && event.get_keycode() == Key::ESCAPE
            && !(event.is_shift_pressed()
                || event.is_ctrl_pressed()
                || event.is_alt_pressed()
                || event.is_meta_pressed())
    }

    // Returns whether the key was used.
    fn handle_key(&mut self, event: &Gd<InputEventKey>) -> bool {
        let input = key_input(event);
        // Also after the program exited, while its last screen is shown.
        if let Some(zoom) = zoom_key(&input) {
            self.zoom_font(zoom);
            return true;
        }
        if self.session.is_none() {
            return false;
        }
        let mode = self.mode();

        if is_scroll_key(&input) && !mode.contains(TermMode::ALT_SCREEN) {
            self.scroll(match input.key {
                Key::PAGEUP => Scroll::PageUp,
                Key::PAGEDOWN => Scroll::PageDown,
                Key::HOME => Scroll::Top,
                _ => Scroll::Bottom,
            });
            return true;
        }
        if is_paste_key(&input) {
            let text = DisplayServer::singleton().clipboard_get();
            self.write_text(text, true);
            return true;
        }

        // Modifiers alone send nothing, but they're still the terminal's keys.
        let Some(bytes) = keys::to_bytes(&input, mode) else {
            return true;
        };
        self.scroll(Scroll::Bottom);
        self.write(bytes);
        true
    }

    // Returns whether the event was used.
    fn handle_pointer(&mut self, event: Gd<InputEvent>) -> bool {
        // Mouse events emulated from touch would duplicate the touch events.
        let emulated = event.get_device() == InputEvent::DEVICE_ID_EMULATION;
        let event = match event.try_cast::<InputEventScreenTouch>() {
            Ok(touch) => {
                self.pointer_button(touch.get_index(), touch.is_pressed(), touch.get_position());
                return true;
            }
            Err(event) => event,
        };
        let event = match event.try_cast::<InputEventScreenDrag>() {
            Ok(drag) => {
                self.pointer_moved(drag.get_index(), drag.get_position(), drag.get_relative());
                return true;
            }
            Err(event) => event,
        };
        if emulated {
            return false;
        }
        let event = match event.try_cast::<InputEventMouseButton>() {
            Ok(button) => {
                let pressed = button.is_pressed();
                let position = button.get_position();
                self.pointer_position = position;
                match button.get_button_index() {
                    MouseButton::LEFT => self.pointer_button(MOUSE_POINTER, pressed, position),
                    MouseButton::WHEEL_UP | MouseButton::WHEEL_DOWN if pressed => {
                        let up = button.get_button_index() == MouseButton::WHEEL_UP;
                        // The factor is the fraction of a notch on smooth-scrolling devices.
                        let factor = if button.get_factor() > 0.0 {
                            button.get_factor()
                        } else {
                            1.0
                        };
                        let pixels = factor * WHEEL_LINES * self.metrics.cell_height;
                        self.scroll_pixels(if up { pixels } else { -pixels });
                    }
                    _ => return false,
                }
                return true;
            }
            Err(event) => event,
        };
        if let Ok(motion) = event.try_cast::<InputEventMouseMotion>() {
            self.pointer_moved(MOUSE_POINTER, motion.get_position(), motion.get_relative());
            return true;
        }
        false
    }

    fn pointer_button(&mut self, index: i32, pressed: bool, position: Vector2) {
        self.pointer_position = position;
        if pressed {
            if self.pointer.is_none() {
                self.pointer = Some(Pointer {
                    index,
                    start: position,
                    moved: false,
                });
                self.scroll_remainder = 0.0;
            }
            return;
        }
        let Some(pointer) = self.pointer.take_if(|p| p.index == index) else {
            return;
        };
        if !pointer.moved {
            self.base_mut().grab_focus();
            self.signals().tapped().emit();
        }
    }

    fn pointer_moved(&mut self, index: i32, position: Vector2, relative: Vector2) {
        let Some(pointer) = self.pointer.as_mut().filter(|p| p.index == index) else {
            return;
        };
        self.pointer_position = position;
        if !pointer.moved {
            if position.distance_to(pointer.start) < TAP_SLOP {
                return;
            }
            pointer.moved = true;
            // The distance before the slop was passed scrolls too, so the content follows the
            // finger from where it was pressed.
            let total = position.y - pointer.start.y;
            self.scroll_pixels(total);
            return;
        }
        self.scroll_pixels(relative.y);
    }

    // Positive scrolls back into the history, like dragging the content down.
    fn scroll_pixels(&mut self, pixels: f32) {
        self.scroll_remainder += pixels;
        let lines = (self.scroll_remainder / self.metrics.cell_height).trunc();
        if lines == 0.0 {
            return;
        }
        self.scroll_remainder -= lines * self.metrics.cell_height;
        self.scroll_lines(lines as i32);
    }

    fn scroll_lines(&mut self, lines: i32) {
        let mode = self.mode();
        let count = lines.unsigned_abs() as usize;
        if mode.intersects(TermMode::MOUSE_MODE) {
            let button = if lines > 0 { 64 } else { 65 };
            if let Some(report) = self.wheel_report(button, mode) {
                self.write(report.repeat(count));
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            // Like Alacritty: pagers and editors on the alternate screen get arrow keys.
            let letter = if lines > 0 { b'A' } else { b'B' };
            let prefix = if mode.contains(TermMode::APP_CURSOR) {
                b'O'
            } else {
                b'['
            };
            self.write([0x1b, prefix, letter].repeat(count));
        } else {
            self.scroll(Scroll::Delta(lines));
        }
    }

    fn wheel_report(&self, button: u8, mode: TermMode) -> Option<Vec<u8>> {
        let cell = (self.pointer_position - self.origin())
            / Vector2::new(self.metrics.cell_width, self.metrics.cell_height);
        let column = (cell.x.max(0.0) as usize).min(self.grid_size.columns - 1) + 1;
        let line = (cell.y.max(0.0) as usize).min(self.grid_size.lines - 1) + 1;
        if mode.contains(TermMode::SGR_MOUSE) {
            return Some(format!("\x1b[<{button};{column};{line}M").into_bytes());
        }
        // The legacy encoding can't go past 223.
        let encode = |v: usize| u8::try_from(v + 32).ok();
        Some(vec![
            0x1b,
            b'[',
            b'M',
            button + 32,
            encode(column)?,
            encode(line)?,
        ])
    }
}

// When spawning fails, alacritty_terminal leaves its SIGCHLD handler registered on a closed socket,
// and the next child exit kills DreamDeck with SIGPIPE. Spawning sh practically never fails (only
// when out of processes or memory); it reports what check_program doesn't catch and exits with 126
// or 127.
#[cfg(unix)]
fn command_shell(program: String, args: Vec<String>) -> Shell {
    let mut sh_args = vec!["-c".to_owned(), r#"exec "$0" "$@""#.to_owned(), program];
    sh_args.extend(args);
    Shell::new("/bin/sh".to_owned(), sh_args)
}

#[cfg(not(unix))]
fn command_shell(program: String, args: Vec<String>) -> Shell {
    Shell::new(program, args)
}

/// The program for an empty command. Resolved here on Unix rather than by alacritty_terminal, which
/// fails to spawn an empty $SHELL (see [`command_shell`]).
#[cfg(unix)]
fn default_shell() -> Option<String> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .or_else(login_shell)
        .unwrap_or_else(|| "/bin/sh".to_owned());
    Some(shell)
}

/// PowerShell, chosen by alacritty_terminal.
#[cfg(not(unix))]
fn default_shell() -> Option<String> {
    None
}

#[cfg(unix)]
fn login_shell() -> Option<String> {
    use std::ffi::CStr;

    let mut buf = vec![0 as libc::c_char; 4096];
    // SAFETY: passwd is plain data; getpwuid_r fills it with pointers into buf.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: all pointers are valid for the call and buf's length is passed along.
    let status = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut pw,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() || pw.pw_shell.is_null() {
        return None;
    }
    // SAFETY: pw_shell points to a NUL-terminated string in buf, which is still alive.
    let shell = unsafe { CStr::from_ptr(pw.pw_shell) }
        .to_string_lossy()
        .into_owned();
    (!shell.is_empty()).then_some(shell)
}

/// Checks that `program` exists and is executable, so the common mistakes get a clear message.
/// `path` is the PATH the program gets, if it differs from DreamDeck's.
#[cfg(unix)]
fn check_program(
    program: &str,
    cwd: &str,
    path: Option<&str>,
    is_shell: bool,
) -> Result<(), String> {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    let what = if is_shell { "your shell " } else { "" };
    let is_executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };

    let found = if program.contains('/') {
        // Relative paths start from the working directory the program gets.
        is_executable(&Path::new(cwd).join(program))
    } else {
        let paths = path
            .map(OsString::from)
            .or_else(|| std::env::var_os("PATH"));
        paths.is_some_and(|paths| {
            std::env::split_paths(&paths).any(|dir| is_executable(&dir.join(program)))
        })
    };
    if found {
        Ok(())
    } else {
        Err(format!(
            "{what}\"{program}\" wasn't found or isn't executable"
        ))
    }
}

#[cfg(not(unix))]
fn check_program(
    _program: &str,
    _cwd: &str,
    _path: Option<&str>,
    _is_shell: bool,
) -> Result<(), String> {
    Ok(())
}

fn key_input(event: &Gd<InputEventKey>) -> KeyInput {
    KeyInput {
        key: event.get_keycode(),
        unicode: event.get_unicode(),
        shift: event.is_shift_pressed(),
        ctrl: event.is_ctrl_pressed(),
        alt: event.is_alt_pressed(),
        meta: event.is_meta_pressed(),
    }
}

// Scrolls the scrollback instead, outside the alternate screen.
fn is_scroll_key(input: &KeyInput) -> bool {
    input.shift && !input.ctrl && SHIFT_SCROLL_KEYS.contains(&input.key)
}

fn is_paste_key(input: &KeyInput) -> bool {
    input.shift && input.ctrl && input.key == Key::V
}

enum Zoom {
    In,
    Out,
    Reset,
}

// Ctrl+= or Ctrl++, Ctrl+- and Ctrl+0, like other terminals. Ctrl+Shift+- still sends Ctrl+_.
fn zoom_key(input: &KeyInput) -> Option<Zoom> {
    if !input.ctrl || input.alt || input.meta {
        return None;
    }
    match input.key {
        Key::EQUAL | Key::PLUS | Key::KP_ADD => Some(Zoom::In),
        Key::MINUS if !input.shift => Some(Zoom::Out),
        Key::KP_SUBTRACT => Some(Zoom::Out),
        Key::KEY_0 if !input.shift => Some(Zoom::Reset),
        _ => None,
    }
}
