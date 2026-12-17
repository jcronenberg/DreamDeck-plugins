class_name TouchGrabToggle
extends PluginSceneBase
## Toggles whether the touch device is grabbed.

@onready
var _controller: TouchController = PluginCoordinator.get_plugin_loader("Touch").get_controller(
	"TouchController"
)
@onready var _grab_button: CheckButton = %GrabCheckButton


func _ready() -> void:
	super()
	_grab_button.set_pressed_no_signal(_controller.is_device_grabbed())
	_grab_button.toggled.connect(_on_grab_button_toggled)
	# Also reflects changes from elsewhere (e.g. the toggle action) without re-toggling.
	_controller.grab_state_changed.connect(_grab_button.set_pressed_no_signal)


func _on_grab_button_toggled(toggled_on: bool) -> void:
	if toggled_on:
		_controller.grab_device()
	else:
		_controller.ungrab_device()
