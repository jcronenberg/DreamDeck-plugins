class_name TerminalNative
extends RefCounted
## Access to [code]TerminalView[/code] from this plugin's GDExtension.
##
## An installed plugin's GDExtension is loaded after GDScript started, and GDScript only knows
## native classes registered by then. So the class is only reachable through [ClassDB], and
## instances are typed as its base class.

const CLASS: StringName = &"TerminalView"


## Returns a new [code]TerminalView[/code].
static func new_view() -> Control:
	return ClassDB.instantiate(CLASS)
