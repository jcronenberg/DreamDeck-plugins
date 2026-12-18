use godot::prelude::*;

mod colors;
mod keys;
mod listener;
mod render;
mod terminal_view;

struct DreamDeckTerminal;

#[gdextension]
unsafe impl ExtensionLibrary for DreamDeckTerminal {}
