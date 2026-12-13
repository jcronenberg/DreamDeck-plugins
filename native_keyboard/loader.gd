class_name NativeKeyboardPluginLoader
extends PluginLoaderBase


func _init() -> void:
	plugin_name = "Native Keyboard"
	controllers = {
		"NativeKeyboardController":
		"res://plugins/native_keyboard/src/native_keyboard_controller.gd"
	}
