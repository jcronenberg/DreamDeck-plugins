class_name NativeKeyboardController
extends PluginControllerBase
## Takes over the on-screen keyboard's key events and types them through a uinput
## virtual keyboard, so they reach whichever application has focus.

const PLUGIN_NAME: String = "Native Keyboard"

var _device: NativeKeyboardDevice = NativeKeyboardDevice.new()
var _registered: bool = false


func _init() -> void:
	plugin_name = PLUGIN_NAME


func _ready() -> void:
	super()

	var error: String = _device.open()
	if error != "":
		push_error("Native Keyboard: Failed to create virtual keyboard: %s" % error)
		_show_error_dialog(error)
		return

	_registered = OnscreenKeyboard.set_key_handler(_on_key_event)


func _exit_tree() -> void:
	if _registered:
		OnscreenKeyboard.remove_key_handler(_on_key_event)
		_registered = false
	_device.close()


func _on_key_event(event: InputEventKey) -> void:
	if not _device.send_key(event.keycode, event.pressed):
		var key_name: String = OS.get_keycode_string(event.keycode)
		push_warning("Native Keyboard: Failed to send key %s" % key_name)


# Not via PopupManager, which may already show another popup.
func _show_error_dialog(error: String) -> void:
	var dialog: AcceptDialog = AcceptDialog.new()
	dialog.title = "Native Keyboard"
	dialog.dialog_text = (
		(
			"Failed to create the virtual keyboard: %s\n\n"
			+ "The on-screen keyboard only types into DreamDeck until this is fixed.\n\n"
			+ "Creating it requires write access to /dev/uinput, e.g. via a udev rule:\n"
			+ 'KERNEL=="uinput", SUBSYSTEM=="misc", GROUP="input", MODE="0660", '
			+ 'OPTIONS+="static_node=uinput"'
		)
		% error
	)
	dialog.dialog_autowrap = true
	dialog.min_size = Vector2i(700, 0)
	dialog.add_theme_constant_override("buttons_min_width", 120)
	dialog.initial_position = Window.WINDOW_INITIAL_POSITION_CENTER_PRIMARY_SCREEN
	dialog.confirmed.connect(dialog.queue_free)
	dialog.canceled.connect(dialog.queue_free)
	add_child(dialog)
	dialog.popup()
