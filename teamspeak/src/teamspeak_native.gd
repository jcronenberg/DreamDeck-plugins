class_name TeamSpeakNative
extends RefCounted
## Access to [code]TeamSpeakClient[/code] and [code]TeamSpeakShortcuts[/code] from this plugin's
## GDExtension.
##
## An installed plugin's GDExtension is loaded after GDScript started, and GDScript only knows
## native classes registered by then. So the classes are only reachable through [ClassDB], and
## instances are typed as its base class.

const CLASS: StringName = &"TeamSpeakClient"
const SHORTCUTS_CLASS: StringName = &"TeamSpeakShortcuts"


## Returns a new [code]TeamSpeakClient[/code] node.
static func new_client() -> Node:
	return ClassDB.instantiate(CLASS)


static func list_input_devices() -> PackedStringArray:
	return ClassDB.class_call_static(CLASS, &"list_input_devices")


static func list_output_devices() -> PackedStringArray:
	return ClassDB.class_call_static(CLASS, &"list_output_devices")


## Returns a new [code]TeamSpeakShortcuts[/code] node, for shortcuts that work while unfocused.
static func new_shortcuts() -> Node:
	return ClassDB.instantiate(SHORTCUTS_CLASS)


## Returns a new TeamSpeak identity.
static func create_identity() -> String:
	return ClassDB.class_call_static(CLASS, &"create_identity")
