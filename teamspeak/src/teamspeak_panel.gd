extends PluginSceneBase
## A TeamSpeak 3 voice client.
##
## The connection and all audio live in the [TeamSpeakClient] GDExtension node; this panel shows
## the channel tree and chat, and stores the identity, mute state and per-user volumes.

enum Status { DISCONNECTED, CONNECTING, CONNECTED, RECONNECTING }
enum ChatMode { SERVER, CHANNEL, PRIVATE }

const MIC_ICON: Texture2D = preload("res://plugins/teamspeak/icons/mic.svg")
const MIC_OFF_ICON: Texture2D = preload("res://plugins/teamspeak/icons/mic_off.svg")
const SPEAKER_ICON: Texture2D = preload("res://plugins/teamspeak/icons/speaker.svg")
const SPEAKER_OFF_ICON: Texture2D = preload("res://plugins/teamspeak/icons/speaker_off.svg")
const CHANNEL_ICON: Texture2D = preload("res://plugins/teamspeak/icons/channel.svg")
const TALKING_ICON: Texture2D = preload("res://plugins/teamspeak/icons/talking.svg")
const IDLE_ICON: Texture2D = preload("res://plugins/teamspeak/icons/idle.svg")
const CONNECT_ICON: Texture2D = preload("res://plugins/teamspeak/icons/connect.svg")
const DISCONNECT_ICON: Texture2D = preload("res://plugins/teamspeak/icons/disconnect.svg")

const IDENTITY_FILE: String = "identity.txt"
const STATE_FILE: String = "state.json"
const DEFAULT_DEVICE: String = "Default"
const ROW_HEIGHT: float = 34.0
const ROW_ICON_SIZE: float = 18.0
const INDENT: float = 16.0
const SYSTEM_COLOR: String = "#9aa4b0"
const ERROR_COLOR: String = "#e05555"
const OWN_NAME_COLOR: Color = Color("#ffd479")
# Tabs before this index are Server and Channel, which can't be closed.
const FIRST_PRIVATE_TAB: int = 2
# Part of the panel the channel list takes until the split is dragged, the chat gets the rest.
const DEFAULT_CHANNEL_LIST_SHARE: float = 0.4
# Volume slider range, 1.0 is unchanged.
const MAX_CLIENT_VOLUME: float = 2.0
# Upper limit of the microphone and output volume settings, in percent.
const MAX_VOLUME_PERCENT: int = 400
# Upper limit of the sound volume setting, in percent. The sounds peak at 30%, so they can't clip.
const MAX_SOUND_VOLUME_PERCENT: int = 300
# Space between a text button's text and its edges.
const BUTTON_PADDING: int = 5
# Width-to-height ratio below which the channel list goes above the chat.
const PORTRAIT_ASPECT: float = 0.9
# Settings popup tabs and the config keys on each, in order.
const SETTINGS_PAGES: Dictionary = {
	"Server": ["address", "nickname", "password", "channel", "auto_connect"],
	"Audio":
	[
		"input_device",
		"output_device",
		"input_volume",
		"output_volume",
		"sound_volume",
		"voice_threshold",
		"noise_suppression",
	],
	"Query": ["query_enabled", "query_port", "query_login", "query_password", "query_refresh"],
	"Shortcuts": ["mute_shortcut", "deafen_shortcut"],
}

var _client: Node
var _shortcuts: Node
# Shortcut name -> the keys last set, so applying other settings doesn't register them again.
var _applied_shortcuts: Dictionary = {}
var _identity: String = ""
var _status: Status = Status.DISCONNECTED
var _snapshot: Dictionary = {}
# Who's online according to the server query, shown while not connected.
var _online: Dictionary = {}
var _query_error: String = ""
var _status_message: String = ""
var _talking: Dictionary = {}  # client id -> true
var _input_muted: bool = false
var _output_muted: bool = false
var _volumes: Dictionary = {}  # client uid -> volume
# Channel list share of the split per orientation, "landscape" or "portrait".
var _channel_list_shares: Dictionary = {}
var _connect_settings: Array = []
var _devices: Array = []
# Private chat tabs by the other client's uid.
var _private_tabs: Dictionary = {}
var _unread: Dictionary = {}  # tab control -> count
var _talk_icons: Dictionary = {}  # client id -> TextureRect
var _spacer_regex: RegEx = RegEx.create_from_string("^\\[([lrc*]?)spacer[^\\]]*\\](.*)$")
var _url_tag_regex: RegEx = RegEx.create_from_string("(?i)\\[/?url[^\\]]*\\]")

@onready var _status_label: Label = %StatusLabel
@onready var _mute_button: Button = %MuteButton
@onready var _deafen_button: Button = %DeafenButton
@onready var _connect_button: Button = %ConnectButton
@onready var _settings_button: Button = %SettingsButton
@onready var _body: SplitContainer = %Body
@onready var _channel_scroll: ScrollContainer = %ChannelScroll
@onready var _channel_list: VBoxContainer = %ChannelList
@onready var _chat_box: VBoxContainer = %ChatBox
@onready var _chat_tabs: TabContainer = %ChatTabs
@onready var _message_edit: LineEdit = %MessageEdit
@onready var _send_button: Button = %SendButton


func _init() -> void:
	config.add_string(
		"Server address", "address", "", "Host name or IP address, optionally with :port."
	)
	config.add_string("Nickname", "nickname", "DreamDeck")
	config.add_string("Server password", "password", "")
	config.add_string(
		"Default channel",
		"channel",
		"",
		"Channel path like Lobby/Sub, empty for the server's default channel."
	)
	config.add_bool("Connect automatically", "auto_connect", true)
	config.add_string_array("Microphone", "input_device", DEFAULT_DEVICE, [DEFAULT_DEVICE])
	config.add_string_array("Speakers", "output_device", DEFAULT_DEVICE, [DEFAULT_DEVICE])
	config.add_int_slider(
		"Microphone volume (%)",
		"input_volume",
		100,
		0,
		MAX_VOLUME_PERCENT,
		"Amplifies or reduces what others hear from you."
	)
	config.add_int_slider(
		"Output volume (%)",
		"output_volume",
		100,
		0,
		MAX_VOLUME_PERCENT,
		"Volume of everyone you hear."
	)
	config.add_int_slider(
		"Sound volume (%)",
		"sound_volume",
		100,
		0,
		MAX_SOUND_VOLUME_PERCENT,
		"Volume of the notification sounds, e.g. mute, messages and channel joins."
	)
	config.add_float_slider(
		"Voice activation threshold (dB)",
		"voice_threshold",
		-50.0,
		LevelMeter.MIN_DB,
		0.0,
		1.0,
		"Sound below this level isn't sent. While connected, the bar shows your microphone level."
	)
	config.add_bool(
		"Noise suppression",
		"noise_suppression",
		true,
		"Filters steady background noise like fans and hum."
	)
	(
		config
		. add_bool(
			"Show who's online while disconnected",
			"query_enabled",
			false,
			(
				"Uses the server query, which doesn't show you as a client. Most servers need a query login, "
				+ "created in the TeamSpeak client under Tools > ServerQuery Login."
			)
		)
	)
	config.add_int("Server query port", "query_port", 10011)
	config.add_string(
		"Server query login", "query_login", "", "Leave empty to try without a login."
	)
	config.add_string(
		"Server query password",
		"query_password",
		"",
		"Sent unencrypted, like every server query login. Avoid admin logins over the internet.",
		true
	)
	(
		config
		. add_int(
			"Online list refresh (seconds)",
			"query_refresh",
			30,
			"How quickly mute and away changes show up, 1 to 240. Joins and channel switches are always instant."
		)
	)
	(
		config
		. add_string(
			"Mute shortcut",
			"mute_shortcut",
			"",
			(
				"Toggles the microphone, also while DreamDeck isn't focused. For example Ctrl+Shift+M or F13, "
				+ "empty for none. Needs X11 on Linux."
			)
		)
	)
	config.add_string(
		"Deafen shortcut", "deafen_shortcut", "", "Toggles the sound, like the mute shortcut."
	)


func _ready() -> void:
	_client = TeamSpeakNative.new_client()
	add_child(_client)
	_client.status_changed.connect(_on_status_changed)
	_client.tree_changed.connect(_on_tree_changed)
	_client.talking_changed.connect(_on_talking_changed)
	_client.text_message_received.connect(_on_text_message_received)
	_client.poked.connect(_on_poked)
	_client.identity_changed.connect(_on_identity_changed)
	_client.error_occurred.connect(_on_error_occurred)
	_client.online_list_changed.connect(_on_online_list_changed)
	_client.query_error_changed.connect(_on_query_error_changed)
	_client.client_notice.connect(_on_client_notice)
	_shortcuts = TeamSpeakNative.new_shortcuts()
	add_child(_shortcuts)
	_shortcuts.pressed.connect(_on_shortcut_pressed)

	_mute_button.toggled.connect(_on_mute_button_toggled)
	_deafen_button.toggled.connect(_on_deafen_button_toggled)
	_connect_button.pressed.connect(_on_connect_button_pressed)
	_settings_button.pressed.connect(_on_settings_button_pressed)
	_pad_button(_send_button)
	_send_button.pressed.connect(_send_message)
	_message_edit.text_submitted.connect(func(_text: String) -> void: _send_message())
	_chat_tabs.tab_changed.connect(_on_chat_tab_changed)
	_chat_tabs.get_tab_bar().tab_close_pressed.connect(_on_chat_tab_close_pressed)
	_update_tab_close_button(_chat_tabs.current_tab)

	_load_identity()
	_load_state()
	_body.drag_ended.connect(_save_split, CONNECT_DEFERRED)
	resized.connect(_update_layout)
	_update_layout()
	_mute_button.set_pressed_no_signal(_input_muted)
	_deafen_button.set_pressed_no_signal(_output_muted)
	_update_mute_icons()
	_client.set_input_muted(_input_muted)
	_client.set_output_muted(_output_muted)
	for uid: String in _volumes:
		_client.set_client_volume(uid, _volumes[uid])

	_update_status_label("")
	super()
	if config.get_object("auto_connect").get_value():
		_connect()


# Device settings only accept names in their option list, which holds just "Default" until the
# settings are opened, so add the saved devices before loading or they'd be dropped.
func _init_config() -> void:
	var saved: Variant = ConfLib.load_config(conf_dir.path_join("config.json"))
	if saved is Dictionary:
		for key: String in ["input_device", "output_device"]:
			if saved.get(key) is String:
				_add_device_option(key, saved[key])
	super()


func handle_config() -> void:
	var data: Dictionary = config.get_as_dict()
	_apply_audio_settings(data)
	_apply_shortcut("mute", data["mute_shortcut"])
	_apply_shortcut("deafen", data["deafen_shortcut"])

	_client.set_query(
		data["query_enabled"],
		data["address"],
		data["query_port"],
		data["query_login"],
		data["query_password"],
		data["query_refresh"]
	)

	var connect_settings: Array = [
		data["address"], data["nickname"], data["password"], data["channel"]
	]
	if connect_settings != _connect_settings:
		var first_load: bool = _connect_settings.is_empty()
		var had_address: bool = (
			not first_load and not (_connect_settings[0] as String).strip_edges().is_empty()
		)
		_connect_settings = connect_settings
		# Reconnect with the new settings, or connect once a first address is set.
		if (
			not first_load
			and (_status != Status.DISCONNECTED or (not had_address and data["auto_connect"]))
		):
			_connect()


func edit_config() -> void:
	_refresh_device_list("input_device", TeamSpeakNative.list_input_devices())
	_refresh_device_list("output_device", TeamSpeakNative.list_output_devices())

	var page_keys: int = 0
	var editors: Array[Config.ConfigEditor] = []
	var pages: Array[Control] = []
	for title: String in SETTINGS_PAGES:
		# A page config shares the objects of the real one, which gets the values on confirm.
		var page_config: Config = Config.new()
		for key: String in SETTINGS_PAGES[title]:
			assert(config.get_object(key), "No setting %s in the config" % key)
			page_config.add_object(config.get_object(key))
			page_keys += 1
		var editor: Config.ConfigEditor = page_config.generate_editor()
		editors.append(editor)

		var page: VBoxContainer = VBoxContainer.new()
		page.name = title
		page.size_flags_horizontal = Control.SIZE_EXPAND_FILL
		page.add_theme_constant_override("separation", 16)
		page.add_child(editor)
		if title == "Audio":
			var threshold_editor: Config.SliderEditor = editor.get_editor("voice_threshold")
			var threshold_slider: HSlider = threshold_editor.get_slider()
			threshold_slider.custom_minimum_size.y = LevelMeter.HEIGHT
			threshold_slider.add_child(LevelMeter.new(_client))
			page.add_child(HSeparator.new())
			page.add_child(
				MicTest.new(
					_client,
					editor,
					_apply_audio_settings,
					func restore() -> void: _apply_audio_settings(config.get_as_dict())
				)
			)
		pages.append(page)
	assert(page_keys == config.get_objects().size(), "A setting is missing from SETTINGS_PAGES")

	PopupManager.init_popup(
		pages,
		func apply_and_save() -> void:
			var values: Dictionary = {}
			for editor: Config.ConfigEditor in editors:
				values.merge(editor.serialize())
			config.apply_dict(values)
			config.save()
	)


func _connect() -> void:
	var data: Dictionary = config.get_as_dict()
	if (data["address"] as String).strip_edges().is_empty():
		_update_status_label("Set a server address in the panel settings")
		return
	_client.connect_to_server(
		data["address"], data["nickname"], _identity, data["channel"], data["password"]
	)


# Takes config values, either saved ones or the settings editor's while it's open.
func _apply_audio_settings(values: Dictionary) -> void:
	_client.set_voice_threshold(values["voice_threshold"])
	_client.set_noise_suppression(values["noise_suppression"])
	_client.set_input_gain(clampi(values["input_volume"], 0, MAX_VOLUME_PERCENT) / 100.0)
	_client.set_output_volume(clampi(values["output_volume"], 0, MAX_VOLUME_PERCENT) / 100.0)
	_client.set_sound_volume(clampi(values["sound_volume"], 0, MAX_SOUND_VOLUME_PERCENT) / 100.0)
	# Reopening the devices interrupts audio, so only when they change.
	var devices: Array = [values["input_device"], values["output_device"]]
	if devices != _devices:
		_devices = devices
		_client.set_devices(devices[0], devices[1])


# Lists the devices that are there now, keeping the saved one even if it's unplugged.
func _refresh_device_list(key: String, devices: PackedStringArray) -> void:
	var object: Config.StringArrayObject = config.get_object(key)
	var names: Array[String] = []
	for device: String in devices:
		names.append(device)
	if not names.has(object.get_value()):
		names.append(object.get_value())
	object.set_string_array(names)


func _add_device_option(key: String, device: String) -> void:
	var object: Config.StringArrayObject = config.get_object(key)
	var names: Array[String] = object.get_string_array()
	if not names.has(device):
		names.append(device)
		object.set_string_array(names)


#region Persistence


func _load_identity() -> void:
	var path: String = conf_dir.path_join(IDENTITY_FILE)
	if FileAccess.file_exists(path):
		_identity = FileAccess.get_file_as_string(path).strip_edges()
	if _identity.is_empty():
		_identity = TeamSpeakNative.create_identity()
		_save_identity()


func _save_identity() -> void:
	DirAccess.make_dir_recursive_absolute(conf_dir)
	var file: FileAccess = FileAccess.open(conf_dir.path_join(IDENTITY_FILE), FileAccess.WRITE)
	if not file:
		push_error("TeamSpeak: Failed to save identity: ", FileAccess.get_open_error())
		return
	file.store_string(_identity)


func _load_state() -> void:
	var path: String = conf_dir.path_join(STATE_FILE)
	if not FileAccess.file_exists(path):
		return
	var state: Variant = JSON.parse_string(FileAccess.get_file_as_string(path))
	if not state is Dictionary:
		return
	_input_muted = state.get("input_muted", false)
	_output_muted = state.get("output_muted", false)
	_volumes = state.get("volumes", {})
	var shares: Variant = state.get("channel_list_shares")
	if shares is Dictionary:
		_channel_list_shares = shares


func _save_state() -> void:
	DirAccess.make_dir_recursive_absolute(conf_dir)
	var file: FileAccess = FileAccess.open(conf_dir.path_join(STATE_FILE), FileAccess.WRITE)
	if not file:
		push_error("TeamSpeak: Failed to save state: ", FileAccess.get_open_error())
		return
	(
		file
		. store_string(
			(
				JSON
				. stringify(
					{
						"input_muted": _input_muted,
						"output_muted": _output_muted,
						"volumes": _volumes,
						"channel_list_shares": _channel_list_shares,
					},
					"\t"
				)
			)
		)
	)


#endregion

#region Client signals


func _on_status_changed(state: int, message: String) -> void:
	var was_connected: bool = _status == Status.CONNECTED
	_status = state as Status
	if _status == Status.CONNECTED and not was_connected:
		_client.play_sound("connect")
	elif was_connected and _status != Status.CONNECTED:
		_client.play_sound("disconnect")
	if _status == Status.CONNECTED:
		# Polling stops while connected, so the list would go stale.
		_online = {}
	else:
		_talking.clear()
	if _status == Status.DISCONNECTED:
		_snapshot = {}
		_rebuild_channel_list()
	_update_status_label(message)


func _on_tree_changed(snapshot: Dictionary) -> void:
	_play_channel_sounds(_snapshot, snapshot)
	_snapshot = snapshot
	_rebuild_channel_list()
	_update_status_label("")
	_update_private_tab_titles()


func _play_channel_sounds(old: Dictionary, new: Dictionary) -> void:
	var own_id: int = new.get("own_client_id", -1)
	# Nothing to compare on the first snapshot after connecting.
	if own_id == -1 or old.get("own_client_id", -1) != own_id:
		return
	var old_channel: int = _client_channel(old, own_id)
	var new_channel: int = _client_channel(new, own_id)
	if old_channel == -1 or new_channel == -1:
		return
	if new_channel != old_channel:
		_client.play_sound("channel_switch")
		return
	var before: Dictionary = _channel_members(old, old_channel)
	var after: Dictionary = _channel_members(new, new_channel)
	if after.keys().any(func(id: int) -> bool: return not before.has(id)):
		_client.play_sound("join")
	elif before.keys().any(func(id: int) -> bool: return not after.has(id)):
		_client.play_sound("leave")


func _channel_members(snapshot: Dictionary, channel_id: int) -> Dictionary:
	var members: Dictionary = {}
	for client: Dictionary in snapshot.get("clients", []):
		if client["channel"] == channel_id:
			members[client["id"]] = true
	return members


func _client_channel(snapshot: Dictionary, client_id: int) -> int:
	for client: Dictionary in snapshot.get("clients", []):
		if client["id"] == client_id:
			return client["channel"]
	return -1


func _on_online_list_changed(snapshot: Dictionary) -> void:
	_online = snapshot
	if _status != Status.CONNECTED:
		_rebuild_channel_list()
	_update_status_label(_status_message)


func _on_query_error_changed(message: String) -> void:
	_query_error = message
	_update_status_label(_status_message)


func _on_talking_changed(client_id: int, talking: bool) -> void:
	if talking:
		_talking[client_id] = true
	else:
		_talking.erase(client_id)
	var icon: TextureRect = _talk_icons.get(client_id)
	if icon:
		icon.texture = TALKING_ICON if talking else IDLE_ICON


func _on_text_message_received(
	mode: int, target_id: int, from_id: int, from_name: String, from_uid: String, text: String
) -> void:
	var tab: RichTextLabel
	match mode:
		ChatMode.SERVER:
			tab = _chat_tabs.get_child(0)
		ChatMode.CHANNEL:
			tab = _chat_tabs.get_child(1)
		_:
			# The server echoes our own private messages, addressed to the other client.
			if from_id == _own_client_id():
				var target: Dictionary = _find_client(target_id)
				if target.is_empty():
					return
				tab = _get_private_tab(target["uid"], target["name"])
			else:
				tab = _get_private_tab(from_uid, from_name)
	var is_own: bool = from_id == _own_client_id()
	_append_message(tab, from_name, text, is_own)
	if not is_own:
		_client.play_sound("message")


func _on_client_notice(text: String) -> void:
	_append_system(_chat_tabs.get_child(0), text)


func _on_poked(_from_id: int, from_name: String, _from_uid: String, text: String) -> void:
	_append_system(_chat_tabs.get_child(0), "%s poked you: %s" % [from_name, text])
	_client.play_sound("poke")

	var label: Label = Label.new()
	label.text = "%s poked you" % from_name
	if not text.is_empty():
		label.text += ":\n\n" + text
	label.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	label.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	# Don't replace a popup that's already open, e.g. the settings.
	if PopupManager.get_stack_size() > 0:
		PopupManager.push_stack_item([label])
	else:
		PopupManager.init_popup([label])
	PopupManager.set_title("Poke")


func _on_identity_changed(identity: String) -> void:
	_identity = identity
	_save_identity()


func _on_error_occurred(message: String) -> void:
	push_warning("TeamSpeak: ", message)
	_append_system(_chat_tabs.get_current_tab_control(), message, ERROR_COLOR)


#endregion

#region Top bar


func _update_status_label(message: String) -> void:
	_status_message = message
	var text: String
	match _status:
		Status.CONNECTED:
			text = "Connected to %s" % _snapshot.get("server_name", "server")
		Status.CONNECTING:
			text = "Connecting"
		Status.RECONNECTING:
			text = "Reconnecting"
		_:
			text = "Disconnected"
	if not message.is_empty():
		text += ": " + message
	var tooltip: String = text
	if _showing_online_list():
		text += " (%d online)" % _online["clients"].size()
	elif _status != Status.CONNECTED and not _query_error.is_empty():
		text += " (online list unavailable)"
		tooltip += "\nOnline list: " + _query_error
	_status_label.text = text
	_status_label.tooltip_text = tooltip
	var disconnected: bool = _status == Status.DISCONNECTED
	_connect_button.icon = CONNECT_ICON if disconnected else DISCONNECT_ICON
	_connect_button.tooltip_text = "Connect" if disconnected else "Disconnect"


func _on_connect_button_pressed() -> void:
	if _status == Status.DISCONNECTED:
		_connect()
	else:
		_client.disconnect_from_server()


# Through the coordinator, like edit mode, so the popup gets the panel's title.
func _on_settings_button_pressed() -> void:
	var node: Node = get_parent()
	while node and not node is LayoutPanel:
		node = node.get_parent()
	if node:
		PluginCoordinator.edit_panel(node as LayoutPanel)
	else:
		edit_config()


func _on_mute_button_toggled(pressed: bool) -> void:
	_input_muted = pressed
	_client.set_input_muted(pressed)
	_client.play_sound("mute" if pressed else "unmute")
	_update_mute_icons()
	_save_state()


func _on_deafen_button_toggled(pressed: bool) -> void:
	_output_muted = pressed
	_client.set_output_muted(pressed)
	_client.play_sound("deafen" if pressed else "undeafen")
	_update_mute_icons()
	_save_state()


func _apply_shortcut(shortcut_name: String, shortcut: String) -> void:
	if _applied_shortcuts.get(shortcut_name) == shortcut:
		return
	_applied_shortcuts[shortcut_name] = shortcut
	var error: String = _shortcuts.set_shortcut(shortcut_name, shortcut)
	if not error.is_empty():
		_on_error_occurred("%s shortcut: %s" % [shortcut_name.capitalize(), error])


func _on_shortcut_pressed(shortcut_name: String) -> void:
	match shortcut_name:
		"mute":
			_mute_button.button_pressed = not _mute_button.button_pressed
		"deafen":
			_deafen_button.button_pressed = not _deafen_button.button_pressed


func _update_mute_icons() -> void:
	_mute_button.icon = MIC_OFF_ICON if _input_muted else MIC_ICON
	_mute_button.tooltip_text = "Unmute microphone" if _input_muted else "Mute microphone"
	_deafen_button.icon = SPEAKER_OFF_ICON if _output_muted else SPEAKER_ICON
	_deafen_button.tooltip_text = "Unmute sound" if _output_muted else "Mute sound"


# The theme's button style puts the text right at the edges.
func _pad_button(button: Button) -> void:
	for state: String in ["normal", "hover", "pressed", "hover_pressed", "disabled", "focus"]:
		var style: StyleBox = button.get_theme_stylebox(state).duplicate()
		style.content_margin_left = BUTTON_PADDING
		style.content_margin_right = BUTTON_PADDING
		button.add_theme_stylebox_override(state, style)


func _update_layout() -> void:
	_body.vertical = size.x < size.y * PORTRAIT_ASPECT
	_apply_split()


func _split_orientation() -> String:
	return "portrait" if _body.vertical else "landscape"


# Kept as stretch ratios rather than a pixel offset, so the split scales with the panel.
func _apply_split() -> void:
	var share: float = clampf(
		_channel_list_shares.get(_split_orientation(), DEFAULT_CHANNEL_LIST_SHARE), 0.0, 1.0
	)
	_channel_scroll.size_flags_stretch_ratio = share
	_chat_box.size_flags_stretch_ratio = 1.0 - share
	_body.split_offsets = PackedInt32Array([0])


# Deferred after a drag, so the children are laid out at the dragged position.
func _save_split() -> void:
	var axis: int = 1 if _body.vertical else 0
	var channel_list_length: float = _channel_scroll.size[axis]
	var total: float = channel_list_length + _chat_box.size[axis]
	if total <= 0.0:
		return
	_channel_list_shares[_split_orientation()] = channel_list_length / total
	_apply_split()
	_save_state()


#endregion

#region Channel list


func _rebuild_channel_list() -> void:
	for child: Node in _channel_list.get_children():
		child.queue_free()
	_talk_icons.clear()
	var online_list: bool = _showing_online_list()
	var tree: Dictionary = _online if online_list else _snapshot
	if tree.is_empty():
		return

	var clients_by_channel: Dictionary = {}
	for client: Dictionary in tree["clients"]:
		if not clients_by_channel.has(client["channel"]):
			clients_by_channel[client["channel"]] = []
		clients_by_channel[client["channel"]].append(client)

	var own_id: int = -1 if online_list else _own_client_id()
	var own_channel: int = _find_client(own_id).get("channel", -1)
	for channel: Dictionary in tree["channels"]:
		var channel_row: Button = _create_channel_row(channel, channel["id"] == own_channel)
		_channel_list.add_child(channel_row)
		for client: Dictionary in clients_by_channel.get(channel["id"], []):
			var client_row: Button = _create_client_row(
				client, channel["depth"] + 1, client["id"] == own_id
			)
			# Pokes and messages need a connection.
			if online_list:
				client_row.disabled = true
			_channel_list.add_child(client_row)


# The query's list replaces the live tree whenever we aren't connected, it's fresher than a stale tree.
func _showing_online_list() -> bool:
	return _status != Status.CONNECTED and not _online.is_empty()


func _create_channel_row(channel: Dictionary, is_own_channel: bool) -> Button:
	var row: Button = _create_row(channel["depth"])
	var hbox: HBoxContainer = row.get_child(0)
	var label: Label = hbox.get_child(1)
	label.text = channel["name"]

	var spacer: RegExMatch = (
		_spacer_regex.search(channel["name"]) if channel["depth"] == 0 else null
	)
	if spacer:
		_apply_spacer(label, spacer.get_string(1), spacer.get_string(2))
	else:
		_add_row_icon(hbox, CHANNEL_ICON, 1)
		if channel["has_password"]:
			label.text += " (password)"
		if channel["needed_talk_power"] > 0:
			row.tooltip_text = "Needs talk power %d to speak" % channel["needed_talk_power"]
	if is_own_channel:
		label.add_theme_color_override("font_color", OWN_NAME_COLOR)
	row.pressed.connect(_on_channel_pressed.bind(channel))
	return row


func _create_client_row(client: Dictionary, depth: int, is_own: bool) -> Button:
	var row: Button = _create_row(depth)
	var hbox: HBoxContainer = row.get_child(0)
	var label: Label = hbox.get_child(1)
	label.text = client["name"]
	if client["away"]:
		label.text += (
			" (away%s)" % ((": " + client["away_message"]) if client["away_message"] else "")
		)
	if is_own:
		label.add_theme_color_override("font_color", OWN_NAME_COLOR)

	_talk_icons[client["id"]] = _add_row_icon(
		hbox, TALKING_ICON if _talking.has(client["id"]) else IDLE_ICON, 1
	)
	if client["input_muted"] or not client["input_hardware_enabled"]:
		_add_row_icon(hbox, MIC_OFF_ICON)
	if client["output_muted"] or not client["output_hardware_enabled"]:
		_add_row_icon(hbox, SPEAKER_OFF_ICON)
	if not is_own:
		row.pressed.connect(_on_client_pressed.bind(client))
	return row


# A flat button holding [indent, name label], icons get inserted around the label.
func _create_row(depth: int) -> Button:
	var row: Button = Button.new()
	row.flat = true
	row.custom_minimum_size = Vector2(0, ROW_HEIGHT)
	row.focus_mode = Control.FOCUS_NONE
	row.clip_contents = true

	var hbox: HBoxContainer = HBoxContainer.new()
	hbox.set_anchors_and_offsets_preset(Control.PRESET_FULL_RECT)
	hbox.mouse_filter = Control.MOUSE_FILTER_IGNORE
	row.add_child(hbox)

	var indent: Control = Control.new()
	indent.custom_minimum_size = Vector2(INDENT * depth, 0)
	indent.mouse_filter = Control.MOUSE_FILTER_IGNORE
	hbox.add_child(indent)

	var label: Label = Label.new()
	label.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	label.text_overrun_behavior = TextServer.OVERRUN_TRIM_ELLIPSIS
	label.vertical_alignment = VERTICAL_ALIGNMENT_CENTER
	label.mouse_filter = Control.MOUSE_FILTER_IGNORE
	hbox.add_child(label)
	return row


func _add_row_icon(hbox: HBoxContainer, texture: Texture2D, index: int = -1) -> TextureRect:
	var icon: TextureRect = TextureRect.new()
	icon.texture = texture
	icon.custom_minimum_size = Vector2(ROW_ICON_SIZE, ROW_ICON_SIZE)
	icon.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	icon.stretch_mode = TextureRect.STRETCH_KEEP_ASPECT_CENTERED
	icon.mouse_filter = Control.MOUSE_FILTER_IGNORE
	hbox.add_child(icon)
	if index >= 0:
		hbox.move_child(icon, index)
	return icon


# TeamSpeak spacer channels: [spacer], [cspacer] centered, [rspacer] right, [*spacer] repeated.
func _apply_spacer(label: Label, kind: String, text: String) -> void:
	label.text = text
	label.add_theme_color_override("font_color", Color(SYSTEM_COLOR))
	match kind:
		"c":
			label.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
		"r":
			label.horizontal_alignment = HORIZONTAL_ALIGNMENT_RIGHT
		"*":
			if not text.is_empty():
				label.text = text.repeat(ceili(200.0 / text.length()))
				label.text_overrun_behavior = TextServer.OVERRUN_TRIM_CHAR


func _on_channel_pressed(channel: Dictionary) -> void:
	if _status != Status.CONNECTED:
		return
	if channel["id"] == _find_client(_own_client_id()).get("channel", -1):
		return
	if channel["has_password"]:
		_on_error_occurred("Joining password-protected channels isn't supported yet")
		return
	_client.join_channel(channel["id"])


func _on_client_pressed(client: Dictionary) -> void:
	var uid: String = client["uid"]
	var old_volume: float = _volumes.get(uid, 1.0)
	var content: VBoxContainer = VBoxContainer.new()
	content.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	content.add_theme_constant_override("separation", 16)

	var volume_label: Label = Label.new()
	content.add_child(volume_label)
	var slider: HSlider = HSlider.new()
	slider.min_value = 0.0
	slider.max_value = MAX_CLIENT_VOLUME
	slider.step = 0.05
	slider.value = old_volume
	slider.custom_minimum_size = Vector2(0, 40)
	content.add_child(slider)
	var show_volume: Callable = func(value: float) -> void:
		volume_label.text = "Volume: %d%%" % roundi(value * 100)
		# Live preview, reverted on cancel.
		_client.set_client_volume(uid, value)
	show_volume.call(old_volume)
	slider.value_changed.connect(show_volume)

	var message_button: Button = Button.new()
	message_button.text = "Send private message"
	message_button.custom_minimum_size = Vector2(0, 44)
	message_button.pressed.connect(
		func() -> void:
			_chat_tabs.current_tab = _get_private_tab(uid, client["name"]).get_index()
			_set_volume(uid, slider.value)
			PopupManager.close_popup()
	)
	content.add_child(message_button)

	var poke_row: HBoxContainer = HBoxContainer.new()
	var poke_edit: LineEdit = LineEdit.new()
	poke_edit.placeholder_text = "Poke message"
	poke_edit.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	poke_edit.custom_minimum_size = Vector2(0, 44)
	poke_row.add_child(poke_edit)
	var poke_button: Button = Button.new()
	poke_button.text = "Poke"
	poke_button.custom_minimum_size = Vector2(0, 44)
	poke_button.pressed.connect(
		func() -> void:
			_client.poke(client["id"], poke_edit.text)
			poke_edit.clear()
	)
	poke_row.add_child(poke_button)
	content.add_child(poke_row)

	PopupManager.init_popup(
		[content],
		func() -> void: _set_volume(uid, slider.value),
		func() -> void: _client.set_client_volume(uid, _volumes.get(uid, 1.0))
	)
	PopupManager.set_title(client["name"])


func _set_volume(uid: String, volume: float) -> void:
	if is_equal_approx(volume, 1.0):
		_volumes.erase(uid)
	else:
		_volumes[uid] = volume
	_client.set_client_volume(uid, volume)
	_save_state()


func _own_client_id() -> int:
	return _snapshot.get("own_client_id", -1)


func _find_client(id: int) -> Dictionary:
	for client: Dictionary in _snapshot.get("clients", []):
		if client["id"] == id:
			return client
	return {}


func _find_client_by_uid(uid: String) -> Dictionary:
	for client: Dictionary in _snapshot.get("clients", []):
		if client["uid"] == uid:
			return client
	return {}


#endregion

#region Chat


func _get_private_tab(uid: String, client_name: String) -> RichTextLabel:
	if _private_tabs.has(uid):
		return _private_tabs[uid]
	var tab: RichTextLabel = RichTextLabel.new()
	tab.bbcode_enabled = true
	tab.scroll_following = true
	tab.set_meta("uid", uid)
	tab.set_meta("client_name", client_name)
	_chat_tabs.add_child(tab)
	_private_tabs[uid] = tab
	_update_tab_title(tab)
	return tab


func _append_message(tab: RichTextLabel, sender: String, text: String, is_own: bool) -> void:
	var time: String = Time.get_time_string_from_system().left(5)
	var name_color: String = OWN_NAME_COLOR.to_html(false) if is_own else "ffffff"
	tab.append_text(
		(
			"[color=%s]%s[/color] [b][color=#%s]%s[/color][/b]: %s\n"
			% [
				SYSTEM_COLOR,
				time,
				name_color,
				_escape(sender),
				_escape(_url_tag_regex.sub(text, "", true))
			]
		)
	)
	_mark_unread(tab)


func _append_system(tab: RichTextLabel, text: String, color: String = SYSTEM_COLOR) -> void:
	if not tab:
		return
	var time: String = Time.get_time_string_from_system().left(5)
	tab.append_text("[color=%s]%s %s[/color]\n" % [color, time, _escape(text)])


# TeamSpeak messages are BBCode too; show everything as plain text.
func _escape(text: String) -> String:
	return text.replace("[", "[lb]")


func _mark_unread(tab: RichTextLabel) -> void:
	if tab == _chat_tabs.get_current_tab_control():
		return
	_unread[tab] = _unread.get(tab, 0) + 1
	_update_tab_title(tab)


func _update_tab_title(tab: RichTextLabel) -> void:
	var title: String = tab.get_meta("client_name", tab.name)
	if tab.has_meta("uid"):
		# Mark private chats with users that left.
		var client: Dictionary = _find_client_by_uid(tab.get_meta("uid"))
		if not client.is_empty():
			title = client["name"]
			tab.set_meta("client_name", title)
		elif not _snapshot.is_empty():
			title += " (offline)"
	if _unread.get(tab, 0) > 0:
		title += " (%d)" % _unread[tab]
	_chat_tabs.set_tab_title(tab.get_index(), title)


func _update_private_tab_titles() -> void:
	for tab: RichTextLabel in _private_tabs.values():
		_update_tab_title(tab)


func _on_chat_tab_changed(index: int) -> void:
	var tab: RichTextLabel = _chat_tabs.get_tab_control(index)
	_unread.erase(tab)
	_update_tab_title(tab)
	_update_tab_close_button(index)


# The close button policy is for the whole tab bar, which only shows it on the active tab.
func _update_tab_close_button(index: int) -> void:
	var tab_bar: TabBar = _chat_tabs.get_tab_bar()
	if index >= FIRST_PRIVATE_TAB:
		tab_bar.tab_close_display_policy = TabBar.CLOSE_BUTTON_SHOW_ACTIVE_ONLY
	else:
		tab_bar.tab_close_display_policy = TabBar.CLOSE_BUTTON_SHOW_NEVER


func _on_chat_tab_close_pressed(index: int) -> void:
	var tab: RichTextLabel = _chat_tabs.get_tab_control(index)
	_private_tabs.erase(tab.get_meta("uid"))
	_unread.erase(tab)
	tab.queue_free()


func _send_message() -> void:
	var text: String = _message_edit.text.strip_edges()
	if text.is_empty():
		return
	if _status != Status.CONNECTED:
		_on_error_occurred("Not connected")
		return
	var index: int = _chat_tabs.current_tab
	if index == 0:
		_client.send_text_message(ChatMode.SERVER, 0, text)
	elif index == 1:
		_client.send_text_message(ChatMode.CHANNEL, 0, text)
	else:
		var client: Dictionary = _find_client_by_uid(
			_chat_tabs.get_tab_control(index).get_meta("uid")
		)
		if client.is_empty():
			_on_error_occurred("This user is offline")
			return
		_client.send_text_message(ChatMode.PRIVATE, client["id"], text)
	_message_edit.clear()


#endregion


## The microphone level meter and loopback test in the settings popup.
## Audio setting changes apply live while the popup is open and are reverted when it closes.
class MicTest:
	extends VBoxContainer

	var _client: Node
	var _config_editor: Config.ConfigEditor
	var _apply: Callable
	var _restore: Callable
	var _test_button: Button = Button.new()

	func _init(
		client: Node, config_editor: Config.ConfigEditor, apply: Callable, restore: Callable
	) -> void:
		_client = client
		_config_editor = config_editor
		_apply = apply
		_restore = restore
		size_flags_horizontal = Control.SIZE_EXPAND_FILL
		add_theme_constant_override("separation", 8)

		var title: Label = Label.new()
		title.text = "Microphone test"
		add_child(title)
		var hint: Label = Label.new()
		hint.text = (
			"Plays your voice back the way others hear it, after microphone volume, noise suppression and voice "
			+ "activation. Nothing is sent to the server while the test runs."
		)
		hint.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
		hint.add_theme_color_override("font_color", Color(SYSTEM_COLOR))
		add_child(hint)

		_test_button.text = "Start microphone test"
		_test_button.toggle_mode = true
		_test_button.custom_minimum_size = Vector2(0, 44)
		_test_button.toggled.connect(_on_test_button_toggled)
		add_child(_test_button)

	func _process(_delta: float) -> void:
		_apply.call(_config_editor.serialize())

	# A stacked popup (e.g. a poke) takes the page out of the tree for a while, so the test
	# resumes when it comes back.
	func _enter_tree() -> void:
		if _test_button.button_pressed:
			_client.set_loopback(true)

	func _exit_tree() -> void:
		_client.set_loopback(false)
		_restore.call()

	func _on_test_button_toggled(pressed: bool) -> void:
		_client.set_loopback(pressed)
		_test_button.text = "Stop microphone test" if pressed else "Start microphone test"


## The microphone level, drawn behind the voice activation threshold slider it's added to.
class LevelMeter:
	extends Control

	const MIN_DB: float = -80.0
	# Taller than a plain slider, so the bar is easy to see behind the handle.
	const HEIGHT: float = 32.0
	const ACTIVE_COLOR: Color = Color("#4fc3f7")
	const INACTIVE_COLOR: Color = Color("#6b7480")
	const BACKGROUND_COLOR: Color = Color(1, 1, 1, 0.08)
	const CORNER_RADIUS: int = 4

	var _client: Node
	var _background_style: StyleBoxFlat = _rounded_box(BACKGROUND_COLOR)
	var _level_style: StyleBoxFlat = _rounded_box(ACTIVE_COLOR)

	func _init(client: Node) -> void:
		_client = client
		show_behind_parent = true
		mouse_filter = Control.MOUSE_FILTER_IGNORE
		set_anchors_preset(Control.PRESET_FULL_RECT)

	func _process(_delta: float) -> void:
		queue_redraw()

	func _draw() -> void:
		var slider: HSlider = get_parent()
		var level: float = _client.get_input_level()
		draw_style_box(_background_style, Rect2(Vector2.ZERO, size))
		# Same mapping as the slider's handle, so the bar reaches the handle right at the threshold.
		var grabber_width: float = slider.get_theme_icon("grabber").get_width()
		var start: float = grabber_width / 2.0
		var span: float = size.x - grabber_width
		if slider.get_theme_constant("center_grabber"):
			start = 0.0
			span = size.x
		var fraction: float = clampf(
			(level - slider.min_value) / (slider.max_value - slider.min_value), 0.0, 1.0
		)
		if fraction > 0.0:
			_level_style.bg_color = ACTIVE_COLOR if level >= slider.value else INACTIVE_COLOR
			draw_style_box(_level_style, Rect2(0, 0, start + span * fraction, size.y))

	static func _rounded_box(color: Color) -> StyleBoxFlat:
		var style: StyleBoxFlat = StyleBoxFlat.new()
		style.bg_color = color
		style.set_corner_radius_all(CORNER_RADIUS)
		return style
