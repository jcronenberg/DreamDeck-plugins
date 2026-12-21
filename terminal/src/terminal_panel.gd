class_name TerminalPanel
extends PluginSceneBase
## A terminal emulator.
##
## The [code]TerminalView[/code] from the GDExtension runs the program and draws its screen; this
## panel configures it, starts the program and shows when it has exited.

enum OnExit { KEEP, RESTART }

const FONT_UPRIGHT: FontFile = preload("res://plugins/terminal/fonts/JetBrainsMono-Variable.ttf")
const FONT_ITALIC: FontFile = preload(
	"res://plugins/terminal/fonts/JetBrainsMono-Italic-Variable.ttf"
)
const REGULAR_WEIGHT: int = 400
const BOLD_WEIGHT: int = 700
# Synthetic bold and italic for a font file, which has only one face.
const EMBOLDEN: float = 0.6
const ITALIC_SLANT: float = 0.2
const FONT_FILTERS: Array[String] = ["*.ttf, *.otf, *.woff, *.woff2 ; Fonts"]
# Names SystemFont resolves to an installed font itself.
const GENERIC_FONTS: Array[String] = ["monospace", "sans-serif", "serif", "cursive", "fantasy"]
const CURSOR_STYLES: Dictionary = {"Block": 0, "Underline": 1, "Beam": 2}
const ON_EXIT_CHOICES: Dictionary = {"Keep the screen": OnExit.KEEP, "Restart": OnExit.RESTART}
# A program that exits sooner isn't restarted, so a failing command doesn't restart in a loop.
const MIN_RESTART_RUNTIME_MSEC: int = 2000
# Settings that only apply when the program starts.
const PROCESS_KEYS: Array[String] = ["command", "working_directory", "startup_input"]
# Shown on the Colors tab; custom_colors has its own editor there.
const COLOR_KEYS: Array[String] = ["color_scheme", "bold_is_bright"]
const BELL_FLASH_COLOR: Color = Color(1.6, 1.6, 1.6)
const BELL_FLASH_TIME: float = 0.25

static var _panels: Array[TerminalPanel] = []
# Set while the on-screen keyboard is open because a terminal was tapped.
static var _opened_keyboard: bool = false

var _view: Control = TerminalNative.new_view()
var _message: PanelContainer = PanelContainer.new()
var _message_label: Label = Label.new()
var _panel_name: String = ""
# The process settings the program was started with.
var _process_settings: Dictionary = {}
var _configured: bool = false
var _start_time: int = 0
var _font_key: Array = []


func _init() -> void:
	config.add_string(
		"Name",
		"name",
		"",
		(
			'Lets buttons type into this terminal with the actions "Send text to terminal" and'
			+ ' "Send keys to terminal".'
		)
	)
	config.add_string(
		"Command",
		"command",
		"",
		(
			"The program to run with its arguments, e.g. htop -d 10. Quote arguments that contain"
			+ " spaces. It doesn't go through a shell. Empty runs your shell."
		)
	)
	config.add_string(
		"Working directory", "working_directory", "", "Empty for your home directory."
	)
	config.add_string(
		"Startup input",
		"startup_input",
		"",
		"Typed after the program starts, followed by Enter, e.g. a command for the shell."
	)
	config.add_dict("When the program exits", "on_exit", OnExit.KEEP, ON_EXIT_CHOICES)
	config.add_int_slider(
		"Font size",
		"font_size",
		16,
		6,
		48,
		"Ctrl+Plus and Ctrl+Minus zoom in and out until Ctrl+0 or a change here."
	)
	config.add_file_path(
		"Font file", "font_file", "", "Empty for the system font below.", FONT_FILTERS
	)
	config.add_string(
		"System font",
		"system_font",
		"",
		(
			"Name of an installed font, e.g. DejaVu Sans Mono. Empty for the built-in JetBrains"
			+ " Mono, which is also used when the font isn't installed."
		)
	)
	config.add_string_array(
		"Color scheme",
		"color_scheme",
		TerminalColorSchemes.DEFAULT,
		TerminalColorSchemes.get_names(),
		"Editing a color switches to Custom."
	)
	config.add_bool("Bold text in bright colors", "bold_is_bright", false)
	config.add_string_list(
		"Custom colors", "custom_colors", TerminalColorSchemes.get_hex(TerminalColorSchemes.DEFAULT)
	)
	config.add_dict("Cursor", "cursor_style", 0, CURSOR_STYLES)
	config.add_int("Scrollback lines", "scrollback_lines", 10000)
	config.add_bool(
		"Programs can copy to the clipboard",
		"osc52_copy",
		true,
		"Allows OSC 52, which e.g. tmux and Neovim use to copy, also over SSH."
	)
	config.add_bool(
		"Focus when shown",
		"focus_on_show",
		true,
		'Takes the keyboard focus when the panel is switched to, e.g. with "Switch panel".'
	)
	config.add_bool(
		"Keep the keyboard focus",
		"keep_focus",
		true,
		"Takes the focus back when something other than a text field takes it, e.g. a button."
	)
	config.add_bool(
		"Open the on-screen keyboard",
		"open_keyboard",
		true,
		'On tap, when "Auto-open on-screen keyboard" is on in the DreamDeck settings.'
	)
	config.add_bool(
		"Ignore Escape",
		"ignore_escape",
		false,
		(
			"Leaves Escape to DreamDeck, e.g. to toggle the menu. Programs still get it from Ctrl+["
			+ ' and from the action "Send keys to terminal".'
		)
	)


func _ready() -> void:
	_view.set_anchors_preset(PRESET_FULL_RECT)
	# Deferred: their handlers call back into the view.
	_view.tapped.connect(_on_view_tapped, CONNECT_DEFERRED)
	_view.exited.connect(_on_view_exited, CONNECT_DEFERRED)
	_view.bell.connect(_on_view_bell)
	_view.focus_exited.connect(_on_view_focus_exited)
	add_child(_view)
	_setup_message()
	if GlobalSignals.get_edit_state():
		_on_entered_edit_mode()
	super()


func _enter_tree() -> void:
	_panels.append(self)
	_update_action_names()


func _exit_tree() -> void:
	_panels.erase(self)
	if get_tree().process_frame.is_connected(_on_frame_while_held):
		get_tree().process_frame.disconnect(_on_frame_while_held)
	_update_action_names()


func handle_config() -> void:
	var data: Dictionary = config.get_as_dict()
	_apply_appearance(data)

	if data["name"] != _panel_name:
		_panel_name = data["name"]
		_update_action_names()

	var process_settings: Dictionary = {}
	for key in PROCESS_KEYS:
		process_settings[key] = data[key]
	if not _configured:
		_configured = true
		_process_settings = process_settings
		# Deferred, so the view has its size and starts with the right number of rows.
		_start.call_deferred()
		return
	if process_settings == _process_settings:
		return
	_process_settings = process_settings
	if (
		_view.is_running()
		and not await DialogHelper.confirm(
			"Restart the program to apply the new settings?", "Terminal", "Restart"
		)
	):
		return
	_start()


func edit_config() -> void:
	var general: Config = Config.new()
	var colors: Config = Config.new()
	# Page configs share the objects of the real one, which gets the values on confirm.
	for object: Config.ConfigObject in config.get_objects():
		if object.get_key() in COLOR_KEYS:
			colors.add_object(object)
		elif object.get_key() != "custom_colors":
			general.add_object(object)
	var general_editor: Config.ConfigEditor = general.generate_editor()
	general_editor.name = "Terminal"
	var custom_colors: Array[String] = []
	custom_colors.assign(config.get_as_dict()["custom_colors"])
	var color_settings: TerminalColorSettings = TerminalColorSettings.new(colors, custom_colors)
	color_settings.name = "Colors"

	PopupManager.init_popup(
		[general_editor, color_settings],
		func apply_and_save() -> void:
			var values: Dictionary = general_editor.serialize()
			values.merge(color_settings.serialize())
			config.apply_dict(values)
			config.save()
	)


## Types [param text] into the terminal, like pasting it, and starts the program again if it has
## exited. Returns whether the program runs.
func send_text(text: String, press_enter: bool) -> bool:
	if not _view.is_running():
		_start()
		if not _view.is_running():
			return false
	_view.write_text(text, true)
	if press_enter:
		_view.write_text("\n", false)
	return true


## Presses [param events] in the terminal. Returns false if the program has exited, as keys like
## Ctrl+C or q would stop it again right after a restart.
func send_keys(events: Array[InputEventKey]) -> bool:
	if not _view.is_running():
		return false
	for event: InputEventKey in events:
		_view.send_key(event)
	return true


## Whether [param event] does anything in a terminal; keys like F13 or Ctrl+1 don't.
func is_key_used(event: InputEventKey) -> bool:
	return _view.is_key_used(event)


## The panel named [param panel_name], null if there is none.
static func find_panel(panel_name: String) -> TerminalPanel:
	if panel_name.is_empty():
		return null
	for panel in _panels:
		if panel._panel_name == panel_name:
			return panel
	return null


func scene_show() -> void:
	super()
	if config.get_as_dict()["focus_on_show"] and not GlobalSignals.get_edit_state():
		# Deferred: the panel is still becoming visible.
		_view.grab_focus.call_deferred()


func _on_entered_edit_mode() -> void:
	_view.release_focus()
	_view.focus_mode = FOCUS_NONE
	_view.mouse_filter = MOUSE_FILTER_IGNORE


func _on_exited_edit_mode() -> void:
	_view.focus_mode = FOCUS_ALL
	_view.mouse_filter = MOUSE_FILTER_STOP


func _start() -> void:
	var cwd: String = _process_settings["working_directory"]
	if cwd.is_empty():
		cwd = OS.get_environment("USERPROFILE" if OS.get_name() == "Windows" else "HOME")
	var args: Array = BuiltinController.split_command(_process_settings["command"])
	var program: String = "" if args.is_empty() else args.pop_front()
	var error: String = _view.start(program, PackedStringArray(args), cwd, {})
	if not error.is_empty():
		_show_message("Couldn't start the program: %s\nTap to try again." % error)
		return

	_message.hide()
	_start_time = Time.get_ticks_msec()
	var startup_input: String = _process_settings["startup_input"]
	if not startup_input.is_empty():
		_view.write_text(startup_input + "\n", false)


func _apply_appearance(data: Dictionary) -> void:
	var font_key: Array = [data["font_file"], data["system_font"]]
	if font_key != _font_key:
		_font_key = font_key
		_apply_font(data["font_file"], data["system_font"])
	_view.set_font_size(int(data["font_size"]))

	if (
		data["color_scheme"] == TerminalColorSchemes.CUSTOM
		and not TerminalColorSchemes.is_complete(data["custom_colors"])
	):
		push_warning("Terminal: Invalid or missing custom colors, using the default ones for them.")
	_view.set_palette(TerminalColorSchemes.get_colors(data["color_scheme"], data["custom_colors"]))
	_view.set_bold_is_bright(data["bold_is_bright"])
	_view.set_cursor_style(int(data["cursor_style"]))
	_view.set_scrollback_lines(int(data["scrollback_lines"]))
	_view.set_osc52_copy(data["osc52_copy"])
	_view.set_ignore_escape(data["ignore_escape"])


func _apply_font(font_file: String, system_font: String) -> void:
	if not font_file.is_empty():
		var font: FontFile = FontFile.new()
		var error: Error = font.load_dynamic_font(font_file)
		if error == OK:
			_view.set_fonts(
				font,
				_synthetic_face(font, EMBOLDEN, 0.0),
				_synthetic_face(font, 0.0, ITALIC_SLANT),
				_synthetic_face(font, EMBOLDEN, ITALIC_SLANT)
			)
			return
		push_error("Terminal: Couldn't load the font %s: %s" % [font_file, error_string(error)])

	if not system_font.is_empty():
		if _is_font_installed(system_font):
			_view.set_fonts(
				_system_face(system_font, REGULAR_WEIGHT, false),
				_system_face(system_font, BOLD_WEIGHT, false),
				_system_face(system_font, REGULAR_WEIGHT, true),
				_system_face(system_font, BOLD_WEIGHT, true)
			)
			return
		# SystemFont would fall back to a font that may not be monospace.
		push_warning(
			'Terminal: The font "%s" isn\'t installed, using the built-in one.' % system_font
		)

	_view.set_fonts(
		_weighted_face(FONT_UPRIGHT, REGULAR_WEIGHT),
		_weighted_face(FONT_UPRIGHT, BOLD_WEIGHT),
		_weighted_face(FONT_ITALIC, REGULAR_WEIGHT),
		_weighted_face(FONT_ITALIC, BOLD_WEIGHT)
	)


static func _is_font_installed(font_name: String) -> bool:
	var lower_name: String = font_name.to_lower()
	if lower_name in GENERIC_FONTS:
		return true
	for installed: String in OS.get_system_fonts():
		if installed.to_lower() == lower_name:
			return true
	return false


func _weighted_face(font: Font, weight: int) -> FontVariation:
	var face: FontVariation = FontVariation.new()
	face.base_font = font
	var weight_tag: int = TextServerManager.get_primary_interface().name_to_tag("weight")
	face.variation_opentype = {weight_tag: weight}
	return face


func _synthetic_face(font: Font, embolden: float, slant: float) -> FontVariation:
	var face: FontVariation = FontVariation.new()
	face.base_font = font
	face.variation_embolden = embolden
	face.variation_transform = Transform2D(Vector2(1.0, slant), Vector2(0.0, 1.0), Vector2.ZERO)
	return face


func _system_face(font_name: String, weight: int, italic: bool) -> SystemFont:
	var face: SystemFont = SystemFont.new()
	face.font_names = PackedStringArray([font_name])
	face.font_weight = weight
	face.font_italic = italic
	return face


func _setup_message() -> void:
	var style: StyleBoxFlat = StyleBoxFlat.new()
	style.bg_color = Color(0, 0, 0, 0.75)
	style.set_content_margin_all(8)
	_message.add_theme_stylebox_override("panel", style)
	_message.mouse_filter = MOUSE_FILTER_IGNORE
	_message.grow_vertical = GROW_DIRECTION_BEGIN
	_message.set_anchors_and_offsets_preset(PRESET_BOTTOM_WIDE)
	_message_label.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
	_message_label.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	_message.add_child(_message_label)
	_message.hide()
	add_child(_message)


func _show_message(text: String) -> void:
	_message_label.text = text
	_message.show()


func _on_view_tapped() -> void:
	if not _view.is_running():
		_start()
		return
	if (
		config.get_as_dict()["open_keyboard"]
		and ConfigLoader.get_config()["osk_auto_open"]
		and not OnscreenKeyboard.is_open()
	):
		OnscreenKeyboard.open()
		_opened_keyboard = true


func _on_view_exited(exit_code: int) -> void:
	var runtime: int = Time.get_ticks_msec() - _start_time
	if (
		int(config.get_as_dict()["on_exit"]) == OnExit.RESTART
		and runtime >= MIN_RESTART_RUNTIME_MSEC
	):
		_start()
		return
	_show_message("The program exited with code %d. Tap to restart." % exit_code)


func _on_view_bell() -> void:
	var tween: Tween = create_tween()
	tween.tween_property(_view, "modulate", Color.WHITE, BELL_FLASH_TIME).from(BELL_FLASH_COLOR)


func _on_view_focus_exited() -> void:
	# Deferred, so the new focus owner is known.
	_after_focus_exited.call_deferred()


func _after_focus_exited() -> void:
	if not is_inside_tree():
		return
	var focus_owner: Control = get_viewport().gui_get_focus_owner()
	if focus_owner and _takes_typing(focus_owner):
		return
	if (
		config.get_as_dict()["keep_focus"]
		and is_visible_in_tree()
		and _view.focus_mode != FOCUS_NONE
		and not GlobalSignals.get_edit_state()
	):
		# Waits for the release: a button that loses the focus while held cancels its press.
		# Polled, as a popup opened by the press gets the release event.
		if Input.is_mouse_button_pressed(MOUSE_BUTTON_LEFT):
			if not get_tree().process_frame.is_connected(_on_frame_while_held):
				get_tree().process_frame.connect(_on_frame_while_held)
		else:
			_view.grab_focus()
		return
	if _opened_keyboard:
		_opened_keyboard = false
		OnscreenKeyboard.close()


# Runs after the frame's input, so the button has handled the release.
func _on_frame_while_held() -> void:
	if Input.is_mouse_button_pressed(MOUSE_BUTTON_LEFT):
		return
	get_tree().process_frame.disconnect(_on_frame_while_held)
	_after_focus_exited()


# The controls that may take the focus from a terminal, and keep the on-screen keyboard open.
static func _takes_typing(control: Control) -> bool:
	return control.get_class() == TerminalNative.CLASS or control is LineEdit or control is TextEdit


static func _update_action_names() -> void:
	var loader: TerminalPluginLoader = (
		PluginCoordinator.get_plugin_loader("Terminal") as TerminalPluginLoader
	)
	if not loader:
		return
	var names: Array[String] = []
	for panel in _panels:
		if not panel._panel_name.is_empty() and panel._panel_name not in names:
			names.append(panel._panel_name)
	names.sort()
	loader.set_terminal_names(names)
