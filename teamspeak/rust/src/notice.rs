//! Server chat lines about clients connecting, leaving and moving, worded like the official client.

// Protocol reason ids, the same values as tsclientlib's `Reason`.
pub const REASON_MOVED: u32 = 1;
pub const REASON_LOST_CONNECTION: u32 = 3;
pub const REASON_KICK_CHANNEL: u32 = 4;
pub const REASON_KICK_SERVER: u32 = 5;
pub const REASON_KICK_SERVER_BAN: u32 = 6;
pub const REASON_DISCONNECT: u32 = 8;
pub const REASON_DISCONNECT_SERVER_SHUTDOWN: u32 = 11;

fn by(invoker: Option<&str>) -> String {
    invoker.map(|i| format!(" by \"{i}\"")).unwrap_or_default()
}

fn with_message(text: String, message: &str) -> String {
    if message.is_empty() {
        text
    } else {
        format!("{text} ({message})")
    }
}

pub fn connected(name: &str, channel: &str) -> String {
    format!("\"{name}\" connected to channel \"{channel}\"")
}

/// None for reasons that aren't news, like a client going out of view.
pub fn left(
    name: &str,
    reason: Option<u32>,
    invoker: Option<&str>,
    message: &str,
) -> Option<String> {
    let text = match reason {
        // Clients that don't give a reason (tsclientlib by default) disconnected too.
        None | Some(REASON_DISCONNECT | REASON_DISCONNECT_SERVER_SHUTDOWN) => {
            format!("\"{name}\" disconnected")
        }
        Some(REASON_LOST_CONNECTION) => format!("\"{name}\" timed out"),
        Some(REASON_KICK_SERVER) => format!("\"{name}\" was kicked from the server{}", by(invoker)),
        Some(REASON_KICK_SERVER_BAN) => format!("\"{name}\" was banned{}", by(invoker)),
        _ => return None,
    };
    Some(with_message(text, message))
}

/// `name` is None for our own client.
pub fn moved(
    name: Option<&str>,
    from: &str,
    to: &str,
    reason: Option<u32>,
    invoker: Option<&str>,
    message: &str,
) -> String {
    let (who, was) = match name {
        Some(name) => (format!("\"{name}\""), "was"),
        None => ("You".to_string(), "were"),
    };
    match reason {
        Some(REASON_MOVED) => format!(
            "{who} {was} moved from channel \"{from}\" to \"{to}\"{}",
            by(invoker)
        ),
        Some(REASON_KICK_CHANNEL) => with_message(
            format!("{who} {was} kicked from channel \"{from}\"{}", by(invoker)),
            message,
        ),
        _ => format!("{who} switched from channel \"{from}\" to \"{to}\""),
    }
}

pub fn renamed(old: &str, new: &str) -> String {
    format!("\"{old}\" is now known as \"{new}\"")
}
