class_name TouchNative
extends RefCounted
## Access to [code]GrabTouchDevice[/code] from this plugin's GDExtension.
##
## An installed plugin's GDExtension is loaded after GDScript started, and GDScript only knows
## native classes registered by then. So the class is only reachable through [ClassDB], and
## instances are typed as its base class.

const CLASS: StringName = &"GrabTouchDevice"


## Returns a new [code]GrabTouchDevice[/code].
static func new_device() -> Node:
	return ClassDB.instantiate(CLASS)
