class_name NativeKeyboardNative
extends RefCounted
## Access to [code]NativeKeyboardDevice[/code] from this plugin's GDExtension.
##
## An installed plugin's GDExtension is loaded after GDScript started, and GDScript only knows
## native classes registered by then. So the class is only reachable through [ClassDB], and
## instances are typed as its base class.

const CLASS: StringName = &"NativeKeyboardDevice"


## Returns a new [code]NativeKeyboardDevice[/code].
static func new_device() -> RefCounted:
	return ClassDB.instantiate(CLASS)
