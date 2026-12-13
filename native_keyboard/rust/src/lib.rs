use godot::prelude::*;

mod native_keyboard_device;

struct DreamDeckNativeKeyboard;

#[gdextension]
unsafe impl ExtensionLibrary for DreamDeckNativeKeyboard {}
