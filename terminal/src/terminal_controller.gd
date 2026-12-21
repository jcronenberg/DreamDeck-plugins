class_name TerminalController
extends PluginControllerBase


func _init() -> void:
	plugin_name = "Terminal"


## Action: types [param text] into the Terminal panel named [param terminal_name].
func send_text(_blocking: bool, terminal_name: Variant, text: String, press_enter: bool) -> bool:
	# Buttons run actions on a thread, but the terminal and dialogs only work on the main thread.
	# From a thread, the result isn't known yet; a failure still shows the dialog.
	if OS.get_thread_caller_id() != OS.get_main_thread_id():
		_send_text.call_deferred(terminal_name, text, press_enter)
		return true
	return _send_text(terminal_name, text, press_enter)


## Action: presses [param keys] in the Terminal panel named [param terminal_name]. [param keys]
## are key names separated by spaces, e.g. [code]Ctrl+C[/code] or [code]Ctrl+B D[/code].
func send_keys(_blocking: bool, terminal_name: Variant, keys: String) -> bool:
	if OS.get_thread_caller_id() != OS.get_main_thread_id():
		_send_keys.call_deferred(terminal_name, keys)
		return true
	return _send_keys(terminal_name, keys)


func _send_text(terminal_name: Variant, text: String, press_enter: bool) -> bool:
	var panel: TerminalPanel = _find_panel(terminal_name)
	if not panel:
		return false
	return panel.send_text(text, press_enter)


func _send_keys(terminal_name: Variant, keys: String) -> bool:
	var panel: TerminalPanel = _find_panel(terminal_name)
	if not panel:
		return false
	# Pasted text may separate the keys with other spaces.
	for space: String in ["\t", "\n", "\u00a0"]:
		keys = keys.replace(space, " ")
	var key_names: PackedStringArray = keys.split(" ", false)
	if key_names.is_empty():
		DialogHelper.error("No keys are set.", "Terminal")
		return false
	var events: Array[InputEventKey] = []
	for key_name: String in key_names:
		var error: String = _key_error(key_name)
		var event: InputEventKey = _key_event(key_name) if error.is_empty() else null
		if event and not panel.is_key_used(event):
			error = '"%s" does nothing in a terminal.' % key_name
		if not error.is_empty():
			DialogHelper.error(error, "Terminal")
			return false
		events.append(event)
	return panel.send_keys(events)


func _find_panel(terminal_name: Variant) -> TerminalPanel:
	var panel: TerminalPanel = null
	if terminal_name != null:
		panel = TerminalPanel.find_panel(str(terminal_name))
	if not panel:
		var message: String = 'No Terminal panel is named "%s".' % terminal_name
		DialogHelper.error(message + " Set the name in the panel's settings.", "Terminal")
	return panel


# Why a name like "Ctrl+Shift+T" can't be sent, empty if it can.
static func _key_error(key_name: String) -> String:
	var parts: PackedStringArray = key_name.split("+")
	if "" in parts:
		return '"%s" has an empty part. The plus key is called "Plus", e.g. "Ctrl+Plus".' % key_name
	for modifier: String in parts.slice(0, parts.size() - 1):
		# Godot skips modifiers it doesn't know, which would send the bare key.
		if (OS.find_keycode_from_string(modifier + "+A") & KEY_MODIFIER_MASK) == 0:
			return '"%s" in "%s" is not a modifier. Use Ctrl, Shift or Alt.' % [modifier, key_name]
	var code: int = OS.find_keycode_from_string(key_name)
	var keycode: int = code & KEY_CODE_MASK
	if keycode == KEY_NONE:
		return '"%s" is not a key. Use names like "Ctrl+C", "Enter" or "Up".' % key_name
	if keycode in [KEY_SHIFT, KEY_CTRL, KEY_ALT, KEY_META]:
		return '"%s" names no key. Join modifiers to a key with "+", e.g. "Ctrl+C".' % key_name
	# Godot names Meta differently on each system, so a layout wouldn't move between them.
	if (code & KEY_MASK_META) != 0:
		return '"%s": Meta is not supported. Use Ctrl, Shift or Alt.' % key_name
	# What Shift types on digits and symbols depends on the keyboard layout.
	if (
		(code & KEY_MASK_SHIFT) != 0
		and keycode > KEY_SPACE
		and keycode <= KEY_ASCIITILDE
		and not (keycode >= KEY_A and keycode <= KEY_Z)
	):
		return (
			(
				'"%s": what Shift types with digits and symbols depends on the keyboard layout.'
				+ ' Use the name of the symbol instead, e.g. "Exclam" for "!".'
			)
			% key_name
		)
	return ""


# The key press for a valid name, see _key_error.
static func _key_event(key_name: String) -> InputEventKey:
	var code: int = OS.find_keycode_from_string(key_name)
	var keycode: int = code & KEY_CODE_MASK
	var event: InputEventKey = InputEventKey.new()
	event.pressed = true
	event.keycode = keycode as Key
	event.physical_keycode = keycode as Key
	event.key_label = keycode as Key
	event.shift_pressed = (code & KEY_MASK_SHIFT) != 0
	event.ctrl_pressed = (code & KEY_MASK_CTRL) != 0
	event.alt_pressed = (code & KEY_MASK_ALT) != 0
	event.meta_pressed = (code & KEY_MASK_META) != 0
	# Printable keys also type their character, which the terminal sends without Ctrl.
	if keycode >= KEY_SPACE and keycode <= KEY_ASCIITILDE:
		var character: String = char(keycode)
		character = character.to_upper() if event.shift_pressed else character.to_lower()
		event.unicode = character.unicode_at(0)
	return event
