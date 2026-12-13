class_name TeamSpeakPluginLoader
extends PluginLoaderBase


func _init():
	plugin_name = "TeamSpeak"
	scenes = {"TeamSpeak": "res://plugins/teamspeak/src/teamspeak_panel.tscn"}
