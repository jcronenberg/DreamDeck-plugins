class_name TouchPluginLoader
extends PluginLoaderBase


func _init():
	plugin_name = "Touch"
	scenes = {
		"Device picker": "res://plugins/touch/scenes/device_picker.tscn",
		"Grab toggle": "res://plugins/touch/scenes/grab_toggle.tscn",
	}
	controllers = {"TouchController": "res://plugins/touch/scripts/touch_controller.gd"}
	has_settings = true
	actions = [
		PluginCoordinator.PluginActionDefinition.new(
			"Toggle device grab",
			"toggle_grab_device",
			"Toggles whether the current touch device is grabbed",
			Config.new(),
			"Touch",
			"TouchController"
		)
	]


func _on_settings_button_pressed() -> void:
	var controller: TouchController = get_controller("TouchController")
	if not controller:
		push_error("Touch: Failed to get controller")
		return

	var settings: VBoxContainer = VBoxContainer.new()
	settings.name = "Settings"
	var pass_through_editor: Config.BoolEditor = Config.BoolEditor.new(
		controller.config.get_object("pass_through")
	)
	settings.add_child(pass_through_editor)

	PopupManager.push_stack_item(
		[settings],
		func apply_and_save() -> bool:
			controller.config.get_object("pass_through").set_value(pass_through_editor.get_value())
			controller.config.save()
			controller.handle_config()
			return true
	)


# Panels of the old combined scene, which was named after the plugin, get the picker.
# Deferred, since panels request their scene before they're added to the tree.
func plugin_load_scene(scene: String):
	if scene == "Touch":
		_migrate_old_panels.call_deferred()
		return

	super(scene)


func _migrate_old_panels() -> void:
	for node: Node in get_tree().get_nodes_in_group("layout_panels"):
		var panel: LayoutPanel = node as LayoutPanel
		if not panel or panel.plugin != plugin_name or panel.scene != "Touch":
			continue

		panel.scene = "Device picker"
		panel.load_scene()
		# A Layout, or a GroupLayout for panels inside a panel group
		var layout: Node = panel.get_parent()
		if layout.has_method("save"):
			layout.call("save")
