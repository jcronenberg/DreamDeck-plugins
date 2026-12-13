//! ServerQuery: shows who's online without joining the server as a visible client. One
//! connection stays open and the server pushes joins, leaves and moves to it.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::time::{self, timeout, Instant};

use crate::notice;
use crate::session::{order_channels, sort_clients, ChannelInfo, ClientInfo, RawChannel, Snapshot};

const TIMEOUT: Duration = Duration::from_secs(5);
/// The server doesn't push mute, away or nickname changes to query clients, so the client list is
/// read again regularly (`QueryConfig::refresh`). Even every second is far below the flood limit.
pub const DEFAULT_REFRESH: Duration = Duration::from_secs(30);
/// Servers drop query connections after 5 idle minutes, the refresh keeps them alive.
const MAX_REFRESH: Duration = Duration::from_secs(240);
/// An empty server needs no fast refresh, nothing there can change.
const EMPTY_REFRESH: Duration = Duration::from_secs(30);
/// Channel changes come in bursts (e.g. deleting a tree), so the list is read once after them.
const CHANNEL_REFRESH_DELAY: Duration = Duration::from_millis(500);
const DEFAULT_VOICE_PORT: u16 = 9987;
/// "invalid loginname or password"
pub const ERROR_INVALID_LOGIN: u32 = 520;
const CHANNEL_LIST: &str = "channellist -flags -voice";
const CLIENT_LIST: &str = "clientlist -uid -away -voice";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryConfig {
    pub host: String,
    pub query_port: u16,
    /// Selects the virtual server, the same port the voice connection uses.
    pub voice_port: u16,
    /// Empty for anonymous access.
    pub login: String,
    pub password: String,
    /// How often the client list is read again while anyone is online.
    pub refresh: Duration,
}

impl QueryConfig {
    /// `address` is the voice server address, `host`, `host:port` or `[ipv6]:port`.
    pub fn new(address: &str, query_port: u16, login: &str, password: &str) -> Option<Self> {
        let (host, voice_port) = split_address(address.trim())?;
        Some(Self {
            host,
            query_port,
            voice_port,
            login: login.to_string(),
            password: password.to_string(),
            refresh: DEFAULT_REFRESH,
        })
    }

    pub fn with_refresh(mut self, refresh: Duration) -> Self {
        self.refresh = refresh.clamp(Duration::from_secs(1), MAX_REFRESH);
        self
    }
}

fn refresh_interval(refresh: Duration, anyone_online: bool) -> Duration {
    if anyone_online {
        refresh
    } else {
        refresh.max(EMPTY_REFRESH)
    }
}

fn split_address(address: &str) -> Option<(String, u16)> {
    if address.is_empty() {
        return None;
    }
    if let Some(rest) = address.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after
            .strip_prefix(':')
            .and_then(|p| p.parse().ok())
            .unwrap_or(DEFAULT_VOICE_PORT);
        return Some((host.to_string(), port));
    }
    match address.split_once(':') {
        // More than one colon is a bare IPv6 address.
        Some((host, port)) if !port.contains(':') => Some((host.to_string(), port.parse().ok()?)),
        _ => Some((address.to_string(), DEFAULT_VOICE_PORT)),
    }
}

/// An error the server answered with.
#[derive(Debug)]
pub struct QueryError {
    pub id: u32,
    pub message: String,
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} (error {})", self.message, self.id)
    }
}

impl std::error::Error for QueryError {}

/// Why [QueryConnection::wait] returned, to be passed on to [QueryConnection::handle].
pub enum QueryWake {
    Line(String),
    Refresh,
    RefreshChannels,
}

/// A change to who's online.
pub struct QueryUpdate {
    pub snapshot: Snapshot,
    /// Lines for the server chat.
    pub notices: Vec<String>,
}

pub struct QueryConnection {
    lines: Lines<BufReader<OwnedReadHalf>>,
    write: OwnedWriteHalf,
    /// Notifications that arrived while waiting for a command's answer.
    pending: VecDeque<String>,
    state: OnlineState,
    refresh: Duration,
    next_refresh: Instant,
    /// When to read the channel list again after channel changes.
    channels_refresh: Option<Instant>,
}

impl QueryConnection {
    /// Logs in, subscribes to client events and reads who's online.
    pub async fn open(config: &QueryConfig) -> Result<(Self, Snapshot)> {
        timeout(TIMEOUT, Self::open_inner(config))
            .await
            .map_err(|_| anyhow!("Server query timed out"))?
    }

    async fn open_inner(config: &QueryConfig) -> Result<(Self, Snapshot)> {
        let stream = TcpStream::connect((config.host.as_str(), config.query_port))
            .await
            .with_context(|| {
                format!("Can't reach the server query on port {}", config.query_port)
            })?;
        let (read, write) = stream.into_split();
        let mut con = Self {
            lines: BufReader::new(read).lines(),
            write,
            pending: VecDeque::new(),
            state: OnlineState::default(),
            refresh: config.refresh,
            next_refresh: Instant::now() + EMPTY_REFRESH,
            channels_refresh: None,
        };
        if con.next_line().await? != "TS3" {
            return Err(anyhow!("Not a TeamSpeak 3 server query"));
        }
        // The welcome text.
        con.next_line().await?;

        if !config.login.is_empty() {
            con.command(&format!(
                "login client_login_name={} client_login_password={}",
                escape(&config.login),
                escape(&config.password)
            ))
            .await?;
        }
        con.command(&format!("use port={}", config.voice_port))
            .await?;
        // Subscribe before reading the lists, so nothing happens unseen in between.
        con.command("servernotifyregister event=server").await?;
        con.command("servernotifyregister event=channel id=0")
            .await?;
        let server = con.command("serverinfo").await?;
        con.state.server_name = server
            .first()
            .and_then(|s| s.get("virtualserver_name").cloned())
            .unwrap_or_default();
        let channels = con.command(CHANNEL_LIST).await?;
        con.state.set_channels(&channels);
        let clients = con.command(CLIENT_LIST).await?;
        con.state.set_clients(&clients);
        con.next_refresh = Instant::now() + con.refresh_interval();
        let snapshot = con.state.snapshot();
        Ok((con, snapshot))
    }

    fn refresh_interval(&self) -> Duration {
        refresh_interval(self.refresh, !self.state.clients.is_empty())
    }

    /// Waits for a notification or the next refresh. Cancel safe, unlike [Self::handle].
    pub async fn wait(&mut self) -> Result<QueryWake> {
        if let Some(line) = self.pending.pop_front() {
            return Ok(QueryWake::Line(line));
        }
        tokio::select! {
            line = self.lines.next_line() => {
                let line = line?.ok_or_else(|| anyhow!("Server query closed the connection"))?;
                Ok(QueryWake::Line(line))
            }
            _ = time::sleep_until(self.next_refresh) => Ok(QueryWake::Refresh),
            _ = sleep_until(self.channels_refresh) => Ok(QueryWake::RefreshChannels),
        }
    }

    pub async fn handle(&mut self, wake: QueryWake) -> Result<Option<QueryUpdate>> {
        timeout(TIMEOUT, self.handle_inner(wake))
            .await
            .map_err(|_| anyhow!("Server query timed out"))?
    }

    async fn handle_inner(&mut self, wake: QueryWake) -> Result<Option<QueryUpdate>> {
        let notices = match wake {
            QueryWake::Refresh => {
                let clients = self.command(CLIENT_LIST).await?;
                let (changed, notices) = self.state.set_clients(&clients);
                self.next_refresh = Instant::now() + self.refresh_interval();
                if !changed {
                    return Ok(None);
                }
                notices
            }
            QueryWake::Line(line) => match self.state.apply(clean_line(&line)) {
                Applied::Ignored => return Ok(None),
                Applied::Changed(notices) => {
                    // Someone joining an empty server shouldn't wait for the idle refresh.
                    self.next_refresh = self
                        .next_refresh
                        .min(Instant::now() + self.refresh_interval());
                    notices
                }
                Applied::ChannelsChanged => {
                    self.channels_refresh
                        .get_or_insert(Instant::now() + CHANNEL_REFRESH_DELAY);
                    return Ok(None);
                }
            },
            QueryWake::RefreshChannels => {
                self.channels_refresh = None;
                let channels = self.command(CHANNEL_LIST).await?;
                self.state.set_channels(&channels);
                Vec::new()
            }
        };
        Ok(Some(QueryUpdate {
            snapshot: self.state.snapshot(),
            notices,
        }))
    }

    async fn next_line(&mut self) -> Result<String> {
        loop {
            let line = self
                .lines
                .next_line()
                .await?
                .ok_or_else(|| anyhow!("Server query closed the connection"))?;
            let line = clean_line(&line);
            if !line.is_empty() {
                return Ok(line.to_string());
            }
        }
    }

    async fn command(&mut self, command: &str) -> Result<Vec<Entry>> {
        self.write.write_all(command.as_bytes()).await?;
        self.write.write_all(b"\n").await?;
        let mut entries = Vec::new();
        loop {
            let line = self.next_line().await?;
            if line.starts_with("notify") {
                self.pending.push_back(line);
                continue;
            }
            if let Some(status) = line.strip_prefix("error ") {
                let status = parse_entry(status);
                let id = status
                    .get("id")
                    .and_then(|id| id.parse().ok())
                    .unwrap_or(u32::MAX);
                if id != 0 {
                    return Err(QueryError {
                        id,
                        message: status.get("msg").cloned().unwrap_or_default(),
                    }
                    .into());
                }
                return Ok(entries);
            }
            entries.extend(line.split('|').map(parse_entry));
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Lines end in "\n\r", so the '\r' shows up at the start of the next line.
fn clean_line(line: &str) -> &str {
    line.trim_matches(['\r', '\n'])
}

type Entry = HashMap<String, String>;

fn text(entry: &Entry, key: &str) -> String {
    entry.get(key).cloned().unwrap_or_default()
}

fn number(entry: &Entry, key: &str) -> Option<i64> {
    entry.get(key).and_then(|v| v.parse().ok())
}

fn flag(entry: &Entry, key: &str) -> bool {
    entry.get(key).is_some_and(|v| v == "1")
}

enum Applied {
    Ignored,
    Changed(Vec<String>),
    /// The channel list needs to be read again.
    ChannelsChanged,
}

#[derive(Default)]
struct OnlineState {
    server_name: String,
    channels: Vec<ChannelInfo>,
    clients: HashMap<u16, ClientInfo>,
}

impl OnlineState {
    fn set_channels(&mut self, entries: &[Entry]) {
        self.channels = order_channels(
            entries
                .iter()
                .map(|c| RawChannel {
                    id: number(c, "cid").unwrap_or(0) as u64,
                    parent: number(c, "pid").unwrap_or(0) as u64,
                    order: number(c, "channel_order").unwrap_or(0) as u64,
                    name: text(c, "channel_name"),
                    has_password: flag(c, "channel_flag_password"),
                    needed_talk_power: number(c, "channel_needed_talk_power").unwrap_or(0) as i32,
                })
                .collect(),
        );
    }

    /// Replaces the client list. Returns whether anything changed, and notices for nickname
    /// changes.
    fn set_clients(&mut self, entries: &[Entry]) -> (bool, Vec<String>) {
        let clients: HashMap<u16, ClientInfo> = entries
            .iter()
            .filter_map(|e| parse_client(e, "cid"))
            .map(|c| (c.id, c))
            .collect();
        let notices = clients
            .values()
            .filter_map(|new| {
                let old = self.clients.get(&new.id)?;
                (old.uid == new.uid && old.name != new.name)
                    .then(|| notice::renamed(&old.name, &new.name))
            })
            .collect();
        let changed = clients != self.clients;
        self.clients = clients;
        (changed, notices)
    }

    fn channel_name(&self, id: u64) -> &str {
        self.channels
            .iter()
            .find(|c| c.id == id)
            .map_or("unknown channel", |c| c.name.as_str())
    }

    fn apply(&mut self, line: &str) -> Applied {
        let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
        if name.starts_with("notifychannel") {
            return Applied::ChannelsChanged;
        }
        if !matches!(
            name,
            "notifycliententerview" | "notifyclientleftview" | "notifyclientmoved"
        ) {
            return Applied::Ignored;
        }
        // Entries after the first only repeat what differs, e.g. the next client id.
        let mut entries: Vec<Entry> = rest.split('|').map(parse_entry).collect();
        if let Some((first, others)) = entries.split_first_mut() {
            for entry in others {
                for (key, value) in first.iter() {
                    entry.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
        }

        let mut notices = Vec::new();
        for entry in &entries {
            let reason = number(entry, "reasonid").map(|r| r as u32);
            let invoker = entry.get("invokername").map(String::as_str);
            let message = text(entry, "reasonmsg");
            let Some(id) = number(entry, "clid").map(|id| id as u16) else {
                continue;
            };
            match name {
                "notifycliententerview" => {
                    let Some(client) = parse_client(entry, "ctid") else {
                        continue;
                    };
                    if reason.unwrap_or(0) == 0 {
                        notices.push(notice::connected(
                            &client.name,
                            self.channel_name(client.channel),
                        ));
                    }
                    self.clients.insert(id, client);
                }
                "notifyclientleftview" => {
                    let Some(client) = self.clients.remove(&id) else {
                        continue;
                    };
                    notices.extend(notice::left(&client.name, reason, invoker, &message));
                }
                "notifyclientmoved" => {
                    let to = number(entry, "ctid").unwrap_or(0) as u64;
                    let Some(client) = self.clients.get_mut(&id) else {
                        continue;
                    };
                    let from = std::mem::replace(&mut client.channel, to);
                    let name = client.name.clone();
                    notices.push(notice::moved(
                        Some(&name),
                        self.channel_name(from),
                        self.channel_name(to),
                        reason,
                        invoker,
                        &message,
                    ));
                }
                _ => {}
            }
        }
        Applied::Changed(notices)
    }

    fn snapshot(&self) -> Snapshot {
        let mut clients: Vec<ClientInfo> = self.clients.values().cloned().collect();
        sort_clients(&mut clients);
        Snapshot {
            server_name: self.server_name.clone(),
            own_client: 0,
            channels: self.channels.clone(),
            clients,
        }
    }
}

/// None for query clients. `channel_key` differs between client lists and notifications.
fn parse_client(entry: &Entry, channel_key: &str) -> Option<ClientInfo> {
    // Type 1 is query clients.
    if number(entry, "client_type") != Some(0) {
        return None;
    }
    Some(ClientInfo {
        id: number(entry, "clid")? as u16,
        uid: text(entry, "client_unique_identifier"),
        name: text(entry, "client_nickname"),
        channel: number(entry, channel_key).unwrap_or(0) as u64,
        input_muted: flag(entry, "client_input_muted"),
        output_muted: flag(entry, "client_output_muted"),
        input_hardware_enabled: flag(entry, "client_input_hardware"),
        output_hardware_enabled: flag(entry, "client_output_hardware"),
        away: flag(entry, "client_away"),
        away_message: text(entry, "client_away_message"),
        talk_power: number(entry, "client_talk_power").unwrap_or(0) as i32,
    })
}

fn parse_entry(text: &str) -> Entry {
    text.split(' ')
        .filter(|pair| !pair.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => (key.to_string(), unescape(value)),
            None => (pair.to_string(), String::new()),
        })
        .collect()
}

const ESCAPES: [(char, &str); 11] = [
    ('\\', "\\\\"),
    ('/', "\\/"),
    (' ', "\\s"),
    ('|', "\\p"),
    ('\x07', "\\a"),
    ('\x08', "\\b"),
    ('\x0c', "\\f"),
    ('\n', "\\n"),
    ('\r', "\\r"),
    ('\t', "\\t"),
    ('\x0b', "\\v"),
];

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match ESCAPES.iter().find(|(raw, _)| *raw == c) {
            Some((_, escaped)) => out.push_str(escaped),
            None => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(next) = chars.next() else {
            break;
        };
        match ESCAPES.iter().find(|(_, escaped)| escaped.ends_with(next)) {
            Some((raw, _)) => out.push(*raw),
            None => out.push(next),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_round_trips() {
        let text = "a b|c/d\\e\tf";
        assert_eq!(escape(text), "a\\sb\\pc\\/d\\\\e\\tf");
        assert_eq!(unescape(&escape(text)), text);
    }

    #[test]
    fn splits_addresses() {
        assert_eq!(split_address("host"), Some(("host".into(), 9987)));
        assert_eq!(split_address("host:1234"), Some(("host".into(), 1234)));
        assert_eq!(split_address("[::1]:1234"), Some(("::1".into(), 1234)));
        assert_eq!(split_address("::1"), Some(("::1".into(), 9987)));
        assert_eq!(split_address(""), None);
    }

    fn entries(text: &str) -> Vec<Entry> {
        text.split('|').map(parse_entry).collect()
    }

    fn state() -> OnlineState {
        let mut state = OnlineState::default();
        state.set_channels(&entries(
            "cid=1 pid=0 channel_order=0 channel_name=Lobby channel_flag_password=0 \
             channel_needed_talk_power=0|cid=2 pid=0 channel_order=1 channel_name=Games \
             channel_flag_password=1 channel_needed_talk_power=0|cid=3 pid=2 channel_order=0 \
             channel_name=Sub\\sChannel channel_flag_password=0 channel_needed_talk_power=5",
        ));
        state.set_clients(&entries(
            "clid=5 cid=3 client_nickname=Alice client_type=0 client_away=1 \
             client_away_message=brb client_input_muted=1 client_output_muted=0 \
             client_input_hardware=1 client_output_hardware=1 client_talk_power=0 \
             client_unique_identifier=abc=|clid=6 cid=1 client_nickname=serveradmin client_type=1",
        ));
        state
    }

    fn notices(applied: Applied) -> Vec<String> {
        match applied {
            Applied::Changed(notices) => notices,
            _ => panic!("expected a change"),
        }
    }

    #[test]
    fn reads_lists() {
        let snapshot = state().snapshot();
        let names: Vec<(&str, u32)> = snapshot
            .channels
            .iter()
            .map(|c| (c.name.as_str(), c.depth))
            .collect();
        assert_eq!(names, [("Lobby", 0), ("Games", 0), ("Sub Channel", 1)]);
        assert!(snapshot.channels[1].has_password);
        assert_eq!(snapshot.channels[2].needed_talk_power, 5);
        assert_eq!(snapshot.clients.len(), 1, "query clients are left out");
        let alice = &snapshot.clients[0];
        assert_eq!((alice.name.as_str(), alice.channel), ("Alice", 3));
        assert!(alice.input_muted && alice.away);
        assert_eq!(alice.away_message, "brb");
        assert_eq!(alice.uid, "abc=");
    }

    #[test]
    fn follows_client_events() {
        let mut state = state();
        let joined = state.apply(
            "notifycliententerview cfid=0 ctid=1 reasonid=0 clid=7 client_unique_identifier=xyz= \
             client_nickname=Bob client_input_muted=0 client_output_muted=0 client_input_hardware=1 \
             client_output_hardware=1 client_talk_power=75 client_away=0 client_type=0",
        );
        assert_eq!(notices(joined), ["\"Bob\" connected to channel \"Lobby\""]);
        assert_eq!(state.clients[&7].talk_power, 75);

        let moved = state.apply("notifyclientmoved ctid=2 reasonid=0 clid=7");
        assert_eq!(
            notices(moved),
            ["\"Bob\" switched from channel \"Lobby\" to \"Games\""]
        );
        let dragged = state.apply(
            "notifyclientmoved ctid=1 reasonid=1 invokerid=5 invokername=Alice \
             invokeruid=abc= clid=7|clid=5",
        );
        assert_eq!(
            notices(dragged),
            [
                "\"Bob\" was moved from channel \"Games\" to \"Lobby\" by \"Alice\"",
                "\"Alice\" was moved from channel \"Sub Channel\" to \"Lobby\" by \"Alice\""
            ]
        );
        assert_eq!(state.clients[&5].channel, 1);

        let left = state
            .apply("notifyclientleftview cfid=1 ctid=0 reasonid=8 reasonmsg=Good\\snight clid=7");
        assert_eq!(notices(left), ["\"Bob\" disconnected (Good night)"]);
        assert!(!state.clients.contains_key(&7));
        // Query clients aren't tracked, so they don't get a line.
        assert!(
            notices(state.apply("notifyclientleftview cfid=1 ctid=0 reasonid=8 clid=6")).is_empty()
        );

        assert!(matches!(
            state.apply("notifychanneledited cid=1 reasonid=10"),
            Applied::ChannelsChanged
        ));
        assert!(matches!(
            state.apply("notifytextmessage targetmode=3 msg=hi"),
            Applied::Ignored
        ));
    }

    #[test]
    fn refresh_spots_nickname_changes() {
        let mut state = state();
        let renamed =
            "clid=5 cid=3 client_nickname=Alicia client_type=0 client_unique_identifier=abc=";
        let (changed, renames) = state.set_clients(&entries(renamed));
        assert!(changed);
        assert_eq!(renames, ["\"Alice\" is now known as \"Alicia\""]);
        // An unchanged list sends no update.
        assert_eq!(state.set_clients(&entries(renamed)), (false, Vec::new()));
        assert_eq!(state.set_clients(&[]), (true, Vec::new()));
    }

    #[test]
    fn refresh_intervals() {
        let config = |seconds| {
            QueryConfig::new("host", 10011, "", "")
                .unwrap()
                .with_refresh(Duration::from_secs(seconds))
                .refresh
                .as_secs()
        };
        assert_eq!((config(0), config(1), config(1000)), (1, 1, 240));
        let interval =
            |seconds, online| refresh_interval(Duration::from_secs(seconds), online).as_secs();
        assert_eq!((interval(1, true), interval(1, false)), (1, 30));
        assert_eq!((interval(60, true), interval(60, false)), (60, 60));
    }
}
