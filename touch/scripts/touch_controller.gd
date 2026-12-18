class_name TouchController
extends PluginControllerBase
## Controller for handling touch devices.
##
## Provides functions to control touch devices and process the picked devices
## events into touch events.
## NOTE: It can't modify mouse position, so [code]get_local_mouse_position()[/code]
## and [code]get_global_mouse_position()[/code] should be avoided everywhere.

## Emitted whenever the current device's grabbed state changes, so open
## scenes can stay in sync when it's toggled from elsewhere (e.g. an action).
signal grab_state_changed(grabbed: bool)
## Emitted when another device is picked, so all device pickers show it.
signal device_changed(device_name: String)

const PLUGIN_NAME = "Touch"

var _grab_touch_devices_script: Node = null  # Touch device grabber.
var _device_max_abs_x: int = -1  # Device's maximum X coordinate.
var _device_max_abs_y: int = -1  # Device's maximum Y coordinate.
var _divide_x_by: float = 0.0  # Amount to divide X by based on screen size and device's max values.
var _divide_y_by: float = 0.0  # Amount to divide Y by based on screen size and device's max values.
var _device: String = ""  # Picked device, saved as the default.
var _pass_through: bool = true
var _debug_cursor: ColorRect = null  # Debug cursor instance. Will only be set if in editor.

# Native windows opted in via register_window(); embedded subwindows don't
# need this since they already receive input through the main viewport.
var _registered_windows: Array[Window] = []
# Touch index to the window its contact started on, which gets all its events
# even after it left the window's bounds.
var _contact_windows: Dictionary[int, Window] = {}
# Touch index to its contact's last screen-local position.
var _contact_positions: Dictionary[int, Vector2] = {}


func _init() -> void:
	config.add_string("Device", "default_device", "")
	config.add_bool(
		"Pass other touches to the system",
		"pass_through",
		true,
		(
			"Touches outside DreamDeck's windows go to other applications instead of being "
			+ "dropped. Requires write access to /dev/uinput."
		)
	)
	plugin_name = PLUGIN_NAME


func _ready() -> void:
	super()

	_grab_touch_devices_script = TouchNative.new_device()
	add_child(_grab_touch_devices_script)
	_grab_touch_devices_script.set_pass_through(_pass_through)

	get_tree().get_root().connect("size_changed", _on_main_window_resized)
	# Need to trigger it once on ready to populate values on startup
	_on_main_window_resized()

	if _device != "":
		set_device(_device)

	if OS.has_feature("editor"):
		_debug_cursor = get_node_or_null("/root/Main/DebugCursor")
		if _debug_cursor:
			_debug_cursor.visible = true


## Overwritten to handle config values.
func handle_config() -> void:
	var data: Dictionary = config.get_as_dict()

	_device = data["default_device"]
	_pass_through = data["pass_through"]
	# Null on the first call, from super() in _ready.
	if _grab_touch_devices_script:
		_grab_touch_devices_script.set_pass_through(_pass_through)


## Returns the picked device, or an empty string if there is none.
func get_device() -> String:
	return _device


## Get all allowed/touch devices.
func get_devices() -> PackedStringArray:
	return _grab_touch_devices_script.get_devices()


## Grabs current device, now or once it's connected. It's also grabbed again
## after reconnecting, until [method ungrab_device].
func grab_device() -> void:
	var ret: Variant = _grab_touch_devices_script.grab_device()
	if typeof(ret) == TYPE_STRING:
		push_warning("Failed grabbing device: " + ret)
	grab_changed()


## Ungrabs current device.
func ungrab_device() -> void:
	_grab_touch_devices_script.ungrab_device()
	grab_changed()


## Function for [GrabTouchDevice] when the device was lost, or grabbed again after
## reconnecting.
func grab_changed() -> void:
	var grabbed: bool = is_device_grabbed()
	if grabbed:
		_update_device_max()
	grab_state_changed.emit(grabbed)


## Returns whether the current device is grabbed.
func is_device_grabbed() -> bool:
	return _grab_touch_devices_script.is_grabbed()


## Action entrypoint: toggles the grab status of the current device.
## Deferred since actions can be invoked from a background thread (e.g. macro
## buttons run on a worker thread), while grabbing touches the scene tree.
func toggle_grab_device(_blocking: bool) -> void:
	_toggle_grab_device.call_deferred()


func _toggle_grab_device() -> void:
	if is_device_grabbed():
		ungrab_device()
	else:
		grab_device()


## Registers [param window] so touch events inside its bounds are routed to
## it. For native ([code]force_native[/code]) windows only.
func register_window(window: Window) -> void:
	if window in _registered_windows:
		return
	_registered_windows.append(window)


## Unregisters a window previously passed to [method register_window].
func unregister_window(window: Window) -> void:
	_registered_windows.erase(window)
	for index in _contact_windows.keys():
		if _contact_windows[index] == window:
			_contact_windows.erase(index)
			_contact_positions.erase(index)


## Tries to set device to [param device_name] and saves it as the default. An empty
## [param device_name] stops using any device.[br]
## NOTE: Also grabs the device, see [method grab_device].
func set_device(device_name: String) -> void:
	if device_name != _device:
		_device = device_name
		config.get_object("default_device").set_value(device_name)
		config.save()
		device_changed.emit(device_name)

	if device_name == "":
		_grab_touch_devices_script.clear_device()
		grab_state_changed.emit(false)
		return

	var ret: Variant = _grab_touch_devices_script.set_device(device_name)
	if typeof(ret) == TYPE_STRING:
		push_warning("Failed setting device: " + ret)
	# A device that isn't connected yet gets grabbed once it is.
	grab_device()


## Function for [GrabTouchDevice] when a contact goes down, with the device's raw
## coordinates. [param index] tells simultaneous contacts apart.
func touch_down(index: int, raw_x: int, raw_y: int) -> void:
	var point: Vector2 = _to_screen(raw_x, raw_y)
	var window: Window = _resolve_target_window(point)
	if not window:
		return

	_contact_windows[index] = window
	_contact_positions[index] = point
	var event: InputEventScreenTouch = InputEventScreenTouch.new()
	event.index = index
	event.pressed = true
	event.position = _to_window(point, window)
	_send_event(event, window, event.position)


## Function for [GrabTouchDevice] when a contact moved.
func touch_move(index: int, raw_x: int, raw_y: int) -> void:
	if not _contact_windows.has(index) or not is_instance_valid(_contact_windows[index]):
		return

	var point: Vector2 = _to_screen(raw_x, raw_y)
	var window: Window = _contact_windows[index]
	var event: InputEventScreenDrag = InputEventScreenDrag.new()
	event.index = index
	event.position = _to_window(point, window)
	event.relative = point - _contact_positions[index]
	_contact_positions[index] = point
	_send_event(event, window, event.position)


## Function for [GrabTouchDevice] when a contact goes up.
func touch_up(index: int) -> void:
	if not _contact_windows.has(index):
		return

	var window: Window = _contact_windows[index]
	var point: Vector2 = _contact_positions[index]
	_contact_windows.erase(index)
	_contact_positions.erase(index)
	if not is_instance_valid(window):
		return
	var event: InputEventScreenTouch = InputEventScreenTouch.new()
	event.index = index
	event.position = _to_window(point, window)
	_send_event(event, window, event.position)


## Function for [GrabTouchDevice] when a touch starts, with the device's raw
## coordinates. Returns false if it should be passed on to the system.
func claims_touch(raw_x: int, raw_y: int) -> bool:
	return _resolve_target_window(_to_screen(raw_x, raw_y)) != null


# Registered windows win over the main one since they're expected to sit on
# top (Godot doesn't expose the OS stacking order), even when it's fullscreen.
# A minimized main window is excluded - its reported geometry is stale.
func _resolve_target_window(point: Vector2) -> Window:
	for window in _registered_windows:
		if is_instance_valid(window) and window.visible and _window_rect(window).has_point(point):
			return window

	if (
		(get_window().mode == Window.MODE_EXCLUSIVE_FULLSCREEN)
		or (get_window().mode == Window.MODE_FULLSCREEN)
	):
		return get_window()

	if (get_window().mode != Window.MODE_MINIMIZED) and _window_rect(get_window()).has_point(point):
		return get_window()

	return null


# Screen-local bounds of [param window], in the same frame the touch device's
# coordinates are calibrated against.
func _window_rect(window: Window) -> Rect2:
	return Rect2(window.get_position() - DisplayServer.screen_get_position(), window.get_size())


func _to_screen(raw_x: int, raw_y: int) -> Vector2:
	return Vector2(raw_x / _divide_x_by, raw_y / _divide_y_by)


# [param point] is screen-local.
func _to_window(point: Vector2, window: Window) -> Vector2:
	return point - _window_rect(window).position


# [param window_position] is the event's position, only for the debug cursor.
func _send_event(event: InputEvent, window: Window, window_position: Vector2) -> void:
	if _debug_cursor and window == get_window():
		_debug_cursor.position = window_position

	if window == get_window():
		# push_input() bypasses the global Input singleton's action/mouse-mask
		# state, which other code (e.g. layout drag) relies on for the main window.
		Input.parse_input_event(event)
	else:
		window.push_input(event)


# The device's coordinate range can only be read while it's connected.
func _update_device_max() -> void:
	_device_max_abs_x = _grab_touch_devices_script.get_device_max_abs_x()
	_device_max_abs_y = _grab_touch_devices_script.get_device_max_abs_y()
	if _device_max_abs_x == -1 or _device_max_abs_y == -1:
		push_warning("Failed to get device's maximum absolute values")
	_calculate_divide_by()


# Calculates [member _divide_x_by] and [member _divide_y_by].
func _calculate_divide_by() -> void:
	# If _device_max_abs_{x, y} are not set/failed to set just divide by 1
	if _device_max_abs_x == -1 or _device_max_abs_y == -1:
		_divide_x_by = 1
		_divide_y_by = 1
		return
	_divide_x_by = _device_max_abs_x / float(DisplayServer.screen_get_size().x)
	_divide_y_by = _device_max_abs_y / float(DisplayServer.screen_get_size().y)


func _on_main_window_resized() -> void:
	_calculate_divide_by()
