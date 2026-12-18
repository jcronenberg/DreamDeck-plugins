class_name TerminalColorSchemes
extends RefCounted
## Color scheme presets: the 16 ANSI colors, then foreground, background and cursor.

const DEFAULT: String = "Alacritty"
## The scheme that uses the colors set in the panel settings.
const CUSTOM: String = "Custom"
const SCHEMES: Dictionary = {
	"Alacritty":
	[
		"181818",
		"ac4242",
		"90a959",
		"f4bf75",
		"6a9fb5",
		"aa759f",
		"75b5aa",
		"d8d8d8",
		"6b6b6b",
		"c55555",
		"aac474",
		"feca88",
		"82b8c8",
		"c28cb8",
		"93d3c3",
		"f8f8f8",
		"d8d8d8",
		"181818",
		"d8d8d8",
	],
	"Solarized Dark":
	[
		"073642",
		"dc322f",
		"859900",
		"b58900",
		"268bd2",
		"d33682",
		"2aa198",
		"eee8d5",
		"002b36",
		"cb4b16",
		"586e75",
		"657b83",
		"839496",
		"6c71c4",
		"93a1a1",
		"fdf6e3",
		"839496",
		"002b36",
		"93a1a1",
	],
	"Gruvbox Dark":
	[
		"282828",
		"cc241d",
		"98971a",
		"d79921",
		"458588",
		"b16286",
		"689d6a",
		"a89984",
		"928374",
		"fb4934",
		"b8bb26",
		"fabd2f",
		"83a598",
		"d3869b",
		"8ec07c",
		"ebdbb2",
		"ebdbb2",
		"282828",
		"ebdbb2",
	],
	"Dracula":
	[
		"21222c",
		"ff5555",
		"50fa7b",
		"f1fa8c",
		"bd93f9",
		"ff79c6",
		"8be9fd",
		"f8f8f2",
		"6272a4",
		"ff6e6e",
		"69ff94",
		"ffffa5",
		"d6acff",
		"ff92df",
		"a4ffff",
		"ffffff",
		"f8f8f2",
		"282a36",
		"f8f8f2",
	],
}
const FOREGROUND: int = 16
const BACKGROUND: int = 17
const CURSOR: int = 18
const COUNT: int = 19


## The preset names, then [constant CUSTOM].
static func get_names() -> Array[String]:
	var names: Array[String] = []
	names.assign(SCHEMES.keys())
	names.append(CUSTOM)
	return names


## The colors of [param scheme_name] as hex strings; [param custom_colors] for [constant CUSTOM].
## Falls back to the default scheme for an unknown name, and to its colors for invalid or
## missing custom ones.
static func get_hex(scheme_name: String, custom_colors: Array = []) -> Array[String]:
	var hex: Array[String] = []
	if scheme_name != CUSTOM:
		hex.assign(SCHEMES.get(scheme_name, SCHEMES[DEFAULT]))
		return hex
	hex.assign(SCHEMES[DEFAULT])
	for i in mini(custom_colors.size(), COUNT):
		if _is_valid(custom_colors[i]):
			hex[i] = custom_colors[i]
	return hex


static func get_colors(scheme_name: String, custom_colors: Array = []) -> PackedColorArray:
	var colors: PackedColorArray = PackedColorArray()
	for hex: String in get_hex(scheme_name, custom_colors):
		colors.append(Color(hex))
	return colors


## Whether [param custom_colors] has [constant COUNT] valid colors.
static func is_complete(custom_colors: Array) -> bool:
	if custom_colors.size() != COUNT:
		return false
	for color: Variant in custom_colors:
		if not _is_valid(color):
			return false
	return true


static func _is_valid(color: Variant) -> bool:
	return color is String and Color.html_is_valid(color)
