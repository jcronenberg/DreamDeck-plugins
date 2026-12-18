use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, KeyCode, KeyEvent};
use godot::global::Key;
use godot::prelude::*;

const DEVICE_NAME: &str = "DreamDeck Native Keyboard";

/// Godot keycodes and the Linux keys they're typed with. Godot's keycodes are
/// layout dependent, so this only types correctly with a US system layout.
const KEY_MAP: &[(Key, KeyCode)] = &[
    (Key::A, KeyCode::KEY_A),
    (Key::B, KeyCode::KEY_B),
    (Key::C, KeyCode::KEY_C),
    (Key::D, KeyCode::KEY_D),
    (Key::E, KeyCode::KEY_E),
    (Key::F, KeyCode::KEY_F),
    (Key::G, KeyCode::KEY_G),
    (Key::H, KeyCode::KEY_H),
    (Key::I, KeyCode::KEY_I),
    (Key::J, KeyCode::KEY_J),
    (Key::K, KeyCode::KEY_K),
    (Key::L, KeyCode::KEY_L),
    (Key::M, KeyCode::KEY_M),
    (Key::N, KeyCode::KEY_N),
    (Key::O, KeyCode::KEY_O),
    (Key::P, KeyCode::KEY_P),
    (Key::Q, KeyCode::KEY_Q),
    (Key::R, KeyCode::KEY_R),
    (Key::S, KeyCode::KEY_S),
    (Key::T, KeyCode::KEY_T),
    (Key::U, KeyCode::KEY_U),
    (Key::V, KeyCode::KEY_V),
    (Key::W, KeyCode::KEY_W),
    (Key::X, KeyCode::KEY_X),
    (Key::Y, KeyCode::KEY_Y),
    (Key::Z, KeyCode::KEY_Z),
    (Key::KEY_0, KeyCode::KEY_0),
    (Key::KEY_1, KeyCode::KEY_1),
    (Key::KEY_2, KeyCode::KEY_2),
    (Key::KEY_3, KeyCode::KEY_3),
    (Key::KEY_4, KeyCode::KEY_4),
    (Key::KEY_5, KeyCode::KEY_5),
    (Key::KEY_6, KeyCode::KEY_6),
    (Key::KEY_7, KeyCode::KEY_7),
    (Key::KEY_8, KeyCode::KEY_8),
    (Key::KEY_9, KeyCode::KEY_9),
    (Key::QUOTELEFT, KeyCode::KEY_GRAVE),
    (Key::MINUS, KeyCode::KEY_MINUS),
    (Key::EQUAL, KeyCode::KEY_EQUAL),
    (Key::BRACKETLEFT, KeyCode::KEY_LEFTBRACE),
    (Key::BRACKETRIGHT, KeyCode::KEY_RIGHTBRACE),
    (Key::BACKSLASH, KeyCode::KEY_BACKSLASH),
    (Key::SEMICOLON, KeyCode::KEY_SEMICOLON),
    (Key::APOSTROPHE, KeyCode::KEY_APOSTROPHE),
    (Key::COMMA, KeyCode::KEY_COMMA),
    (Key::PERIOD, KeyCode::KEY_DOT),
    (Key::SLASH, KeyCode::KEY_SLASH),
    (Key::SPACE, KeyCode::KEY_SPACE),
    (Key::ESCAPE, KeyCode::KEY_ESC),
    (Key::TAB, KeyCode::KEY_TAB),
    (Key::BACKSPACE, KeyCode::KEY_BACKSPACE),
    (Key::ENTER, KeyCode::KEY_ENTER),
    (Key::INSERT, KeyCode::KEY_INSERT),
    (Key::DELETE, KeyCode::KEY_DELETE),
    (Key::HOME, KeyCode::KEY_HOME),
    (Key::END, KeyCode::KEY_END),
    (Key::PAGEUP, KeyCode::KEY_PAGEUP),
    (Key::PAGEDOWN, KeyCode::KEY_PAGEDOWN),
    (Key::LEFT, KeyCode::KEY_LEFT),
    (Key::UP, KeyCode::KEY_UP),
    (Key::RIGHT, KeyCode::KEY_RIGHT),
    (Key::DOWN, KeyCode::KEY_DOWN),
    (Key::SHIFT, KeyCode::KEY_LEFTSHIFT),
    (Key::CTRL, KeyCode::KEY_LEFTCTRL),
    (Key::ALT, KeyCode::KEY_LEFTALT),
    (Key::META, KeyCode::KEY_LEFTMETA),
    (Key::F1, KeyCode::KEY_F1),
    (Key::F2, KeyCode::KEY_F2),
    (Key::F3, KeyCode::KEY_F3),
    (Key::F4, KeyCode::KEY_F4),
    (Key::F5, KeyCode::KEY_F5),
    (Key::F6, KeyCode::KEY_F6),
    (Key::F7, KeyCode::KEY_F7),
    (Key::F8, KeyCode::KEY_F8),
    (Key::F9, KeyCode::KEY_F9),
    (Key::F10, KeyCode::KEY_F10),
    (Key::F11, KeyCode::KEY_F11),
    (Key::F12, KeyCode::KEY_F12),
    // Not KEY_SYSRQ like PC keyboards: with Alt locked, the kernel would treat the
    // following keys as magic SysRq commands. xkb maps KEY_PRINT to Print as well.
    (Key::PRINT, KeyCode::KEY_PRINT),
    (Key::SCROLLLOCK, KeyCode::KEY_SCROLLLOCK),
    (Key::PAUSE, KeyCode::KEY_PAUSE),
    (Key::VOLUMEMUTE, KeyCode::KEY_MUTE),
    (Key::VOLUMEDOWN, KeyCode::KEY_VOLUMEDOWN),
    (Key::VOLUMEUP, KeyCode::KEY_VOLUMEUP),
    // Godot's play key is the play/pause toggle media keys send.
    (Key::MEDIAPLAY, KeyCode::KEY_PLAYPAUSE),
    (Key::MEDIASTOP, KeyCode::KEY_STOPCD),
    (Key::MEDIAPREVIOUS, KeyCode::KEY_PREVIOUSSONG),
    (Key::MEDIANEXT, KeyCode::KEY_NEXTSONG),
];

fn to_linux_key(key: Key) -> Option<KeyCode> {
    KEY_MAP
        .iter()
        .find(|(godot_key, _)| *godot_key == key)
        .map(|(_, linux_key)| *linux_key)
}

/// A uinput virtual keyboard that types Godot key events system-wide.
#[derive(GodotClass)]
#[class(base=RefCounted, init)]
pub struct NativeKeyboardDevice {
    device: Option<VirtualDevice>,

    base: Base<RefCounted>,
}

#[godot_api]
impl NativeKeyboardDevice {
    /// Creates the virtual keyboard. Returns an empty string on success,
    /// otherwise the error.
    #[func]
    fn open(&mut self) -> GString {
        if self.device.is_some() {
            return GString::new();
        }

        let mut keys = AttributeSet::<KeyCode>::new();
        for (_, linux_key) in KEY_MAP {
            keys.insert(*linux_key);
        }

        let device = VirtualDevice::builder()
            .and_then(|builder| builder.name(DEVICE_NAME).with_keys(&keys))
            .and_then(|builder| builder.build());

        match device {
            Ok(device) => {
                self.device = Some(device);
                GString::new()
            }
            Err(err) => GString::from(&format!("{err}")),
        }
    }

    /// Removes the virtual keyboard. The kernel releases any keys still held.
    #[func]
    fn close(&mut self) {
        self.device = None;
    }

    #[func]
    fn is_open(&self) -> bool {
        self.device.is_some()
    }

    /// Presses or releases `key`. Returns false if the device isn't open, the
    /// key has no Linux equivalent or writing the event failed.
    #[func]
    fn send_key(&mut self, key: Key, pressed: bool) -> bool {
        let Some(device) = self.device.as_mut() else {
            return false;
        };
        let Some(linux_key) = to_linux_key(key) else {
            return false;
        };

        device
            .emit(&[*KeyEvent::new(linux_key, pressed as i32)])
            .is_ok()
    }
}
