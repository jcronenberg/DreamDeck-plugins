class_name TerminalController
extends PluginControllerBase


func _init() -> void:
	plugin_name = "Terminal"


## Action: types [param text] into the Terminal panel named [param terminal_name].
func send_text(_blocking: bool, terminal_name: Variant, text: String, press_enter: bool) -> bool:
	var panel: TerminalPanel = null
	if terminal_name != null:
		panel = TerminalPanel.find_panel(str(terminal_name))
	if not panel:
		var message: String = 'No Terminal panel is named "%s".' % terminal_name
		DialogHelper.error(message + " Set the name in the panel's settings.", "Terminal")
		return false
	return panel.send_text(text, press_enter)
