class_name TouchDevicePicker
extends PluginSceneBase
## Lets the user pick the touch device, which the controller saves as the default.

# Devices as listed, after "None".
var _devices: PackedStringArray = []

@onready
var _controller: TouchController = PluginCoordinator.get_plugin_loader("Touch").get_controller(
	"TouchController"
)
@onready var _device_button: TouchDeviceButton = %DeviceButton


func _ready() -> void:
	super()
	_device_button.item_selected.connect(_on_item_selected)
	# Before the list opens on pressed, so devices plugged in since then show up.
	_device_button.button_down.connect(func() -> void: _show_device(_controller.get_device()))
	_controller.device_changed.connect(_show_device)
	_show_device(_controller.get_device())


func _show_device(device_name: String) -> void:
	_devices = _controller.get_devices()
	# Still lists the picked device while it's not connected.
	if device_name != "" and not _devices.has(device_name):
		_devices.append(device_name)

	_device_button.clear()
	_device_button.add_item("None")
	for listed_device in _devices:
		_device_button.add_item(listed_device)
	_device_button.select(_devices.find(device_name) + 1)


# Picking the current device again sets it anew, which reconnects it.
func _on_item_selected(index: int) -> void:
	_controller.set_device("" if index == 0 else _devices[index - 1])
