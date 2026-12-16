use std::sync::Arc;

use std::time::Duration;

use godot::prelude::*;

use crate::audio::{self, AudioSettings};
use crate::query::QueryConfig;
use crate::session::{
    self, AudioMode, Command, ConnectConfig, SessionEvent, SessionHandle, Snapshot, TextTarget,
};
use crate::sounds::Sound;

/// A TeamSpeak 3 voice client.
///
/// The connection and audio run on a background thread. Events are delivered as signals
/// from [method Node._process], so the node has to be in the tree.
#[derive(GodotClass)]
#[class(base = Node)]
pub struct TeamSpeakClient {
    base: Base<Node>,
    settings: Arc<AudioSettings>,
    session: Option<SessionHandle>,
}

#[godot_api]
impl INode for TeamSpeakClient {
    fn init(base: Base<Node>) -> Self {
        Self {
            base,
            settings: Arc::new(AudioSettings::default()),
            session: None,
        }
    }

    fn process(&mut self, _delta: f64) {
        let Some(session) = &self.session else {
            return;
        };
        let events: Vec<SessionEvent> = session.events.try_iter().collect();
        for event in events {
            self.emit_event(event);
        }
    }
    // No shutdown in exit_tree: the dock reparents panels when they're moved, and the session
    // has to survive that. It ends when the node is freed and drops it.
}

#[godot_api]
impl TeamSpeakClient {
    /// [param state] is 0 disconnected, 1 connecting, 2 connected, 3 reconnecting.
    #[signal]
    fn status_changed(state: i64, message: GString);

    /// The whole channel tree, see [method get_snapshot_format].
    #[signal]
    fn tree_changed(snapshot: VarDictionary);

    #[signal]
    fn talking_changed(client_id: i64, talking: bool);

    /// [param mode] is 0 server, 1 channel, 2 private. For private messages [param target_id] is
    /// the receiving client.
    #[signal]
    fn text_message_received(
        mode: i64,
        target_id: i64,
        from_id: i64,
        from_name: GString,
        from_uid: GString,
        text: GString,
    );

    #[signal]
    fn poked(from_id: i64, from_name: GString, from_uid: GString, text: GString);

    /// The identity's security level was raised, save the new identity.
    #[signal]
    fn identity_changed(identity: GString);

    #[signal]
    fn error_occurred(message: GString);

    /// Who's online according to the server query while not connected, in the
    /// [signal tree_changed] format. Empty when unavailable.
    #[signal]
    fn online_list_changed(snapshot: VarDictionary);

    /// Why the server query fails, empty once it works again.
    #[signal]
    fn query_error_changed(message: GString);

    /// Someone connected, left or switched channels, as a line for the server chat.
    #[signal]
    fn client_notice(text: GString);

    /// Connects, or reconnects with the new settings if already connected.
    /// [param channel] is a channel path like "Lobby/Sub" or empty for the default channel.
    #[func]
    fn connect_to_server(
        &mut self,
        address: GString,
        nickname: GString,
        identity: GString,
        channel: GString,
        password: GString,
    ) {
        self.send(Command::Connect(ConnectConfig {
            address: address.to_string(),
            nickname: nickname.to_string(),
            identity: identity.to_string(),
            channel: channel.to_string(),
            password: password.to_string(),
        }));
    }

    #[func]
    fn disconnect_from_server(&mut self) {
        self.send(Command::Disconnect);
    }

    /// Device names as returned by [method list_input_devices] and [method list_output_devices].
    #[func]
    fn set_devices(&mut self, input: GString, output: GString) {
        self.send(Command::SetDevices {
            input: input.to_string(),
            output: output.to_string(),
        });
    }

    /// Voice activation threshold in dBFS.
    #[func]
    fn set_voice_threshold(&mut self, db: f32) {
        self.settings.set_threshold_db(db);
    }

    #[func]
    fn set_noise_suppression(&mut self, enabled: bool) {
        self.settings.set_noise_suppression(enabled);
    }

    /// Microphone amplification for what others hear, 1.0 is unchanged.
    #[func]
    fn set_input_gain(&mut self, gain: f32) {
        self.settings.set_input_gain(gain);
    }

    /// Volume of voices and the microphone test, 1.0 is unchanged.
    #[func]
    fn set_output_volume(&mut self, volume: f32) {
        self.settings.set_output_volume(volume);
    }

    /// Volume of the sounds from [method play_sound], separate from the output volume. 1.0 is
    /// unchanged.
    #[func]
    fn set_sound_volume(&mut self, volume: f32) {
        self.settings.set_sound_volume(volume);
    }

    #[func]
    fn set_input_muted(&mut self, muted: bool) {
        self.send(Command::SetInputMuted(muted));
    }

    #[func]
    fn set_output_muted(&mut self, muted: bool) {
        self.send(Command::SetOutputMuted(muted));
    }

    /// Lists who's online through the server query (TCP [param query_port]) while not
    /// connected, without showing up as a client. An empty [param login] queries anonymously.
    /// Mute and away changes show up within [param refresh_seconds] (1 to 240).
    #[func]
    fn set_query(
        &mut self,
        enabled: bool,
        address: GString,
        query_port: i64,
        login: GString,
        password: GString,
        refresh_seconds: i64,
    ) {
        let config = enabled
            .then(|| {
                QueryConfig::new(
                    &address.to_string(),
                    query_port.clamp(1, u16::MAX as i64) as u16,
                    &login.to_string(),
                    &password.to_string(),
                )
            })
            .flatten()
            .map(|c| c.with_refresh(Duration::from_secs(refresh_seconds.max(0) as u64)));
        self.send(Command::SetQuery(config));
    }

    /// Microphone test: plays our own voice as others would hear it (noise suppression, voice
    /// activation, Opus) on the output device instead of sending it. Works while disconnected.
    #[func]
    fn set_loopback(&mut self, enabled: bool) {
        self.send(Command::SetLoopback(enabled));
    }

    /// Plays a notification sound on the output device, also while deafened or disconnected.
    /// [param name] is one of mute, unmute, deafen, undeafen, connect, disconnect, message, poke,
    /// join, leave or channel_switch.
    #[func]
    fn play_sound(&mut self, name: GString) {
        match Sound::from_name(&name.to_string()) {
            Some(sound) => self.send(Command::PlaySound(sound)),
            None => godot_error!("TeamSpeak: Unknown sound {name}"),
        }
    }

    #[func]
    fn join_channel(&mut self, channel_id: i64) {
        self.send(Command::JoinChannel(channel_id as u64));
    }

    /// [param mode] is 0 server, 1 channel, 2 private to [param client_id].
    #[func]
    fn send_text_message(&mut self, mode: i64, client_id: i64, text: GString) {
        let target = match mode {
            0 => TextTarget::Server,
            1 => TextTarget::Channel,
            _ => TextTarget::Client(client_id as u16),
        };
        self.send(Command::SendText {
            target,
            text: text.to_string(),
        });
    }

    #[func]
    fn poke(&mut self, client_id: i64, text: GString) {
        self.send(Command::Poke {
            client: client_id as u16,
            text: text.to_string(),
        });
    }

    /// Playback volume of a user by unique id, 1.0 is unchanged.
    #[func]
    fn set_client_volume(&mut self, uid: GString, volume: f32) {
        self.send(Command::SetClientVolume {
            uid: uid.to_string(),
            volume,
        });
    }

    /// The microphone level in dBFS after noise suppression, for a level meter.
    #[func]
    fn get_input_level(&self) -> f32 {
        if self.session.is_none() {
            return audio::SILENCE_DB;
        }
        self.settings.input_level_db()
    }

    /// A new identity in the TeamSpeak 3 export format.
    #[func]
    fn create_identity() -> GString {
        GString::from(&session::create_identity())
    }

    #[func]
    fn list_input_devices() -> PackedStringArray {
        audio::input_device_names()
            .iter()
            .map(GString::from)
            .collect()
    }

    #[func]
    fn list_output_devices() -> PackedStringArray {
        audio::output_device_names()
            .iter()
            .map(GString::from)
            .collect()
    }

    /// Documents the dictionary [signal tree_changed] sends.
    #[func]
    fn get_snapshot_format() -> GString {
        "{server_name, own_client_id, channels: [{id, parent, depth, name, has_password, \
         needed_talk_power}], clients: [{id, uid, name, channel, input_muted, output_muted, \
         input_hardware_enabled, output_hardware_enabled, away, away_message, talk_power}]}"
            .into()
    }
}

impl TeamSpeakClient {
    fn send(&mut self, command: Command) {
        if self.session.is_none() {
            match SessionHandle::spawn(self.settings.clone(), AudioMode::Devices) {
                Ok(session) => self.session = Some(session),
                Err(e) => {
                    godot_error!("TeamSpeak: Failed to start the session: {e:#}");
                    return;
                }
            }
        }
        if let Some(session) = &self.session {
            session.send(command);
        }
    }

    fn emit_event(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Status { state, message } => {
                self.signals()
                    .status_changed()
                    .emit(state as i64, &GString::from(&message));
            }
            SessionEvent::Tree(snapshot) => {
                self.signals()
                    .tree_changed()
                    .emit(&snapshot_to_dict(&snapshot));
            }
            SessionEvent::Talking { client, talking } => {
                self.signals()
                    .talking_changed()
                    .emit(client as i64, talking);
            }
            SessionEvent::Text { target, from, text } => {
                let target_id = match target {
                    TextTarget::Client(id) => id as i64,
                    _ => 0,
                };
                self.signals().text_message_received().emit(
                    target.mode(),
                    target_id,
                    from.id as i64,
                    &GString::from(&from.name),
                    &GString::from(&from.uid),
                    &GString::from(&text),
                );
            }
            SessionEvent::Poke { from, text } => {
                self.signals().poked().emit(
                    from.id as i64,
                    &GString::from(&from.name),
                    &GString::from(&from.uid),
                    &GString::from(&text),
                );
            }
            SessionEvent::Identity(identity) => {
                self.signals()
                    .identity_changed()
                    .emit(&GString::from(&identity));
            }
            SessionEvent::Error(message) => {
                self.signals()
                    .error_occurred()
                    .emit(&GString::from(&message));
            }
            SessionEvent::QueryTree(snapshot) => {
                let dict = snapshot.as_ref().map(snapshot_to_dict).unwrap_or_default();
                self.signals().online_list_changed().emit(&dict);
            }
            SessionEvent::ClientNotice(text) => {
                self.signals().client_notice().emit(&GString::from(&text));
            }
            SessionEvent::QueryError(message) => {
                self.signals()
                    .query_error_changed()
                    .emit(&GString::from(&message));
            }
        }
    }
}

fn snapshot_to_dict(snapshot: &Snapshot) -> VarDictionary {
    let channels: VarArray = snapshot
        .channels
        .iter()
        .map(|c| {
            vdict! {
                "id" => c.id as i64,
                "parent" => c.parent as i64,
                "depth" => c.depth as i64,
                "name" => c.name.as_str(),
                "has_password" => c.has_password,
                "needed_talk_power" => c.needed_talk_power as i64,
            }
            .to_variant()
        })
        .collect();
    let clients: VarArray = snapshot
        .clients
        .iter()
        .map(|c| {
            vdict! {
                "id" => c.id as i64,
                "uid" => c.uid.as_str(),
                "name" => c.name.as_str(),
                "channel" => c.channel as i64,
                "input_muted" => c.input_muted,
                "output_muted" => c.output_muted,
                "input_hardware_enabled" => c.input_hardware_enabled,
                "output_hardware_enabled" => c.output_hardware_enabled,
                "away" => c.away,
                "away_message" => c.away_message.as_str(),
                "talk_power" => c.talk_power as i64,
            }
            .to_variant()
        })
        .collect();
    vdict! {
        "server_name" => snapshot.server_name.as_str(),
        "own_client_id" => snapshot.own_client as i64,
        "channels" => &channels.to_variant(),
        "clients" => &clients.to_variant(),
    }
}
