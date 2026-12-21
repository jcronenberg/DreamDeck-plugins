use std::sync::mpsc::Sender;

use alacritty_terminal::event::{Event, EventListener};

/// Passes the terminal's events to the main thread, which drains them in `process()`. The event
/// loop thread must never touch Godot objects.
#[derive(Clone)]
pub struct Listener(pub Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}
