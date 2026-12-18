class_name TerminalColorSettings
extends VBoxContainer
## The Colors tab of the Terminal panel settings: a scheme, or each color set by hand.

const COLOR_NAMES: Array[String] = [
	"Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White"
]
const OTHER_COLORS: Dictionary = {
	"Foreground": TerminalColorSchemes.FOREGROUND,
	"Background": TerminalColorSchemes.BACKGROUND,
	"Cursor": TerminalColorSchemes.CURSOR,
}
const PICKER_SIZE: Vector2 = Vector2(90, 36)
const PREVIEW_FONT_SIZE: int = 16

var _editor: Config.ConfigEditor
var _scheme_editor: Config.StringArrayEditor
var _pickers: Array[ColorPickerButton] = []
# Kept while a preset is selected, so looking at presets doesn't lose them.
var _custom_colors: Array[String] = []
var _preview: RichTextLabel = RichTextLabel.new()
var _preview_style: StyleBoxFlat = StyleBoxFlat.new()


## [param page_config] holds the color settings that have an editor of their own.
func _init(page_config: Config, custom_colors: Array[String]) -> void:
	size_flags_horizontal = SIZE_EXPAND_FILL
	add_theme_constant_override("separation", 16)
	_custom_colors = TerminalColorSchemes.get_hex(TerminalColorSchemes.CUSTOM, custom_colors)

	_editor = page_config.generate_editor()
	add_child(_editor)
	_scheme_editor = _editor.get_editor("color_scheme")
	# Its reset button sets the value without a signal, which would leave the pickers behind.
	_scheme_editor.set_default_button_disabled(true)
	_scheme_editor.get_value_editor().item_selected.connect(_on_scheme_selected)

	add_child(_create_preview())
	add_child(_create_grid())
	_show_scheme()


## The values of the settings on this tab, ready for [method Config.apply_dict].
func serialize() -> Dictionary:
	var values: Dictionary = _editor.serialize()
	values["custom_colors"] = _custom_colors.duplicate()
	return values


func _create_grid() -> GridContainer:
	var grid: GridContainer = GridContainer.new()
	grid.columns = 3
	grid.add_theme_constant_override("h_separation", 12)
	grid.add_theme_constant_override("v_separation", 8)
	grid.add_child(Control.new())
	grid.add_child(_create_label("Normal"))
	grid.add_child(_create_label("Bright"))

	_pickers.resize(TerminalColorSchemes.COUNT)
	for i in COLOR_NAMES.size():
		grid.add_child(_create_label(COLOR_NAMES[i]))
		grid.add_child(_create_picker(i))
		grid.add_child(_create_picker(i + 8))
	for color_name: String in OTHER_COLORS:
		grid.add_child(_create_label(color_name))
		grid.add_child(_create_picker(OTHER_COLORS[color_name]))
		grid.add_child(Control.new())
	return grid


func _create_label(text: String) -> Label:
	var label: Label = Label.new()
	label.text = text
	label.size_flags_horizontal = SIZE_EXPAND_FILL
	return label


func _create_picker(index: int) -> ColorPickerButton:
	var picker: ColorPickerButton = ColorPickerButton.new()
	picker.edit_alpha = false
	# The terminal can't show overbright colors.
	picker.edit_intensity = false
	picker.custom_minimum_size = PICKER_SIZE
	# Only emitted for the user's changes, not when a scheme fills the pickers.
	picker.color_changed.connect(func(_color: Color) -> void: _on_picker_changed())
	_pickers[index] = picker
	return picker


func _create_preview() -> PanelContainer:
	var panel: PanelContainer = PanelContainer.new()
	_preview_style.set_content_margin_all(10)
	_preview_style.set_corner_radius_all(4)
	panel.add_theme_stylebox_override("panel", _preview_style)
	_preview.bbcode_enabled = true
	_preview.fit_content = true
	_preview.scroll_active = false
	_preview.autowrap_mode = TextServer.AUTOWRAP_WORD
	_preview.mouse_filter = MOUSE_FILTER_IGNORE
	_preview.add_theme_font_override("normal_font", TerminalPanel.FONT_UPRIGHT)
	_preview.add_theme_font_size_override("normal_font_size", PREVIEW_FONT_SIZE)
	panel.add_child(_preview)
	return panel


func _show_scheme() -> void:
	var hex: Array[String] = TerminalColorSchemes.get_hex(
		_scheme_editor.get_value(), _custom_colors
	)
	for i in _pickers.size():
		_pickers[i].color = Color(hex[i])
	_update_preview()


func _on_scheme_selected(_index: int) -> void:
	_show_scheme()


func _on_picker_changed() -> void:
	_custom_colors.clear()
	for picker: ColorPickerButton in _pickers:
		_custom_colors.append(picker.color.to_html(false))
	_scheme_editor.set_value(TerminalColorSchemes.CUSTOM)
	_update_preview()


func _update_preview() -> void:
	_preview_style.bg_color = _pickers[TerminalColorSchemes.BACKGROUND].color
	_preview.add_theme_color_override(
		"default_color", _pickers[TerminalColorSchemes.FOREGROUND].color
	)
	var lines: PackedStringArray = []
	for offset: int in [0, 8]:
		var words: PackedStringArray = []
		for i in COLOR_NAMES.size():
			words.append(_colored(COLOR_NAMES[i].to_lower(), i + offset))
		lines.append(" ".join(words))
	lines.append("$ foreground text " + _colored("█", TerminalColorSchemes.CURSOR))
	_preview.text = "\n".join(lines)


func _colored(text: String, index: int) -> String:
	return "[color=#%s]%s[/color]" % [_pickers[index].color.to_html(false), text]
