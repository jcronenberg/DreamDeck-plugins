use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, Once};

use global_hotkey::hotkey::HotKey;
use global_hotkey::{Error, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use godot::prelude::*;

// The crate has one event handler for the whole process, this sends each press to the node
// that registered the hotkey.
static ROUTES: Mutex<BTreeMap<u32, Sender<u32>>> = Mutex::new(BTreeMap::new());
static INIT_HANDLER: Once = Once::new();

/// Keyboard shortcuts that also work while DreamDeck isn't focused, on X11 and Windows.
///
/// Presses are delivered from [method Node._process], so the node has to be in the tree.
#[derive(GodotClass)]
#[class(base = Node)]
pub struct TeamSpeakShortcuts {
    base: Base<Node>,
    // Created on first use, so nodes without shortcuts don't start the X11 thread.
    manager: Option<GlobalHotKeyManager>,
    shortcuts: HashMap<String, HotKey>,
    sender: Sender<u32>,
    receiver: Receiver<u32>,
}

#[godot_api]
impl INode for TeamSpeakShortcuts {
    fn init(base: Base<Node>) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            base,
            manager: None,
            shortcuts: HashMap::new(),
            sender,
            receiver,
        }
    }

    fn process(&mut self, _delta: f64) {
        let ids: Vec<u32> = self.receiver.try_iter().collect();
        for id in ids {
            let name = self
                .shortcuts
                .iter()
                .find(|(_, hotkey)| hotkey.id() == id)
                .map(|(name, _)| GString::from(name));
            if let Some(name) = name {
                self.signals().pressed().emit(&name);
            }
        }
    }
}

#[godot_api]
impl TeamSpeakShortcuts {
    #[signal]
    fn pressed(name: GString);

    /// Sets the shortcut for [param name], like [code]Ctrl+Shift+M[/code] or [code]F13[/code],
    /// replacing its previous one. An empty [param shortcut] removes it. Returns an error message,
    /// empty on success.
    #[func]
    fn set_shortcut(&mut self, name: GString, shortcut: GString) -> GString {
        match self.try_set_shortcut(name.to_string(), shortcut.to_string().trim()) {
            Ok(()) => GString::new(),
            Err(message) => GString::from(&message),
        }
    }
}

impl TeamSpeakShortcuts {
    fn try_set_shortcut(&mut self, name: String, shortcut: &str) -> Result<(), String> {
        if let Some(old) = self.shortcuts.remove(&name) {
            self.unregister(old);
        }
        if shortcut.is_empty() {
            return Ok(());
        }

        let hotkey = HotKey::from_str(shortcut).map_err(|err| err.to_string())?;
        if self
            .shortcuts
            .values()
            .any(|other| other.id() == hotkey.id())
        {
            return Err(format!("{shortcut} is already used by another shortcut"));
        }
        self.manager()?.register(hotkey).map_err(|err| match err {
            Error::AlreadyRegistered(_) => {
                format!("{shortcut} is already used by another program or panel")
            }
            err => err.to_string(),
        })?;
        ROUTES
            .lock()
            .unwrap()
            .insert(hotkey.id(), self.sender.clone());
        self.shortcuts.insert(name, hotkey);
        Ok(())
    }

    fn manager(&mut self) -> Result<&GlobalHotKeyManager, String> {
        // Without an X server the crate's thread quits, and registering still reports success.
        #[cfg(target_os = "linux")]
        if std::env::var_os("DISPLAY").is_none() {
            return Err("Global shortcuts need an X11 session".to_string());
        }

        INIT_HANDLER.call_once(|| {
            GlobalHotKeyEvent::set_event_handler(Some(|event: GlobalHotKeyEvent| {
                if event.state() == HotKeyState::Pressed {
                    if let Some(sender) = ROUTES.lock().unwrap().get(&event.id()) {
                        sender.send(event.id()).ok();
                    }
                }
            }));
        });
        if self.manager.is_none() {
            self.manager = Some(GlobalHotKeyManager::new().map_err(|err| err.to_string())?);
        }
        Ok(self.manager.as_ref().unwrap())
    }

    fn unregister(&self, hotkey: HotKey) {
        if let Some(manager) = &self.manager {
            manager.unregister(hotkey).ok();
        }
        ROUTES.lock().unwrap().remove(&hotkey.id());
    }
}

impl Drop for TeamSpeakShortcuts {
    // Dropping the manager releases the grabs.
    fn drop(&mut self) {
        let mut routes = ROUTES.lock().unwrap();
        for hotkey in self.shortcuts.values() {
            routes.remove(&hotkey.id());
        }
    }
}
