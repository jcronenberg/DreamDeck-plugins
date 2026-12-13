class_name SSHNative
extends RefCounted
## Access to [code]SSHClient[/code] from this plugin's GDExtension.
##
## An installed plugin's GDExtension is loaded after GDScript started, and GDScript only knows
## native classes registered by then. So the class is only reachable through [ClassDB], and
## instances are typed as its base class.

const CLASS: StringName = &"SSHClient"


## Returns a new [code]SSHClient[/code].
static func new_client() -> RefCounted:
	return ClassDB.instantiate(CLASS)


## Returns a new base64 encoded private key, empty on failure.
static func generate_private_key(key_type: String, key_size: int, comment: String) -> String:
	return ClassDB.class_call_static(CLASS, &"generate_private_key", key_type, key_size, comment)
