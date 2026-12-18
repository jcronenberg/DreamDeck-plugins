use evdev::raw_stream::RawDevice;
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AbsoluteAxisEvent, EventSummary, InputEvent, KeyCode, KeyEvent,
    SynchronizationCode, UinputAbsSetup,
};
use godot::prelude::*;
use nix::fcntl::{fcntl, FcntlArg, OFlag};
use nix::sys::epoll;
use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// Time interval between retrying to reconnect device
const RETRY_TIMER: f64 = 0.5;
/// The input devices path
const INPUT_DIR_PATH: &str = "/dev/input/";

/// The multi-touch axes a slot holds, all after ABS_MT_SLOT
const MT_FIRST_AXIS: u16 = AbsoluteAxisCode::ABS_MT_TOUCH_MAJOR.0;
const MT_AXIS_COUNT: usize = (AbsoluteAxisCode::ABS_MT_TOOL_Y.0 - MT_FIRST_AXIS + 1) as usize;
const TRACKING_ID: usize = (AbsoluteAxisCode::ABS_MT_TRACKING_ID.0 - MT_FIRST_AXIS) as usize;
const POSITION_X: usize = (AbsoluteAxisCode::ABS_MT_POSITION_X.0 - MT_FIRST_AXIS) as usize;
const POSITION_Y: usize = (AbsoluteAxisCode::ABS_MT_POSITION_Y.0 - MT_FIRST_AXIS) as usize;
/// Tracking id of a slot without a contact
const NO_CONTACT: i32 = -1;

/// Values of a slot's multi-touch axes, from MT_FIRST_AXIS on
type Slot = [i32; MT_AXIS_COUNT];

nix::ioctl_read_buf!(eviocgmtslots, b'E', 0x0a, i32);

fn mt_index(axis: AbsoluteAxisCode) -> Option<usize> {
    let index = axis.0.checked_sub(MT_FIRST_AXIS)? as usize;
    (index < MT_AXIS_COUNT).then_some(index)
}

/// The state of every slot of `device`, which itself only reports changes
fn read_slots(
    device: &RawDevice,
    mt_axes: &[AbsoluteAxisCode],
) -> Result<Vec<Slot>, Box<dyn std::error::Error>> {
    let state = device.get_abs_state()?;
    let count = usize::try_from(state[AbsoluteAxisCode::ABS_MT_SLOT.0 as usize].maximum + 1)?;
    let mut slots = vec![[0; MT_AXIS_COUNT]; count];
    // The kernel expects the axis code followed by room for a value per slot.
    let mut buffer = vec![0i32; count + 1];
    for axis in mt_axes {
        let Some(index) = mt_index(*axis) else {
            continue;
        };
        buffer[0] = i32::from(axis.0);
        // SAFETY: The kernel writes at most the buffer's length, which it's told.
        unsafe { eviocgmtslots(device.as_raw_fd(), &mut buffer)? };
        for (slot, value) in slots.iter_mut().zip(&buffer[1..]) {
            slot[index] = *value;
        }
    }
    Ok(slots)
}

/// GrabTouchDevice "class"
/// Handles all evdev functions and then calls handler functions
#[derive(GodotClass)]
#[class(base=Node)]
pub struct GrabTouchDevice {
    /// The current device. Raw, since it passes on SYN_DROPPED, which the synced
    /// evdev::Device can't recover from for multi-touch slots.
    device: Option<RawDevice>,
    /// State of device
    grabbed: bool,
    /// Whether the device should be grabbed, so it's grabbed again after reconnecting
    want_grab: bool,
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
    /// Whether the device reports its contacts in multi-touch slots, otherwise it's
    /// used as a single touch from ABS_X, ABS_Y and touch_key
    is_mt: bool,
    /// The device's multi-touch axes besides ABS_MT_SLOT
    mt_axes: Vec<AbsoluteAxisCode>,
    /// State of every slot, while grabbed
    slots: Vec<Slot>,
    /// Whether any contact is down. A touch lasts from the first contact until all are up.
    touching: bool,
    /// Whether the current touch goes to virtual_device
    passing_through: bool,
    abs_x: i32,
    abs_y: i32,
    /// Current ABS_MT_SLOT
    slot: i32,
    /// Whether events were dropped, so the state needs to be read again at the next
    /// SYN_REPORT
    dropped: bool,

    base: Base<Node>,
}

/// Touch devices, without our own pass-through device at `exclude`, which has the same
/// name as the real one.
fn enumerate_devices(exclude: Option<&Path>) -> impl Iterator<Item = RawDevice> + '_ {
    evdev::raw_stream::enumerate()
        .filter(move |(path, _)| Some(path.as_path()) != exclude)
        .map(|t| t.1)
        .filter(|d| {
            d.supported_absolute_axes().is_some_and(|axes| {
                axes.contains(AbsoluteAxisCode::ABS_X) && axes.contains(AbsoluteAxisCode::ABS_Y)
            })
        })
}

/// Builds a uinput device with the same name, ids and capabilities as `device`, so the
/// system treats it like the real one (e.g. its mapping to a monitor).
fn build_virtual_device(device: &RawDevice) -> std::io::Result<VirtualDevice> {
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
    /// Maximum of the X coordinates touch_down and touch_move report, -1 on failure
    #[func]
    fn get_device_max_abs_x(&mut self) -> i32 {
        let axis = if self.is_mt {
            AbsoluteAxisCode::ABS_MT_POSITION_X
        } else {
            AbsoluteAxisCode::ABS_X
        };
        self._get_max(axis)
    }

    /// Maximum of the Y coordinates touch_down and touch_move report, -1 on failure
    #[func]
    fn get_device_max_abs_y(&mut self) -> i32 {
        let axis = if self.is_mt {
            AbsoluteAxisCode::ABS_MT_POSITION_Y
        } else {
            AbsoluteAxisCode::ABS_Y
        };
        self._get_max(axis)
    }

    fn _get_max(&self, axis: AbsoluteAxisCode) -> i32 {
        self.device
            .as_ref()
            .and_then(|device| device.get_abs_state().ok())
            .map_or(-1, |state| state[axis.0 as usize].maximum)
    }

    /// Internal function to set self.device to matching self.device_name
    fn _set_device(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Ensure that if a device is already grabbed we ungrab it first
        if self.grabbed {
            self._ungrab();
        }
        // Not kept on failure, it could be grabbed again while another one is picked
        self.device = None;

        let device_name: &String = match &self.device_name {
            Some(device_name) => device_name,
            None => return Err("No device name set".into()),
        };
        // By name, input devices can change places whenever one is added or removed
        let device = enumerate_devices(self.virtual_node.as_deref())
            .find(|d| d.name() == Some(device_name.as_str()))
            .ok_or("Device not found")?;

        // Nonblocking stuff
        let flags = OFlag::from_bits_retain(fcntl(&device, FcntlArg::F_GETFL)?);
        fcntl(&device, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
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

        // Protocol A devices have no slots, they're used as a single touch.
        let axes = device.supported_absolute_axes();
        self.is_mt = [
            AbsoluteAxisCode::ABS_MT_SLOT,
            AbsoluteAxisCode::ABS_MT_TRACKING_ID,
            AbsoluteAxisCode::ABS_MT_POSITION_X,
            AbsoluteAxisCode::ABS_MT_POSITION_Y,
        ]
        .iter()
        .all(|axis| axes.is_some_and(|axes| axes.contains(*axis)));
        self.mt_axes = axes
            .map(|axes| {
                axes.iter()
                    .filter(|axis| mt_index(*axis).is_some())
                    .collect()
            })
            .unwrap_or_default();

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
        if self.touching && !self.passing_through {
            self._release_contacts();
        }
        self.frame.clear();
        self.dropped = false;
        self.touching = false;
        self._drop_virtual_device();
    }

    /// Lifts DreamDeck's contacts that are still down, so none stay pressed
    fn _release_contacts(&mut self) {
        let Some(mut parent) = self.parent.clone() else {
            return;
        };
        if !self.is_mt {
            parent.call("touch_up", &[0.to_variant()]);
            return;
        }
        for (index, slot) in self.slots.iter().enumerate() {
            if slot[TRACKING_ID] != NO_CONTACT {
                parent.call("touch_up", &[(index as i32).to_variant()]);
            }
        }
    }

    /// Reads the state of every slot, when grabbing
    fn _read_slots(&mut self) {
        self.slots.clear();
        if !self.is_mt {
            return;
        }
        let Some(device) = self.device.as_ref() else {
            return;
        };
        match read_slots(device, &self.mt_axes) {
            Ok(slots) => self.slots = slots,
            Err(e) => {
                godot_warn!("Touch: Failed to read the touch slots, using a single touch: {e}");
                self.is_mt = false;
            }
        }
    }

    /// Collects events into frames, see _handle_frame
    fn _handle_event(&mut self, ev: InputEvent) {
        match ev.destructure() {
            EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                if std::mem::take(&mut self.dropped) {
                    self._resync();
                } else {
                    self._handle_frame();
                }
            }
            // The kernel's buffer overflowed: this frame and the next are incomplete.
            EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => {
                self.dropped = true;
                self.frame.clear();
            }
            _ if self.dropped => {}
            _ => self.frame.push(ev),
        }
    }

    /// Handles the device's current state as one frame, after events were dropped, so
    /// whatever changed meanwhile is reported like usual and passed on.
    fn _resync(&mut self) {
        let Some(device) = self.device.as_ref() else {
            return;
        };
        let mut frame: Vec<InputEvent> = Vec::new();
        if self.is_mt {
            match read_slots(device, &self.mt_axes) {
                Ok(slots) => {
                    for (index, slot) in slots.iter().enumerate() {
                        frame.push(*AbsoluteAxisEvent::new(
                            AbsoluteAxisCode::ABS_MT_SLOT,
                            index as i32,
                        ));
                        for axis in &self.mt_axes {
                            if let Some(axis_index) = mt_index(*axis) {
                                frame.push(*AbsoluteAxisEvent::new(*axis, slot[axis_index]));
                            }
                        }
                    }
                }
                Err(e) => godot_warn!("Touch: Failed to read the touch slots: {e}"),
            }
        }
        if let Ok(state) = device.get_abs_state() {
            if self.is_mt {
                let slot = state[AbsoluteAxisCode::ABS_MT_SLOT.0 as usize].value;
                frame.push(*AbsoluteAxisEvent::new(AbsoluteAxisCode::ABS_MT_SLOT, slot));
            }
            for axis in [AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y] {
                frame.push(*AbsoluteAxisEvent::new(axis, state[axis.0 as usize].value));
            }
        }
        if let Ok(keys) = device.get_key_state() {
            let down = i32::from(keys.contains(self.touch_key));
            frame.push(*KeyEvent::new(self.touch_key, down));
        }
        self.frame = frame;
        self._handle_frame();
    }

    /// Decides once per touch, when its first contact starts, whether it goes to DreamDeck
    /// or to the system, so a touch is never split between them. Contacts that start while
    /// it lasts go the same way.
    fn _handle_frame(&mut self) {
        let frame = std::mem::take(&mut self.frame);
        let slot_before = self.slot;
        let position_before = (self.abs_x, self.abs_y);
        let slots_before = self.slots.clone();
        let touching_before = self.touching;

        let mut touch_down: Option<bool> = None;
        for ev in &frame {
            match ev.destructure() {
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_X, value) => self.abs_x = value,
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_Y, value) => self.abs_y = value,
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_MT_SLOT, value) => {
                    self.slot = value;
                }
                EventSummary::AbsoluteAxis(_, axis, value) => {
                    let slot = usize::try_from(self.slot).ok();
                    if let (Some(index), Some(slot)) = (
                        mt_index(axis),
                        slot.and_then(|slot| self.slots.get_mut(slot)),
                    ) {
                        slot[index] = value;
                    }
                }
                EventSummary::Key(_, key, value) if key == self.touch_key => {
                    touch_down = Some(value != 0);
                }
                _ => {}
            }
        }

        self.touching = if self.is_mt {
            self.slots
                .iter()
                .any(|slot| slot[TRACKING_ID] != NO_CONTACT)
        } else {
            touch_down.unwrap_or(touching_before)
        };
        let starts_touch = self.touching && !touching_before;
        if starts_touch && self.virtual_device.is_some() {
            let (x, y) = self._first_contact_position();
            self.passing_through = !self
                .parent
                .clone()
                .unwrap()
                .call("claims_touch", &[x.to_variant(), y.to_variant()])
                .try_to::<bool>()
                .unwrap_or(true);
        }

        if self.passing_through {
            self._pass_on(
                frame,
                starts_touch,
                slot_before,
                position_before,
                &slots_before,
            );
            if !self.touching {
                self.passing_through = false;
            }
            return;
        }

        let mut parent = self.parent.clone().unwrap();
        if !self.is_mt {
            let (x, y) = (self.abs_x.to_variant(), self.abs_y.to_variant());
            if self.touching && !touching_before {
                parent.call("touch_down", &[0.to_variant(), x, y]);
            } else if !self.touching && touching_before {
                parent.call("touch_up", &[0.to_variant()]);
            } else if self.touching && (self.abs_x, self.abs_y) != position_before {
                parent.call("touch_move", &[0.to_variant(), x, y]);
            }
            return;
        }

        for (index, (before, slot)) in slots_before.iter().zip(&self.slots).enumerate() {
            let index = (index as i32).to_variant();
            let (x, y) = (slot[POSITION_X].to_variant(), slot[POSITION_Y].to_variant());
            // A slot can get a new contact in the same frame its previous one ends.
            if before[TRACKING_ID] != NO_CONTACT && before[TRACKING_ID] != slot[TRACKING_ID] {
                parent.call("touch_up", std::slice::from_ref(&index));
            }
            if slot[TRACKING_ID] == NO_CONTACT {
                continue;
            }
            if before[TRACKING_ID] != slot[TRACKING_ID] {
                parent.call("touch_down", &[index, x, y]);
            } else if (before[POSITION_X], before[POSITION_Y])
                != (slot[POSITION_X], slot[POSITION_Y])
            {
                parent.call("touch_move", &[index, x, y]);
            }
        }
    }

    /// Position of the lowest slot's contact, or the single touch's
    fn _first_contact_position(&self) -> (i32, i32) {
        if !self.is_mt {
            return (self.abs_x, self.abs_y);
        }
        self.slots
            .iter()
            .find(|slot| slot[TRACKING_ID] != NO_CONTACT)
            .map_or((0, 0), |slot| (slot[POSITION_X], slot[POSITION_Y]))
    }

    /// Writes `frame` to virtual_device. The real device leaves out values that didn't
    /// change, also during touches the copy never saw, so the copy first gets the state
    /// this frame builds on for the touch and every contact that starts.
    fn _pass_on(
        &mut self,
        frame: Vec<InputEvent>,
        starts_touch: bool,
        slot_before: i32,
        position_before: (i32, i32),
        slots_before: &[Slot],
    ) {
        let mut events: Vec<InputEvent> = Vec::new();
        for (index, (before, slot)) in slots_before.iter().zip(&self.slots).enumerate() {
            if slot[TRACKING_ID] == NO_CONTACT || slot[TRACKING_ID] == before[TRACKING_ID] {
                continue;
            }
            events.push(*AbsoluteAxisEvent::new(
                AbsoluteAxisCode::ABS_MT_SLOT,
                index as i32,
            ));
            for axis in &self.mt_axes {
                if let Some(axis_index) = mt_index(*axis).filter(|i| *i != TRACKING_ID) {
                    events.push(*AbsoluteAxisEvent::new(*axis, before[axis_index]));
                }
            }
        }
        if starts_touch || !events.is_empty() {
            events.extend([
                *AbsoluteAxisEvent::new(AbsoluteAxisCode::ABS_MT_SLOT, slot_before),
                *AbsoluteAxisEvent::new(AbsoluteAxisCode::ABS_X, position_before.0),
                *AbsoluteAxisEvent::new(AbsoluteAxisCode::ABS_Y, position_before.1),
            ]);
        }
        events.extend(frame);

        if let Some(virtual_device) = self.virtual_device.as_mut() {
            if let Err(e) = virtual_device.emit(&events) {
                godot_warn!("Touch: Failed to pass on touch: {e}");
            }
        }
    }

    /// Stops using any device
    #[func]
    fn clear_device(&mut self) {
        self.want_grab = false;
        if self.grabbed {
            self._ungrab();
        }
        self.device = None;
        self.device_name = None;
    }

    /// Set self.device by specified name
    #[func]
    fn set_device(&mut self, name: String) -> Variant {
        self.device_name = Some(name);

        if let Err(e) = self._set_device() {
            return e.to_string().to_variant();
        }

        true.to_variant()
    }

    /// Names of all touch devices, sorted
    #[func]
    fn get_devices(&mut self) -> PackedStringArray {
        let mut names: Vec<String> = enumerate_devices(self.virtual_node.as_deref())
            .map(|d| d.name().unwrap_or("Unnamed device").to_string())
            .collect();
        names.sort();
        names.dedup();
        PackedStringArray::from_iter(names.iter().map(|name| GString::from(name.as_str())))
    }

    /// Grabs the current device, now or once it's connected. Returns true, or the error.
    #[func]
    fn grab_device(&mut self) -> Variant {
        self.want_grab = true;
        match self._grab() {
            Ok(()) => true.to_variant(),
            Err(e) => e.to_variant(),
        }
    }

    /// Ungrabs the current device, and keeps it from being grabbed when it reconnects
    #[func]
    fn ungrab_device(&mut self) {
        self.want_grab = false;
        self._ungrab();
    }

    /// Grab the current self.device, set self.grabbed accordingly
    fn _grab(&mut self) -> Result<(), String> {
        if let Some(device) = self.device.as_mut() {
            // Discard any events that queued up in the kernel while ungrabbed so they
            // aren't replayed as stale touches once processing resumes.
            while let Ok(iterator) = device.fetch_events() {
                for _ in iterator {}
            }
            if let Err(e) = device.grab() {
                return Err(e.to_string());
            }
            // Values that don't change aren't reported again, so start from the current ones.
            if let Ok(state) = device.get_abs_state() {
                self.abs_x = state[AbsoluteAxisCode::ABS_X.0 as usize].value;
                self.abs_y = state[AbsoluteAxisCode::ABS_Y.0 as usize].value;
                self.slot = state[AbsoluteAxisCode::ABS_MT_SLOT.0 as usize].value;
            }
            self._read_slots();
            self.grabbed = true;
            self.frame.clear();
            self.dropped = false;
            // Contacts already down when grabbing are ignored, they started elsewhere. Until
            // they're all up, new ones go to DreamDeck.
            self.touching = self
                .slots
                .iter()
                .any(|slot| slot[TRACKING_ID] != NO_CONTACT);
            self._create_virtual_device();
        }
        Ok(())
    }

    /// Ungrab the current self.device, set self.grabbed accordingly
    fn _ungrab(&mut self) {
        if let Some(device) = self.device.as_mut() {
            // Fails if the device is gone, which releases the grab anyway
            if let Err(e) = device.ungrab() {
                godot_warn!("Touch: Failed to ungrab device: {e}");
            }
            self.grabbed = false;
        }
        self._reset_touch_state();
    }

    /// Returns whether the current device is grabbed
    #[func]
    fn is_grabbed(&self) -> bool {
        self.grabbed
    }

    /// Opens the device again after input devices changed, and grabs it if it should be.
    /// Returns whether that's done.
    fn _reconnect(&mut self) -> bool {
        if self._set_device().is_err() {
            return false;
        }
        if !self.want_grab {
            return true;
        }
        if self._grab().is_err() {
            return false;
        }
        self._notify_grab_changed();
        true
    }

    /// Lets the parent know the device was grabbed or lost on its own. Deferred, since
    /// the parent checks back with this node, which is busy until this frame is done.
    fn _notify_grab_changed(&mut self) {
        if let Some(mut parent) = self.parent.clone() {
            parent.call_deferred("grab_changed", &[]);
        }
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
            grabbed: false,
            want_grab: false,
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
            is_mt: false,
            mt_axes: Vec::new(),
            slots: Vec::new(),
            touching: false,
            passing_through: false,
            abs_x: 0,
            abs_y: 0,
            slot: 0,
            dropped: false,
            base,
        }
    }

    /// Godot _physics_process function
    fn physics_process(&mut self, delta: f64) {
        if self.parent.is_none() {
            let parent = self.base_mut().get_parent();
            if parent.is_none() {
                godot_error!("Touch: failed to get parent");
                return;
            }
            self.parent = parent;
        }

        // If not connected, retry to connect
        if !self.grabbed {
            // Keep draining the device's event queue while ungrabbed so touches made
            // during this time aren't replayed once grabbed again.
            if let Some(device) = self.device.as_mut() {
                while let Ok(iterator) = device.fetch_events() {
                    for _ in iterator {}
                }
            }

            if self.device_name.is_some() {
                // Store delta
                self.retry_device += delta;

                // Try grabbing the device multiple times when a new device is connected
                // as sometimes it won't immediately grab the device
                if self.try_grab && self.retry_device <= RETRY_TIMER / 2.0 {
                    if self._reconnect() {
                        self.try_grab = false;
                    }
                } else if self.try_grab {
                    self.try_grab = false;
                }

                // If cumulative delta is over timer
                if self.retry_device >= RETRY_TIMER {
                    if self._compare_input_dir() {
                        self.try_grab = !self._reconnect();
                    }

                    // Reset timer
                    self.retry_device = 0.0;
                }
            }
            return;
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
                self._notify_grab_changed();
                godot_print!("{}", e);
            }
        }
    }
}
