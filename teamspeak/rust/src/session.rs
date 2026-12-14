//! The connection and audio, running on their own thread so Godot's main thread never blocks.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::{mpsc as std_mpsc, Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{anyhow, Result};
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio::time::{self, Instant};
use tsclientlib::events::{Event, PropertyId, PropertyValue};
use tsclientlib::prelude::*;
use tsclientlib::{
    ChannelId, ClientId, ClientType, Connection, DisconnectOptions, Identity, MessageTarget,
    Reason, StreamItem, TemporaryDisconnectReason, TsError,
};
use tsproto_packets::packets::{AudioData, OutPacket};

use crate::audio::{
    self, lock, AudioSettings, AudioStreams, CapturePipeline, LoopbackBuffer, Playback,
    StreamFailed, SAMPLE_RATE,
};
use crate::notice;
use crate::query::{self, QueryConfig, QueryConnection, QueryError};
use crate::sounds::Sound;

/// Delays between reconnect attempts after a connection failed; the last one repeats.
const RECONNECT_DELAYS: [u64; 4] = [2, 5, 10, 30];
const TICK: Duration = Duration::from_millis(50);
/// How often broken audio streams are reopened.
const AUDIO_RETRY: Duration = Duration::from_secs(3);
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a sound's own output stream stays open after the sound, for the device's buffer.
const SOUND_STREAM_MARGIN: Duration = Duration::from_millis(300);
/// Wait before opening the server query again after it failed.
const QUERY_RETRY: Duration = Duration::from_secs(20);
/// Shortest gap between opening the server query, against its flood limits.
const QUERY_MIN_GAP: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    Disconnected = 0,
    Connecting = 1,
    Connected = 2,
    Reconnecting = 3,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConnectConfig {
    pub address: String,
    pub nickname: String,
    pub identity: String,
    pub channel: String,
    pub password: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTarget {
    Server,
    Channel,
    Client(u16),
}

impl TextTarget {
    /// The mode number used on the Godot side.
    pub fn mode(self) -> i64 {
        match self {
            TextTarget::Server => 0,
            TextTarget::Channel => 1,
            TextTarget::Client(_) => 2,
        }
    }
}

#[derive(Debug)]
pub enum Command {
    Connect(ConnectConfig),
    Disconnect,
    SetDevices {
        input: String,
        output: String,
    },
    SetInputMuted(bool),
    SetOutputMuted(bool),
    /// Plays our own processed voice locally instead of sending it, also while disconnected.
    SetLoopback(bool),
    JoinChannel(u64),
    SendText {
        target: TextTarget,
        text: String,
    },
    Poke {
        client: u16,
        text: String,
    },
    SetClientVolume {
        uid: String,
        volume: f32,
    },
    /// Lists who's online through the server query while not connected; None turns it off.
    SetQuery(Option<QueryConfig>),
    /// Plays on the output device, also while deafened or disconnected.
    PlaySound(Sound),
    Shutdown,
}

#[derive(Clone, Debug)]
pub struct ChannelInfo {
    pub id: u64,
    pub parent: u64,
    pub depth: u32,
    pub name: String,
    pub has_password: bool,
    pub needed_talk_power: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientInfo {
    pub id: u16,
    pub uid: String,
    pub name: String,
    pub channel: u64,
    pub input_muted: bool,
    pub output_muted: bool,
    pub input_hardware_enabled: bool,
    pub output_hardware_enabled: bool,
    pub away: bool,
    pub away_message: String,
    /// Talk power, or granted talk power counted as unlimited.
    pub talk_power: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub server_name: String,
    pub own_client: u16,
    /// In tree order, parents before their children.
    pub channels: Vec<ChannelInfo>,
    /// Sorted for display within each channel.
    pub clients: Vec<ClientInfo>,
}

#[derive(Clone, Debug)]
pub struct Sender {
    pub id: u16,
    pub name: String,
    pub uid: String,
}

#[derive(Clone, Debug)]
pub enum SessionEvent {
    Status {
        state: ConnState,
        message: String,
    },
    Tree(Snapshot),
    Talking {
        client: u16,
        talking: bool,
    },
    Text {
        target: TextTarget,
        from: Sender,
        text: String,
    },
    Poke {
        from: Sender,
        text: String,
    },
    /// The identity changed (its security level was raised) and should be saved.
    Identity(String),
    Error(String),
    /// Who's online according to the server query, None when unavailable.
    QueryTree(Option<Snapshot>),
    /// Why the server query fails, empty once it works again.
    QueryError(String),
    /// Someone connected, left or switched channels.
    ClientNotice(String),
}

/// Whether the session opens sound devices itself or the caller feeds and drains audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioMode {
    Devices,
    External,
}

/// Owns the session thread. Dropping it disconnects and joins the thread.
pub struct SessionHandle {
    commands: mpsc::UnboundedSender<Command>,
    pub events: std_mpsc::Receiver<SessionEvent>,
    pub capture: Arc<Mutex<CapturePipeline>>,
    pub playback: Arc<Mutex<Playback>>,
    thread: Option<JoinHandle<()>>,
}

impl SessionHandle {
    pub fn spawn(settings: Arc<AudioSettings>, mode: AudioMode) -> Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = std_mpsc::channel();
        let (audio_tx, audio_rx) = mpsc::channel(16);
        let loopback = LoopbackBuffer::default();
        let capture = Arc::new(Mutex::new(CapturePipeline::new(
            settings.clone(),
            audio_tx,
            loopback.clone(),
        )?));
        let playback = Arc::new(Mutex::new(Playback::new(loopback.clone())));

        let session = Session {
            settings,
            mode,
            events: event_tx,
            commands: cmd_rx,
            audio: audio_rx,
            capture: capture.clone(),
            playback: playback.clone(),
            loopback,
            config: None,
            input_device: String::new(),
            output_device: String::new(),
            streams: None,
            sound_stream: None,
            sound_stream_end: None,
            stream_failed: StreamFailed::default(),
            last_audio_errors: Vec::new(),
            volumes: HashMap::new(),
            talkers: HashSet::new(),
            own_client: 0,
            pending_results: HashMap::new(),
            query: None,
            query_task: None,
            query_state: Arc::default(),
        };
        let thread = std::thread::Builder::new()
            .name("teamspeak-session".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("Failed to create tokio runtime");
                runtime.block_on(session.run());
            })?;

        Ok(Self {
            commands: cmd_tx,
            events: event_rx,
            capture,
            playback,
            thread: Some(thread),
        })
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn shutdown(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Serializes an identity in the TeamSpeak 3 export format.
pub fn identity_to_string(identity: &Identity) -> String {
    format!(
        "{}V{}",
        identity.counter(),
        identity.key().to_ts_obfuscated()
    )
}

pub fn create_identity() -> String {
    identity_to_string(&Identity::create())
}

enum Outcome {
    Shutdown,
    /// Stop without reconnecting: the user disconnected, or we were kicked or banned.
    Stopped(String),
    /// A new config arrived, connect again right away.
    Reconfigured,
    Failed(String),
}

enum Action {
    Event(Option<Result<StreamItem, tsclientlib::Error>>),
    Command(Option<Command>),
    Audio(Option<OutPacket>),
    Tick,
}

struct Session {
    settings: Arc<AudioSettings>,
    mode: AudioMode,
    events: std_mpsc::Sender<SessionEvent>,
    commands: mpsc::UnboundedReceiver<Command>,
    audio: mpsc::Receiver<OutPacket>,
    capture: Arc<Mutex<CapturePipeline>>,
    playback: Arc<Mutex<Playback>>,
    loopback: LoopbackBuffer,
    config: Option<ConnectConfig>,
    input_device: String,
    output_device: String,
    streams: Option<AudioStreams>,
    /// Output for sounds while `streams` is closed, open until `sound_stream_end`.
    sound_stream: Option<cpal::Stream>,
    sound_stream_end: Option<Instant>,
    stream_failed: StreamFailed,
    last_audio_errors: Vec<String>,
    /// Per-user volume by unique id, so it survives reconnects and client id changes.
    volumes: HashMap<String, f32>,
    talkers: HashSet<u16>,
    own_client: u16,
    /// What a command sent with a result was, to explain errors the server returns.
    pending_results: HashMap<u16, &'static str>,
    query: Option<QueryConfig>,
    /// Runs while the voice connection isn't connected. Its own task, so a slow query server
    /// never holds up commands.
    query_task: Option<QueryTask>,
    query_state: Arc<QueryState>,
}

#[derive(Default)]
struct QueryState {
    /// Set after a rejected login, so a wrong password isn't retried until the settings change.
    paused: AtomicBool,
    /// Logins are spaced out against the query's flood limits, also across restarts.
    last_open: Mutex<Option<Instant>>,
}

/// Aborts the query task when dropped.
struct QueryTask(tokio::task::JoinHandle<()>);

impl Drop for QueryTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Session {
    async fn run(mut self) {
        let mut attempt = 0;
        loop {
            let Some(config) = self.config.clone() else {
                if self.idle(None).await {
                    return;
                }
                continue;
            };

            let outcome = self.run_connection(config.clone(), &mut attempt).await;
            self.start_query();
            self.close_audio();
            self.reset_talkers();
            if self.settings.loopback() {
                self.open_audio();
            }
            match outcome {
                Outcome::Shutdown => return,
                Outcome::Reconfigured => attempt = 0,
                Outcome::Stopped(message) => {
                    attempt = 0;
                    self.config = None;
                    self.status(ConnState::Disconnected, message);
                }
                Outcome::Failed(message) => {
                    let delay = RECONNECT_DELAYS[attempt.min(RECONNECT_DELAYS.len() - 1)];
                    attempt += 1;
                    self.status(
                        ConnState::Reconnecting,
                        format!("{message}, retrying in {delay} s"),
                    );
                    if self
                        .idle(Some(Instant::now() + Duration::from_secs(delay)))
                        .await
                    {
                        return;
                    }
                    // Another server shouldn't inherit this one's backoff.
                    if self.config.as_ref() != Some(&config) {
                        attempt = 0;
                    }
                }
            }
        }
    }

    /// Takes commands while not connected. With a `deadline` (waiting to reconnect) it also
    /// returns once that passes. Returns true on shutdown.
    async fn idle(&mut self, deadline: Option<Instant>) -> bool {
        loop {
            let sound_end = self.sound_stream_end;
            tokio::select! {
                command = self.commands.recv() => match command {
                    None | Some(Command::Shutdown) => return true,
                    Some(Command::Connect(config)) => {
                        self.config = Some(config);
                        return false;
                    }
                    Some(Command::Disconnect) => {
                        if self.config.take().is_some() {
                            self.status(ConnState::Disconnected, String::new());
                            return false;
                        }
                    }
                    Some(command) => self.handle_offline_command(command),
                },
                _ = sleep_until(deadline) => return false,
                _ = sleep_until(sound_end) => self.close_sound_stream(),
            }
        }
    }

    /// `start`: whether the voice connection leaves room for the query right now.
    fn set_query(&mut self, config: Option<QueryConfig>, start: bool) {
        if config == self.query {
            return;
        }
        self.query_task = None;
        self.query = config;
        self.query_state.paused.store(false, Ordering::Relaxed);
        if self.query.is_none() {
            self.emit(SessionEvent::QueryTree(None));
            self.emit(SessionEvent::QueryError(String::new()));
        } else if start {
            self.start_query();
        }
    }

    fn start_query(&mut self) {
        if self.query_task.is_some() || self.query_state.paused.load(Ordering::Relaxed) {
            return;
        }
        let Some(config) = self.query.clone() else {
            return;
        };
        let task = tokio::spawn(run_query(
            config,
            self.query_state.clone(),
            self.events.clone(),
        ));
        self.query_task = Some(QueryTask(task));
    }

    fn handle_offline_command(&mut self, command: Command) {
        match command {
            Command::Connect(config) => self.config = Some(config),
            Command::Disconnect => {}
            Command::SetDevices { input, output } => {
                self.input_device = input;
                self.output_device = output;
                if self.streams.is_some() {
                    self.open_audio();
                }
            }
            Command::SetLoopback(enabled) => {
                self.set_loopback(enabled);
                if enabled {
                    self.open_audio();
                } else {
                    self.close_audio();
                }
            }
            Command::SetInputMuted(muted) => self.settings.set_input_muted(muted),
            Command::SetOutputMuted(muted) => self.settings.set_output_muted(muted),
            Command::SetClientVolume { uid, volume } => {
                self.volumes.insert(uid, volume);
            }
            Command::SetQuery(config) => self.set_query(config, true),
            Command::PlaySound(sound) => self.play_sound(sound),
            Command::JoinChannel(_) | Command::SendText { .. } | Command::Poke { .. } => {
                self.error("Not connected".into())
            }
            Command::Shutdown => {}
        }
    }

    async fn run_connection(&mut self, config: ConnectConfig, attempt: &mut usize) -> Outcome {
        let identity = match Identity::new_from_str(&config.identity) {
            Ok(identity) => identity,
            Err(e) => return Outcome::Stopped(format!("Invalid identity: {e}")),
        };
        if config.address.trim().is_empty() {
            return Outcome::Stopped("No server address set".into());
        }

        let mut options = Connection::build(config.address.trim().to_string())
            .name(config.nickname.clone())
            .identity(identity)
            .input_muted(self.settings.input_muted())
            .output_muted(self.settings.output_muted());
        if !config.channel.is_empty() {
            options = options.channel(config.channel.clone());
        }
        if !config.password.is_empty() {
            options = options.password(config.password.clone());
        }

        self.status(ConnState::Connecting, String::new());
        let mut con = match options.connect() {
            Ok(con) => con,
            Err(e) => return failure(&e),
        };
        self.open_audio();

        let mut connected = false;
        let mut tick = time::interval(TICK);
        tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut last_audio_retry = Instant::now();

        loop {
            let action = {
                let mut events = con.events();
                tokio::select! {
                    event = events.next() => Action::Event(event),
                    command = self.commands.recv() => Action::Command(command),
                    packet = self.audio.recv() => Action::Audio(packet),
                    _ = tick.tick() => Action::Tick,
                }
            };

            match action {
                Action::Event(None) => return Outcome::Failed("Connection closed".into()),
                Action::Event(Some(Err(e))) => return failure(&e),
                Action::Event(Some(Ok(item))) => {
                    if let Some(outcome) = self.handle_item(&mut con, item, &mut connected) {
                        return outcome;
                    }
                    if connected {
                        *attempt = 0;
                    }
                }
                Action::Command(None) | Action::Command(Some(Command::Shutdown)) => {
                    disconnect(&mut con).await;
                    return Outcome::Shutdown;
                }
                Action::Command(Some(Command::Disconnect)) => {
                    disconnect(&mut con).await;
                    return Outcome::Stopped(String::new());
                }
                Action::Command(Some(Command::Connect(config))) => {
                    disconnect(&mut con).await;
                    self.config = Some(config);
                    return Outcome::Reconfigured;
                }
                Action::Command(Some(command)) => {
                    if let Err(e) = self.handle_command(&mut con, command, connected) {
                        self.error(e.to_string());
                    }
                }
                Action::Audio(Some(packet)) => {
                    if connected {
                        // A dropped voice packet isn't worth an error message.
                        let _ = con.send_audio(packet);
                    }
                }
                Action::Audio(None) => {}
                Action::Tick => {
                    self.update_talkers(connected);
                    if self.stream_failed.load(Ordering::Relaxed)
                        && last_audio_retry.elapsed() >= AUDIO_RETRY
                    {
                        last_audio_retry = Instant::now();
                        self.open_audio();
                    }
                }
            }
        }
    }

    fn handle_item(
        &mut self,
        con: &mut Connection,
        item: StreamItem,
        connected: &mut bool,
    ) -> Option<Outcome> {
        match item {
            StreamItem::BookEvents(events) => {
                if !*connected {
                    *connected = true;
                    // The voice connection shows the server now; stopped before the status, so
                    // no query list arrives after it.
                    self.query_task = None;
                    self.status(ConnState::Connected, String::new());
                    if let Ok(state) = con.get_state() {
                        // See clients in all channels, like the official client does by default.
                        if let Err(e) = state.server.set_subscribed(true).send(con) {
                            self.error(format!("Failed to subscribe to channels: {e}"));
                        }
                    }
                }
                let state = con.get_state().ok()?;
                let own_client = state.own_client;
                for event in events {
                    if let Some(notice) = client_notice(state, &event) {
                        self.emit(SessionEvent::ClientNotice(notice));
                    }
                    if let Some(outcome) = self.handle_book_event(own_client, event) {
                        return Some(outcome);
                    }
                }
                self.send_snapshot(con);
            }
            StreamItem::Audio(packet) => {
                if self.settings.output_muted() {
                    return None;
                }
                let from = match packet.data().data() {
                    AudioData::S2C { from, .. } | AudioData::S2CWhisper { from, .. } => {
                        ClientId(*from)
                    }
                    _ => return None,
                };
                if let Err(e) = lock(&self.playback).handle_packet(from, packet) {
                    eprintln!("TeamSpeak: Failed to play audio packet: {e}");
                }
            }
            StreamItem::IdentityLevelIncreased => {
                if let Some(identity) = con.get_options().get_identity() {
                    self.emit(SessionEvent::Identity(identity_to_string(identity)));
                }
            }
            StreamItem::IdentityLevelIncreasing(level) => {
                self.status(
                    ConnState::Connecting,
                    format!("Raising identity security level to {level}"),
                );
            }
            StreamItem::DisconnectedTemporarily(reason) => {
                *connected = false;
                self.start_query();
                self.reset_talkers();
                let message = match reason {
                    TemporaryDisconnectReason::Timeout(_) => "Connection timed out",
                    TemporaryDisconnectReason::Serverstop => "Server shut down",
                };
                self.status(ConnState::Reconnecting, message.into());
            }
            StreamItem::MessageResult(handle, Err(e)) => {
                let what = self.pending_results.remove(&handle.0).unwrap_or("Command");
                self.error(format!("{what} failed: {e}"));
            }
            StreamItem::MessageResult(handle, Ok(())) => {
                self.pending_results.remove(&handle.0);
            }
            _ => {}
        }
        None
    }

    fn handle_book_event(&mut self, own_client: ClientId, event: Event) -> Option<Outcome> {
        match event {
            Event::Message {
                target,
                invoker,
                message,
            } => {
                let from = Sender {
                    id: invoker.id.0,
                    name: invoker.name,
                    uid: invoker.uid.map(|uid| uid.to_string()).unwrap_or_default(),
                };
                let target = match target {
                    MessageTarget::Server => TextTarget::Server,
                    MessageTarget::Channel => TextTarget::Channel,
                    MessageTarget::Client(id) => TextTarget::Client(id.0),
                    MessageTarget::Poke(_) => {
                        self.emit(SessionEvent::Poke {
                            from,
                            text: message,
                        });
                        return None;
                    }
                };
                self.emit(SessionEvent::Text {
                    target,
                    from,
                    text: message,
                });
            }
            Event::PropertyRemoved {
                id: PropertyId::Client(id),
                invoker,
                extra,
                ..
            } if id == own_client => {
                let by = invoker
                    .map(|i| format!(" by {}", i.name))
                    .unwrap_or_default();
                match extra.reason {
                    Some(Reason::KickServer) => {
                        return Some(Outcome::Stopped(format!("Kicked from the server{by}")))
                    }
                    Some(Reason::KickServerBan) => {
                        return Some(Outcome::Stopped(format!("Banned from the server{by}")))
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }

    fn handle_command(
        &mut self,
        con: &mut Connection,
        command: Command,
        connected: bool,
    ) -> Result<()> {
        match command {
            Command::SetDevices { input, output } => {
                self.input_device = input;
                self.output_device = output;
                self.open_audio();
            }
            Command::SetInputMuted(muted) => {
                self.settings.set_input_muted(muted);
                if connected {
                    con.get_state()?
                        .client_update()
                        .set_input_muted(muted)
                        .send(con)?;
                }
            }
            Command::SetOutputMuted(muted) => {
                self.settings.set_output_muted(muted);
                if muted {
                    lock(&self.playback).reset();
                }
                if connected {
                    con.get_state()?
                        .client_update()
                        .set_output_muted(muted)
                        .send(con)?;
                }
            }
            Command::SetLoopback(enabled) => self.set_loopback(enabled),
            Command::SetClientVolume { uid, volume } => {
                self.volumes.insert(uid, volume);
                if connected {
                    self.apply_volumes(con);
                }
            }
            Command::JoinChannel(_) | Command::SendText { .. } | Command::Poke { .. }
                if !connected =>
            {
                return Err(anyhow!("Not connected"));
            }
            Command::JoinChannel(channel) => {
                let state = con.get_state()?;
                let own = state
                    .clients
                    .get(&state.own_client)
                    .ok_or_else(|| anyhow!("Own client not found"))?;
                let handle = own.client_move(ChannelId(channel)).send_with_result(con)?;
                self.pending_results.insert(handle.0, "Joining the channel");
            }
            Command::SendText { target, text } => {
                let target = match target {
                    TextTarget::Server => MessageTarget::Server,
                    TextTarget::Channel => MessageTarget::Channel,
                    TextTarget::Client(id) => MessageTarget::Client(ClientId(id)),
                };
                let handle = con
                    .get_state()?
                    .send_message(target, &text)
                    .send_with_result(con)?;
                self.pending_results.insert(handle.0, "Sending the message");
            }
            Command::Poke { client, text } => {
                let handle = con
                    .get_state()?
                    .send_message(MessageTarget::Poke(ClientId(client)), &text)
                    .send_with_result(con)?;
                self.pending_results.insert(handle.0, "Poking");
            }
            Command::SetQuery(config) => self.set_query(config, !connected),
            Command::PlaySound(sound) => self.play_sound(sound),
            Command::Connect(_) | Command::Disconnect | Command::Shutdown => {}
        }
        Ok(())
    }

    fn send_snapshot(&mut self, con: &Connection) {
        let Ok(state) = con.get_state() else {
            return;
        };
        self.own_client = state.own_client.0;
        self.apply_volumes(con);

        let channels = order_channels(
            state
                .channels
                .values()
                .map(|c| RawChannel {
                    id: c.id.0,
                    parent: c.parent.0,
                    order: c.order.0,
                    name: c.name.clone(),
                    has_password: c.has_password.unwrap_or(false),
                    needed_talk_power: c.needed_talk_power.unwrap_or(0),
                })
                .collect(),
        );

        let mut clients: Vec<ClientInfo> = state
            .clients
            .values()
            .filter(|c| !matches!(c.client_type, ClientType::Query { .. }))
            .map(|c| ClientInfo {
                id: c.id.0,
                uid: c.uid.as_ref().map(|u| u.to_string()).unwrap_or_default(),
                name: c.name.clone(),
                channel: c.channel.0,
                input_muted: c.input_muted,
                output_muted: c.output_muted,
                input_hardware_enabled: c.input_hardware_enabled,
                output_hardware_enabled: c.output_hardware_enabled,
                away: c.away_message.is_some(),
                away_message: c.away_message.clone().unwrap_or_default(),
                talk_power: if c.talk_power_granted {
                    i32::MAX
                } else {
                    c.talk_power
                },
            })
            .collect();
        sort_clients(&mut clients);

        self.emit(SessionEvent::Tree(Snapshot {
            server_name: state.server.name.clone(),
            own_client: state.own_client.0,
            channels,
            clients,
        }));
    }

    fn apply_volumes(&mut self, con: &Connection) {
        let Ok(state) = con.get_state() else {
            return;
        };
        // Looked up before locking, since the audio callback waits on the lock.
        let volumes: Vec<(ClientId, f32)> = state
            .clients
            .values()
            .filter_map(|c| Some((c.id, *self.volumes.get(&c.uid.as_ref()?.to_string())?)))
            .collect();
        let mut playback = lock(&self.playback);
        playback.clear_volumes();
        for (id, volume) in volumes {
            playback.set_volume(id, volume);
        }
    }

    fn update_talkers(&mut self, connected: bool) {
        let mut now: HashSet<u16> = if connected {
            lock(&self.playback).talkers().map(|c| c.0).collect()
        } else {
            HashSet::new()
        };
        // Our own voice isn't echoed back, so it comes from voice activation.
        if connected && self.settings.talking() {
            now.insert(self.own_client);
        }
        for client in now.difference(&self.talkers) {
            let _ = self.events.send(SessionEvent::Talking {
                client: *client,
                talking: true,
            });
        }
        for client in self.talkers.difference(&now) {
            let _ = self.events.send(SessionEvent::Talking {
                client: *client,
                talking: false,
            });
        }
        self.talkers = now;
    }

    fn reset_talkers(&mut self) {
        lock(&self.playback).reset();
        self.update_talkers(false);
    }

    fn open_audio(&mut self) {
        if self.mode == AudioMode::External {
            return;
        }
        // Close the old streams first, some devices can only be opened once.
        self.close_audio();
        self.stream_failed.store(false, Ordering::Relaxed);
        let (streams, errors) = AudioStreams::open(
            &self.input_device,
            &self.output_device,
            self.capture.clone(),
            self.playback.clone(),
            self.settings.clone(),
            self.stream_failed.clone(),
        );
        self.streams = Some(streams);
        if !errors.is_empty() {
            // Retried on the tick; only report an error once until it changes.
            self.stream_failed.store(true, Ordering::Relaxed);
            if errors != self.last_audio_errors {
                self.error(errors.join("\n"));
            }
        }
        self.last_audio_errors = errors;
    }

    fn close_audio(&mut self) {
        self.streams = None;
        self.close_sound_stream();
        lock(&self.capture).reset();
        lock(&self.loopback).clear();
        lock(&self.playback).clear_sounds();
    }

    fn play_sound(&mut self, sound: Sound) {
        let remaining = {
            let mut playback = lock(&self.playback);
            playback.play_sound(sound.samples());
            playback.sound_remaining()
        };
        if self.streams.is_some() || self.mode == AudioMode::External {
            return;
        }
        if self.sound_stream.is_none() {
            let stream = audio::open_output(
                &self.output_device,
                self.playback.clone(),
                self.settings.clone(),
                StreamFailed::default(),
            );
            match stream {
                Ok(stream) => self.sound_stream = Some(stream),
                Err(e) => {
                    // Not shown in the chat, a broken device would repeat it on every sound.
                    eprintln!("TeamSpeak: Failed to play a sound: {e:#}");
                    lock(&self.playback).clear_sounds();
                    return;
                }
            }
        }
        let duration = Duration::from_secs_f32(remaining as f32 / SAMPLE_RATE as f32);
        self.sound_stream_end = Some(Instant::now() + duration + SOUND_STREAM_MARGIN);
    }

    fn close_sound_stream(&mut self) {
        self.sound_stream = None;
        self.sound_stream_end = None;
    }

    fn set_loopback(&mut self, enabled: bool) {
        self.settings.set_loopback(enabled);
        if !enabled {
            lock(&self.loopback).clear();
        }
    }

    fn status(&self, state: ConnState, message: String) {
        self.emit(SessionEvent::Status { state, message });
    }

    fn error(&self, message: String) {
        self.emit(SessionEvent::Error(message));
    }

    fn emit(&self, event: SessionEvent) {
        let _ = self.events.send(event);
    }
}

/// A channel as the server describes it, before it's put in tree order.
pub(crate) struct RawChannel {
    pub id: u64,
    pub parent: u64,
    /// The id of the channel sorted directly above within the parent, 0 for the first one.
    pub order: u64,
    pub name: String,
    pub has_password: bool,
    pub needed_talk_power: i32,
}

/// Puts channels in tree order, parents before their children.
pub(crate) fn order_channels(channels: Vec<RawChannel>) -> Vec<ChannelInfo> {
    let mut children: HashMap<u64, Vec<RawChannel>> = HashMap::new();
    for channel in channels {
        children.entry(channel.parent).or_default().push(channel);
    }
    let mut out = Vec::new();
    append_channels(&mut children, 0, 0, &mut out);
    out
}

fn append_channels(
    children: &mut HashMap<u64, Vec<RawChannel>>,
    parent: u64,
    depth: u32,
    out: &mut Vec<ChannelInfo>,
) {
    let Some(siblings) = children.remove(&parent) else {
        return;
    };
    let by_order: HashMap<u64, usize> = siblings
        .iter()
        .enumerate()
        .map(|(i, c)| (c.order, i))
        .collect();
    let mut sorted = Vec::with_capacity(siblings.len());
    let mut seen = HashSet::new();
    let mut previous = 0;
    while let Some(&index) = by_order.get(&previous) {
        if !seen.insert(index) {
            break;
        }
        sorted.push(index);
        previous = siblings[index].id;
    }
    // Broken order chains shouldn't hide channels.
    let mut rest: Vec<usize> = (0..siblings.len()).filter(|i| !seen.contains(i)).collect();
    rest.sort_by_key(|&i| siblings[i].id);
    sorted.extend(rest);

    let mut siblings: Vec<Option<RawChannel>> = siblings.into_iter().map(Some).collect();
    for index in sorted {
        let Some(channel) = siblings[index].take() else {
            continue;
        };
        let id = channel.id;
        out.push(ChannelInfo {
            id,
            parent,
            depth,
            name: channel.name,
            has_password: channel.has_password,
            needed_talk_power: channel.needed_talk_power,
        });
        append_channels(children, id, depth + 1, out);
    }
}

/// Same order as the official client: talk power first, then name.
pub(crate) fn sort_clients(clients: &mut [ClientInfo]) {
    clients.sort_by(|a, b| {
        b.talk_power
            .cmp(&a.talk_power)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// Join, leave and channel switch lines for the server chat.
fn client_notice(state: &tsclientlib::data::Connection, event: &Event) -> Option<String> {
    let channel = |id: &ChannelId| {
        state
            .channels
            .get(id)
            .map_or("unknown channel", |c| c.name.as_str())
    };
    let invoker = event.get_invoker().map(|i| i.name.as_str());
    let is_query =
        |c: &tsclientlib::data::Client| matches!(c.client_type, ClientType::Query { .. });
    let own = |id: &ClientId| *id == state.own_client;

    match event {
        Event::PropertyAdded {
            id: PropertyId::Client(id),
            extra,
            ..
        } => {
            // Clients that come into view through a channel subscription were online already.
            if !matches!(extra.reason, None | Some(Reason::None)) || own(id) {
                return None;
            }
            let client = state.clients.get(id).filter(|c| !is_query(c))?;
            Some(notice::connected(&client.name, channel(&client.channel)))
        }
        Event::PropertyRemoved {
            id: PropertyId::Client(id),
            old: PropertyValue::Client(client),
            extra,
            ..
        } => {
            if is_query(client) || own(id) {
                return None;
            }
            notice::left(&client.name, extra.reason.map(|r| r as u32), invoker, "")
        }
        Event::PropertyChanged {
            id: PropertyId::ClientChannel(id),
            old: PropertyValue::ChannelId(from),
            extra,
            ..
        } => {
            let client = state.clients.get(id).filter(|c| !is_query(c))?;
            let name = (!own(id)).then_some(client.name.as_str());
            Some(notice::moved(
                name,
                channel(from),
                channel(&client.channel),
                extra.reason.map(|r| r as u32),
                invoker,
                "",
            ))
        }
        Event::PropertyChanged {
            id: PropertyId::ClientName(id),
            old: PropertyValue::String(old),
            ..
        } => {
            let client = state.clients.get(id).filter(|c| !is_query(c))?;
            Some(notice::renamed(old, &client.name))
        }
        _ => None,
    }
}

/// Shows who's online through the server query until aborted, reopening it after errors.
async fn run_query(
    config: QueryConfig,
    state: Arc<QueryState>,
    events: std_mpsc::Sender<SessionEvent>,
) {
    let emit = |event: SessionEvent| {
        let _ = events.send(event);
    };
    let mut last_error = String::new();
    let mut set_error = |message: String| {
        if message != last_error {
            last_error = message.clone();
            let _ = events.send(SessionEvent::QueryError(message));
        }
    };
    loop {
        let last_open = *state
            .last_open
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(last_open) = last_open {
            time::sleep_until(last_open + QUERY_MIN_GAP).await;
        }
        *state
            .last_open
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());

        let error = match QueryConnection::open(&config).await {
            Ok((mut connection, snapshot)) => {
                emit(SessionEvent::QueryTree(Some(snapshot)));
                set_error(String::new());
                follow_query(&mut connection, &emit).await
            }
            Err(e) => e,
        };
        // A stale list would be misleading.
        emit(SessionEvent::QueryTree(None));
        set_error(format!("{error:#}"));
        if let Some(QueryError {
            id: query::ERROR_INVALID_LOGIN,
            ..
        }) = error.downcast_ref()
        {
            state.paused.store(true, Ordering::Relaxed);
            return;
        }
        time::sleep(QUERY_RETRY).await;
    }
}

/// Passes on updates until the connection fails.
async fn follow_query(
    connection: &mut QueryConnection,
    emit: &impl Fn(SessionEvent),
) -> anyhow::Error {
    loop {
        let update = match connection.wait().await {
            Ok(wake) => connection.handle(wake).await,
            Err(e) => Err(e),
        };
        match update {
            Ok(Some(update)) => {
                for notice in update.notices {
                    emit(SessionEvent::ClientNotice(notice));
                }
                emit(SessionEvent::QueryTree(Some(update.snapshot)));
            }
            Ok(None) => {}
            Err(e) => return e,
        }
    }
}

/// Retrying won't help after refusals like a wrong password or a ban, unlike a full server.
fn failure(error: &tsclientlib::Error) -> Outcome {
    fn permanent(error: &tsclientlib::Error) -> bool {
        match error {
            tsclientlib::Error::ConnectTs(code) => !matches!(
                code,
                TsError::ServerMaxclientsReached
                    | TsError::ServerIsShuttingDown
                    | TsError::ClientIsFlooding
            ),
            tsclientlib::Error::ConnectFailed { errors, .. } => {
                !errors.is_empty() && errors.iter().all(permanent)
            }
            _ => false,
        }
    }
    if permanent(error) {
        Outcome::Stopped(error.to_string())
    } else {
        Outcome::Failed(error.to_string())
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn disconnect(con: &mut Connection) {
    // Without a reason, official clients don't say why we left.
    let options = DisconnectOptions::new().reason(Reason::Clientdisconnect);
    if con.disconnect(options).is_err() {
        return;
    }
    let drain = con.events().for_each(|_| futures::future::ready(()));
    let _ = time::timeout(DISCONNECT_TIMEOUT, drain).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(error: tsclientlib::Error) -> bool {
        matches!(failure(&error), Outcome::Stopped(_))
    }

    #[test]
    fn permanent_refusals_stop_retrying() {
        assert!(stops(tsclientlib::Error::ConnectTs(
            TsError::ServerInvalidPassword
        )));
        assert!(!stops(tsclientlib::Error::ConnectTs(
            TsError::ServerMaxclientsReached
        )));
        assert!(!stops(tsclientlib::Error::ConnectionGone));
        let failed = |errors| tsclientlib::Error::ConnectFailed {
            address: "host".into(),
            errors,
        };
        assert!(stops(failed(vec![tsclientlib::Error::ConnectTs(
            TsError::ServerInvalidPassword
        )])));
        // One address timing out could still work next time.
        assert!(!stops(failed(vec![
            tsclientlib::Error::ConnectTs(TsError::ServerInvalidPassword),
            tsclientlib::Error::ConnectionGone,
        ])));
        assert!(!stops(failed(Vec::new())));
    }
}
