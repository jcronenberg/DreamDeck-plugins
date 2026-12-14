use godot::prelude::*;

pub mod audio;
mod notice;
pub mod query;
pub mod session;
mod shortcuts;
pub mod sounds;
mod teamspeak_client;

struct DreamDeckTeamSpeak;

#[gdextension]
unsafe impl ExtensionLibrary for DreamDeckTeamSpeak {}
