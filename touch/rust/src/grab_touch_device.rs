use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AbsoluteAxisEvent, Device, EventSummary, InputEvent, KeyCode,
    SynchronizationCode, UinputAbsSetup,
};
use godot::prelude::*;
use nix::sys::epoll;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Time interval between retrying to reconnect device
const RETRY_TIMER: f64 = 0.5;
/// The input devices path
const INPUT_DIR_PATH: &str = "/dev/input/";

macro_rules! PARSE_EVENT {
    ($parent:expr,$function:expr,$value:expr) => {
        $parent.call($function, &[$value.to_variant()])
    };
}

/// GrabTouchDevice "class"
/// Handles all evdev functions and then calls handler functions
#[derive(GodotClass)]
#[class(base=Node)]
pub struct GrabTouchDevice {
    /// The current device
    device: Option<Device>,
    /// String is formatted like this: "{id}: {name}"
    device_list: Option<HashMap<String, usize>>,
    /// State of device
    grabbed: bool,
    /// Timer for trying to reconnect
    retry_device: f64,
    /// Flag to try and grab the device for set amount of time
    try_grab: bool,
    /// Name of the currently selected device
    device_name: Option<String>,
    /// Current /dev/input dir, used to detect input device changes
    input_dir: String,
    parent: Option<Gd<Node>>,
    /// Whether touches DreamDeck doesn't claim go to the system
    pass_through: bool,
    /// Copy of the current device that unclaimed touches are written to, while grabbed
    virtual_device: Option<VirtualDevice>,
    /// Device node of virtual_device, to tell it apart from the real device it copies
    virtual_node: Option<PathBuf>,
    /// Events of the current frame, up to its SYN_REPORT
    frame: Vec<InputEvent>,
    /// BTN_TOUCH, or BTN_LEFT for devices without it
    touch_key: KeyCode,
    /// Whether a touch is down, from touch_key
    touching: bool,
    /// Whether the current touch goes to virtual_device
    passing_through: bool,
    abs_x: i32,
    abs_y: i32,
    /// Current ABS_MT_SLOT
    slot: i32,

    base: Base<Node>,
}

/// Input devices, without our own pass-through device at `exclude`. Device ids index
/// into this, so creating the pass-through device mustn't shift them.
fn enumerate_devices(exclude: Option<&Path>) -> Vec<Device> {
    let mut devices = evdev::enumerate()
        .filter(|(path, _)| Some(path.as_path()) != exclude)
        .map(|t| t.1)
        .collect::<Vec<_>>();
    devices.reverse();
    devices
}

/// Builds a uinput device with the same name, ids and capabilities as `device`, so the
/// system treats it like the real one (e.g. its mapping to a monitor).
fn build_virtual_device(device: &Device) -> std::io::Result<VirtualDevice> {
    let mut name = device.name().unwrap_or("DreamDeck Touch").to_string();
    // evdev panics on names that don't fit uinput's 80 byte buffer with its terminator.
    while name.len() > 78 {
        name.pop();
    }
    let mut builder = VirtualDevice::builder()?
        .name(&name)
        .input_id(device.input_id())
        .with_properties(device.properties())?;
    if let Some(keys) = device.supported_keys() {
        builder = builder.with_keys(keys)?;
    }
    if let Some(axes) = device.supported_relative_axes() {
        builder = builder.with_relative_axes(axes)?;
    }
    if let Some(misc) = device.misc_properties() {
        builder = builder.with_msc(misc)?;
    }
    for (axis, info) in device.get_absinfo()? {
        // The real device already filtered the values.
        let info = AbsInfo::new(
            info.value(),
            info.minimum(),
            info.maximum(),
            0,
            info.flat(),
            info.resolution(),
        );
        builder = builder.with_absolute_axis(&UinputAbsSetup::new(axis, info))?;
    }
    builder.build()
}

/// Read content of INPUT_DIR_PATH
/// Returns a String with all filenames inside
/// The String is not formatted, since it is used mainly for comparison
fn read_input_dir() -> String {
    let paths = fs::read_dir(INPUT_DIR_PATH).unwrap();
    let mut ret = String::new();

    for path in paths {
        ret.push_str(path.unwrap().path().to_str().unwrap());
    }
    ret
}

#[godot_api]
impl GrabTouchDevice {
    /// Returns -1 on failure
    #[func]
    fn get_device_max_abs_x(&mut self) -> i32 {
        if let Some(device) = &self.device {
            if let Ok(abs_state) = device.get_abs_state() {
                if let Some(abs_state_y) = abs_state.first() {
                    return abs_state_y.maximum;
                }
            }
        }
        -1
    }

    /// Returns -1 on failure
    #[func]
    fn get_device_max_abs_y(&mut self) -> i32 {
        if let Some(device) = &self.device {
            if let Ok(abs_state) = device.get_abs_state() {
                if let Some(abs_state_y) = abs_state.get(1) {
                    return abs_state_y.maximum;
                }
            }
        }
        -1
    }

    /// Internal function to set self.device to matching self.device_name
    fn _set_device(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Ensure that if a device is already grabbed we ungrab it first
        if self.grabbed {
            self.ungrab_device();
        }

        if self.device_list.is_none() {
            return Err("No devices registered".into());
        }

        // Get id from device_list by matching name
        let device_name: &String = match &self.device_name {
            Some(device_name) => device_name,
            None => return Err("No device name set".into()),
        };
        let id: usize = *match self.device_list.as_ref().unwrap().get(device_name) {
            Some(id) => id,
            None => return Err("Device not found".into()),
        };

        // Get device by id
        let device = enumerate_devices(self.virtual_node.as_deref())
            .into_iter()
            .nth(id)
            .unwrap();

        // Nonblocking stuff
        device.set_nonblocking(true)?;
        let epoll = epoll::Epoll::new(epoll::EpollCreateFlags::EPOLL_CLOEXEC)?;
        let event = epoll::EpollEvent::new(epoll::EpollFlags::EPOLLIN, 0);
        epoll.add(&device, event)?;

        self.touch_key = if device
            .supported_keys()
            .is_some_and(|keys| keys.contains(KeyCode::BTN_TOUCH))
        {
            KeyCode::BTN_TOUCH
        } else {
            KeyCode::BTN_LEFT
        };

        // store device so we can fetch events in _process
        self.device = Some(device);

        Ok(())
    }

    /// Enables or disables passing unclaimed touches on to the system
    #[func]
    fn set_pass_through(&mut self, enabled: bool) {
        self.pass_through = enabled;
        if !enabled {
            self._drop_virtual_device();
        } else if self.grabbed {
            self._create_virtual_device();
        }
    }

    /// Creates virtual_device from the current device, if pass_through is on
    fn _create_virtual_device(&mut self) {
        if !self.pass_through || self.virtual_device.is_some() {
            return;
        }
        let Some(device) = self.device.as_ref() else {
            return;
        };

        match build_virtual_device(device) {
            Ok(mut virtual_device) => {
                // Without its node it can't be told apart from the real device.
                let node = virtual_device
                    .enumerate_dev_nodes_blocking()
                    .ok()
                    .and_then(|mut nodes| nodes.next())
                    .and_then(|node| node.ok());
                match node {
                    Some(node) => {
                        self.virtual_node = Some(node);
                        self.virtual_device = Some(virtual_device);
                    }
                    None => godot_warn!("Touch: Failed to find the device to pass touches on"),
                }
            }
            Err(e) => godot_warn!("Touch: Failed to create the device to pass touches on: {e}"),
        }
    }

    /// Removing virtual_device also releases a touch it's passing through in the system.
    fn _drop_virtual_device(&mut self) {
        self.passing_through = false;
        self.virtual_device = None;
        self.virtual_node = None;
    }

    /// Forgets the touch in progress, for when the device stops being grabbed
    fn _reset_touch_state(&mut self) {
        self.frame.clear();
        self.touching = false;
        self._drop_virtual_device();
    }

    /// Collects events into frames, see _handle_frame
    fn _handle_event(&mut self, ev: InputEvent) {
        match ev.destructure() {
            EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                self._handle_frame();
            }
            EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => {}
            _ => self.frame.push(ev),
        }
    }

    /// Decides once per touch, when it starts, whether it goes to DreamDeck or to the
    /// system, so a touch is never split between them.
    fn _handle_frame(&mut self) {
        let frame = std::mem::take(&mut self.frame);
        let previous_state = [
            *AbsoluteAxisEvent::new(AbsoluteAxisCode::ABS_MT_SLOT, self.slot),
            *AbsoluteAxisEvent::new(AbsoluteAxisCode::ABS_X, self.abs_x),
            *AbsoluteAxisEvent::new(AbsoluteAxisCode::ABS_Y, self.abs_y),
        ];

        let mut touch_down: Option<bool> = None;
        for ev in &frame {
            match ev.destructure() {
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_X, value) => self.abs_x = value,
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_Y, value) => self.abs_y = value,
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_MT_SLOT, value) => {
                    self.slot = value;
                }
                EventSummary::Key(_, key, value) if key == self.touch_key => {
                    touch_down = Some(value != 0);
                }
                _ => {}
            }
        }

        let starts_touch = touch_down == Some(true) && !self.touching;
        if let Some(down) = touch_down {
            self.touching = down;
        }
        // Coordinates come from our own state, since evdev leaves out unchanged values.
        if starts_touch && self.virtual_device.is_some() {
            self.passing_through = !self
                .parent
                .clone()
                .unwrap()
                .call(
                    "claims_touch",
                    &[self.abs_x.to_variant(), self.abs_y.to_variant()],
                )
                .try_to::<bool>()
                .unwrap_or(true);
        }

        if self.passing_through {
            // The real device leaves out values that didn't change, also during touches
            // the copy never saw, so the copy first gets the state this frame builds on.
            let events: Vec<InputEvent> = if starts_touch {
                previous_state.into_iter().chain(frame).collect()
            } else {
                frame
            };
            if let Some(virtual_device) = self.virtual_device.as_mut() {
                if let Err(e) = virtual_device.emit(&events) {
                    godot_warn!("Touch: Failed to pass on touch: {e}");
                }
            }
            if !self.touching {
                self.passing_through = false;
            }
            return;
        }

        let mut parent = self.parent.clone().unwrap();
        for ev in frame {
            match ev.destructure() {
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_X, value) => {
                    PARSE_EVENT!(parent, "abs_x_event", value);
                }
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_Y, value) => {
                    PARSE_EVENT!(parent, "abs_y_event", value);
                }
                EventSummary::Key(_, key, value) if key == self.touch_key => {
                    PARSE_EVENT!(parent, "key_event", value);
                }
                _ => {}
            }
        }
    }

    /// Set self.device by specified name
    #[func]
    fn set_device(&mut self, name: String) -> Variant {
        self._get_devices();

        self.device_name = Some(name);

        if let Err(e) = self._set_device() {
            return e.to_string().to_variant();
        }

        true.to_variant()
    }

    /// Reconnect device the current device
    /// This is for a manual call by the handler
    #[func]
    fn reconnect_device(&mut self) {
        if let Some(device_name) = &self.device_name {
            self.set_device(device_name.clone());
        }
    }

    /// Internal function that populates self.device_list
    /// Only devices that support AbsoluteAxisTypes are listed
    fn _get_devices(&mut self) {
        // Only refresh self.device_list if change in input_dir occurred
        if !self._compare_input_dir() {
            return;
        }

        let devices = enumerate_devices(self.virtual_node.as_deref());
        let mut device_map: HashMap<String, usize> = HashMap::new();
        for (i, d) in devices.iter().enumerate() {
            if d.supported_absolute_axes().is_some_and(|axes| {
                axes.contains(AbsoluteAxisCode::ABS_X) && axes.contains(AbsoluteAxisCode::ABS_Y)
            }) {
                device_map.insert(d.name().unwrap_or("Unnamed device").to_string(), i);
            }
        }
        self.device_list = Some(device_map);
    }

    /// Get all devices that support AbsoluteAxisTypes
    #[func]
    fn get_devices(&mut self) -> PackedStringArray {
        self._get_devices();

        let mut device_list_string: Vec<GString> = Vec::new();
        if let Some(device_list) = &self.device_list {
            for n in device_list.keys() {
                device_list_string.push(n.as_str().into());
            }
        }
        device_list_string.reverse();
        PackedStringArray::from_iter(device_list_string)
    }

    /// Grab the current self.device, set self.grabbed accordingly
    #[func]
    fn grab_device(&mut self) -> Variant {
        if let Some(device) = self.device.as_mut() {
            // Discard any events that queued up in the kernel while ungrabbed so they
            // aren't replayed as stale touches once processing resumes.
            while let Ok(iterator) = device.fetch_events() {
                for _ in iterator {}
            }
            if let Err(e) = device.grab() {
                return e.to_string().to_variant();
            }
            // Values that don't change aren't reported again, so start from the current ones.
            if let Ok(state) = device.get_abs_state() {
                self.abs_x = state[AbsoluteAxisCode::ABS_X.0 as usize].value;
                self.abs_y = state[AbsoluteAxisCode::ABS_Y.0 as usize].value;
                self.slot = state[AbsoluteAxisCode::ABS_MT_SLOT.0 as usize].value;
            }
            self.grabbed = true;
            self.frame.clear();
            self.touching = false;
            self._create_virtual_device();
        }
        true.to_variant()
    }

    /// Ungrab the current self.device, set self.grabbed accordingly
    #[func]
    fn ungrab_device(&mut self) {
        if let Some(device) = self.device.as_mut() {
            device.ungrab().unwrap();
            self.grabbed = false;
        }
        self._reset_touch_state();
    }

    /// Returns whether the current device is grabbed
    #[func]
    fn is_grabbed(&self) -> bool {
        self.grabbed
    }

    /// Returns true if something changed in input_dir
    fn _compare_input_dir(&mut self) -> bool {
        let new_dir = read_input_dir();

        // Check if input devices changed
        if self.input_dir != new_dir {
            // Store the new input_dir
            self.input_dir = new_dir;
            return true;
        }
        false
    }
}

#[godot_api]
impl INode for GrabTouchDevice {
    fn init(base: Base<Self::Base>) -> Self {
        GrabTouchDevice {
            device: None,
            device_list: None,
            grabbed: false,
            retry_device: 0.0,
            try_grab: false,
            device_name: None,
            input_dir: String::new(),
            parent: None,
            pass_through: false,
            virtual_device: None,
            virtual_node: None,
            frame: Vec::new(),
            touch_key: KeyCode::BTN_TOUCH,
            touching: false,
            passing_through: false,
            abs_x: 0,
            abs_y: 0,
            slot: 0,
            base,
        }
    }

    /// Godot _physics_process function
    fn physics_process(&mut self, delta: f64) {
        // If not connected, retry to connect
        if !self.grabbed {
            // Keep draining the device's event queue while ungrabbed so touches made
            // during this time aren't replayed once grabbed again.
            if let Some(device) = self.device.as_mut() {
                while let Ok(iterator) = device.fetch_events() {
                    for _ in iterator {}
                }
            }

            if let Some(device) = self.device_name.clone() {
                // Store delta
                self.retry_device += delta;

                // Try grabbing the device multiple times when a new device is connected
                // as sometimes it won't immediately grab the device
                if self.try_grab && self.retry_device <= RETRY_TIMER / 2.0 {
                    self.set_device(device.clone());
                } else if self.try_grab {
                    self.try_grab = false;
                }

                // If cumulative delta is over timer
                if self.retry_device >= RETRY_TIMER {
                    if self._compare_input_dir() {
                        self.try_grab = true;
                        // Try to connect to device
                        self.set_device(device.clone());
                    }

                    // Reset timer
                    self.retry_device = 0.0;
                }
                return;
            }
        }

        // let mut parent = self.base_mut().get_parent().unwrap();
        if self.parent.is_none() {
            let parent = self.base_mut().get_parent();
            if parent.is_none() {
                godot_error!("Touch: failed to get parent");
                return;
            }
            self.parent = parent;
        }
        // Main loop when device is grabbed
        let Some(device) = self.device.as_mut() else {
            return;
        };
        let fetched: std::io::Result<Vec<InputEvent>> =
            device.fetch_events().map(|iterator| iterator.collect());
        match fetched {
            Ok(events) => {
                for ev in events {
                    self._handle_event(ev);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => {
                // When we lose the device set grabbed to start trying to reconnect
                self.grabbed = false;
                self.try_grab = true;
                self._reset_touch_state();
                godot_print!("{}", e);
            }
        }
    }
}
