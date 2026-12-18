class_name TerminalPluginLoader
extends PluginLoaderBase

var _send_text_config: Config = Config.new()


func _init() -> void:
	_send_text_config.add_dict(
		"Terminal", "terminal", null, {}, "The Terminal panel, by the name set in its settings."
	)
	_send_text_config.add_string("Text", "text", "")
	_send_text_config.add_bool("Press Enter after", "press_enter", true)
	actions = [
		PluginCoordinator.PluginActionDefinition.new(
			"Send text to terminal",
			"send_text",
			"Types text into a Terminal panel. Starts its program again if it has exited.",
			_send_text_config,
			"Terminal",
			"TerminalController"
		)
	]

	plugin_name = "Terminal"
	scenes = {"Terminal": "res://plugins/terminal/src/terminal_panel.tscn"}
	controllers = {"TerminalController": "res://plugins/terminal/src/terminal_controller.gd"}


## Fills the terminal choice of the action with the names of the panels.
func set_terminal_names(names: Array[String]) -> void:
	var terminals: Dictionary = {}
	for terminal_name in names:
		terminals[terminal_name] = terminal_name

	var terminal_object: Config.DictObject = _send_text_config.get_object("terminal")
	terminal_object.set_dict(terminals)
	var current: Variant = terminal_object.get_value()
	if (current == null or current not in names) and not names.is_empty():
		terminal_object.set_value(names[0])
