//! Freefall's own Wayland connection: screenshots, and the virtual pointer
//! and keyboard that Drive mode uses.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use freefall_core::abort::Abort;
use freefall_core::desktop::Rect;
use freefall_core::lines::Button;
use freefall_core::plan::InputEvent;
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_keyboard::{self, WlKeyboard},
    wl_output::{self, Transform, WlOutput},
    wl_pointer::{Axis, AxisSource, ButtonState},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_shm::{self, Format, WlShm},
    wl_shm_pool::{self, WlShmPool},
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_hyprland::toplevel_export::v1::client::{
    hyprland_toplevel_export_frame_v1::{
        self as window_frame, HyprlandToplevelExportFrameV1 as WindowFrame,
    },
    hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1 as WindowCapture,
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self as screen_frame, ZwlrScreencopyFrameV1 as ScreenFrame},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 as ScreenCapture,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use super::keys;
use super::picture::{Picture, Raw};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
/// About what one wheel notch moves a page, in points.
const NOTCH_POINTS: f64 = 100.0;

#[derive(Default)]
struct Shot {
    raw: Option<Raw>,
    offered: bool,
    upside_down: bool,
    outcome: Option<bool>,
}

#[derive(Default)]
struct OutputInfo {
    name: String,
    transform: Option<Transform>,
}

#[derive(Default)]
struct State {
    outputs: HashMap<u32, (WlOutput, OutputInfo)>,
    shot: Shot,
    keymap: Option<String>,
    keyboard: Option<WlKeyboard>,
}

fn broken(error: impl std::fmt::Display) -> String {
    format!("the Wayland connection broke: {error}")
}

pub struct Wayland {
    connection: Connection,
    queue: EventQueue<State>,
    handle: QueueHandle<State>,
    state: State,
    shm: WlShm,
    screens: ScreenCapture,
    windows: Option<WindowCapture>,
    seat: WlSeat,
    pointers: Option<ZwlrVirtualPointerManagerV1>,
    keyboards: Option<ZwpVirtualKeyboardManagerV1>,
    pointer: HashMap<String, ZwlrVirtualPointerV1>,
    keyboard: Option<VirtualKeyboard>,
    last_monitor: Option<String>,
    monitors: Vec<(String, Rect)>,
    /// Where it was sent last, and where a button went down last.
    pointer_at: Option<(f64, f64)>,
    pressed_at: Option<(f64, f64)>,
    started: Instant,
    held_keys: Vec<String>,
    held_buttons: Vec<Button>,
}

struct VirtualKeyboard {
    device: ZwpVirtualKeyboardV1,
    /// Characters that only exist on the keymap made for the current text.
    extra: Vec<char>,
}

struct Memory {
    fd: OwnedFd,
    address: *mut libc::c_void,
    size: usize,
}

impl Memory {
    fn new(size: usize) -> Result<Memory, String> {
        let fail = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
        unsafe {
            let fd = libc::memfd_create(c"freefall".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                return Err(fail("memfd"));
            }
            let fd = OwnedFd::from_raw_fd(fd);
            if libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) < 0 {
                return Err(fail("ftruncate"));
            }
            let access = libc::PROT_READ | libc::PROT_WRITE;
            let address = libc::mmap(
                std::ptr::null_mut(),
                size,
                access,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            );
            if address == libc::MAP_FAILED {
                return Err(fail("mmap"));
            }
            Ok(Memory { fd, address, size })
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.address.cast(), self.size) }
    }

    fn write(&mut self, bytes: &[u8]) {
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.address.cast(),
                bytes.len().min(self.size),
            )
        }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.address, self.size) };
    }
}

enum Request<'a> {
    Screen(&'a ScreenFrame),
    Window(&'a WindowFrame),
}

/// Asked right before a key or a button goes down.
pub struct Checks<'a> {
    pub may_type: &'a dyn Fn() -> Result<(), String>,
    /// Also before each turn of the wheel.
    pub may_press: &'a dyn Fn() -> Result<(), String>,
    pub may_let_go: &'a dyn Fn() -> Result<(), String>,
    /// Where the pointer is when a button goes down.
    pub aimed_at: Option<(f64, f64)>,
}

impl Wayland {
    pub fn connect() -> Result<Wayland, String> {
        let connection = Connection::connect_to_env()
            .map_err(|e| format!("cannot reach the Wayland display: {e}"))?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|e| e.to_string())?;
        let handle = queue.handle();
        let missing = |what: &'static str| move |_| format!("this Wayland session has no {what}");
        let shm = globals
            .bind(&handle, 1..=1, ())
            .map_err(missing("shared memory"))?;
        let seat = globals.bind(&handle, 1..=7, ()).map_err(missing("seat"))?;
        let screens = globals
            .bind(&handle, 3..=3, ())
            .map_err(missing("screen capture (wlr-screencopy)"))?;
        let mut state = State::default();
        for global in globals.contents().clone_list() {
            if global.interface == "wl_output" {
                let output = globals.registry().bind(
                    global.name,
                    global.version.min(4),
                    &handle,
                    global.name,
                );
                state
                    .outputs
                    .insert(global.name, (output, OutputInfo::default()));
            }
        }
        let mut wayland = Wayland {
            shm,
            seat,
            screens,
            windows: globals.bind(&handle, 1..=2, ()).ok(),
            pointers: globals.bind(&handle, 1..=2, ()).ok(),
            keyboards: globals.bind(&handle, 1..=1, ()).ok(),
            pointer: HashMap::new(),
            keyboard: None,
            last_monitor: None,
            monitors: Vec::new(),
            pointer_at: None,
            pressed_at: None,
            started: Instant::now(),
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
            state: State::default(),
            connection,
            handle,
            queue: {
                queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
                queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
                queue
            },
        };
        wayland.state = state;
        Ok(wayland)
    }

    pub fn can_drive(&self) -> bool {
        self.pointers.is_some() && self.keyboards.is_some()
    }

    pub fn can_capture_windows(&self) -> bool {
        self.windows.is_some()
    }

    /// The keymap the focused app has right now.
    pub fn keymap(&mut self) -> Option<String> {
        self.pump().ok()?;
        self.state.keymap.clone()
    }

    fn pump(&mut self) -> Result<(), String> {
        self.wait(Duration::ZERO, |_| false).map(|_| ())
    }

    /// Handle events until `done` or the time is up.
    fn wait(&mut self, limit: Duration, done: impl Fn(&State) -> bool) -> Result<bool, String> {
        let end = Instant::now() + limit;
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(broken)?;
            if done(&self.state) {
                return Ok(true);
            }
            match self.connection.flush() {
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                flushed => flushed.map_err(broken)?,
            }
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let left = end.saturating_duration_since(Instant::now());
            let mut poll = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut poll, 1, left.as_millis() as i32) } > 0 {
                match guard.read() {
                    Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                    read => drop(read.map_err(broken)?),
                }
            } else if left.is_zero() {
                drop(guard);
                self.queue
                    .dispatch_pending(&mut self.state)
                    .map_err(|e| e.to_string())?;
                return Ok(done(&self.state));
            }
        }
    }

    // ---------------------------------------------------------- screenshots

    pub fn capture_screen(&mut self, monitor: &str) -> Result<Picture, String> {
        self.pump()?;
        let found = self
            .state
            .outputs
            .values()
            .find(|(_, info)| info.name == monitor);
        let (output, info) = found.ok_or("that monitor is gone")?;
        let transform = info.transform.unwrap_or(Transform::Normal);
        self.state.shot = Shot::default();
        let frame = self.screens.capture_output(0, output, &self.handle, ());
        let picture = self.take(Request::Screen(&frame));
        frame.destroy();
        Ok(picture?.upright(transform))
    }

    /// One window's own pixels, even when something covers it.
    pub fn capture_window(&mut self, address: u64) -> Result<Picture, String> {
        let windows = self
            .windows
            .as_ref()
            .ok_or("this Hyprland cannot capture single windows")?;
        self.state.shot = Shot::default();
        let frame = windows.capture_toplevel(0, address as u32, &self.handle, ());
        let picture = self.take(Request::Window(&frame));
        frame.destroy();
        picture
    }

    fn take(&mut self, request: Request) -> Result<Picture, String> {
        let ready = self.wait(CAPTURE_TIMEOUT, |s| {
            s.shot.offered || s.shot.outcome.is_some()
        })?;
        let raw = self
            .state
            .shot
            .raw
            .filter(|_| ready && self.state.shot.outcome.is_none());
        let raw = raw.ok_or("the screen could not be captured")?;
        let size = raw.stride * raw.height;
        let memory = Memory::new(size)?;
        let pool = self
            .shm
            .create_pool(memory.fd.as_fd(), size as i32, &self.handle, ());
        let (w, h, stride) = (raw.width as i32, raw.height as i32, raw.stride as i32);
        let buffer = pool.create_buffer(0, w, h, stride, raw.format, &self.handle, ());
        match request {
            Request::Screen(frame) => frame.copy(&buffer),
            Request::Window(frame) => frame.copy(&buffer, 1),
        }
        let copied = self.wait(CAPTURE_TIMEOUT, |s| s.shot.outcome.is_some());
        buffer.destroy();
        pool.destroy();
        copied?;
        if self.state.shot.outcome != Some(true) {
            return Err("the screen could not be captured".into());
        }
        let raw = Raw {
            upside_down: self.state.shot.upside_down,
            ..raw
        };
        Picture::from_memory(raw, memory.bytes()).ok_or_else(|| "unreadable screen memory".into())
    }

    // -------------------------------------------------------- virtual input

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    pub fn held(&self) -> Vec<String> {
        let buttons = self
            .held_buttons
            .iter()
            .map(|b| format!("mouse {}", b.name()));
        self.held_keys.iter().cloned().chain(buttons).collect()
    }

    /// Post events. `monitors`: names and places, to aim the pointer.
    pub fn post(
        &mut self,
        events: &[InputEvent],
        monitors: &[(String, Rect)],
        abort: &Abort,
        checks: &Checks,
    ) -> Result<(), String> {
        self.monitors = monitors.to_vec();
        for event in events {
            abort.check()?;
            match event {
                InputEvent::MoveTo { x, y } => self.move_to(*x, *y, monitors)?,
                InputEvent::ButtonDown(b) => {
                    (checks.may_press)()?;
                    abort.check()?;
                    if self.held_buttons.is_empty() {
                        self.pressed_at = checks.aimed_at.or(self.pointer_at);
                    }
                    self.button(*b, true)?;
                }
                InputEvent::ButtonUp(b) => {
                    if let Err(e) = (checks.may_let_go)() {
                        self.take_back()?;
                        return Err(e);
                    }
                    self.button(*b, false)?;
                }
                InputEvent::Scroll { dx, dy } => self.scroll(*dx, *dy, abort, checks)?,
                InputEvent::KeyDown(key) => {
                    // This can take a while, so it comes before the checks.
                    self.ready_for_keys()?;
                    (checks.may_type)()?;
                    abort.check()?;
                    self.key(key, true)?;
                }
                InputEvent::KeyUp(key) => self.key(key, false)?,
                InputEvent::Text(text) => self.text(text, abort, checks)?,
                InputEvent::Pause { ms } => {
                    self.pump()?;
                    abort.sleep(Duration::from_millis(*ms))?;
                }
            }
            self.pump()?;
        }
        Ok(())
    }

    fn pointer_on(&mut self, monitor: &str) -> Result<ZwlrVirtualPointerV1, String> {
        if let Some(pointer) = self.pointer.get(monitor) {
            return Ok(pointer.clone());
        }
        let manager = self
            .pointers
            .as_ref()
            .ok_or("input_failed: no virtual pointer")?;
        let output = self
            .state
            .outputs
            .values()
            .find(|(_, info)| info.name == monitor)
            .map(|(output, _)| output);
        let seat = Some(&self.seat);
        let pointer = manager.create_virtual_pointer_with_output(seat, output, &self.handle, ());
        self.pointer.insert(monitor.to_string(), pointer.clone());
        Ok(pointer)
    }

    fn last_pointer(&mut self) -> Result<ZwlrVirtualPointerV1, String> {
        let monitor = match &self.last_monitor {
            Some(name) => name.clone(),
            None => self
                .state
                .outputs
                .values()
                .next()
                .map(|(_, i)| i.name.clone())
                .ok_or("input_failed: no monitor")?,
        };
        self.pointer_on(&monitor)
    }

    fn move_to(&mut self, x: f64, y: f64, monitors: &[(String, Rect)]) -> Result<(), String> {
        let (name, r) = monitors
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .ok_or("input_failed: off the screen")?;
        let pointer = self.pointer_on(name)?;
        self.last_monitor = Some(name.clone());
        self.pointer_at = Some((x, y));
        // Sixteenths of a point keep clicks exact on scaled monitors.
        let at = |v: f64| (v * 16.0).round() as u32;
        pointer.motion_absolute(self.time(), at(x - r.x), at(y - r.y), at(r.w), at(r.h));
        pointer.frame();
        Ok(())
    }

    fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
        let code = match button {
            Button::Left => 0x110,
            Button::Right => 0x111,
            Button::Middle => 0x112,
        };
        let pointer = self.last_pointer()?;
        let state = if down {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        };
        pointer.button(self.time(), code, state);
        pointer.frame();
        self.held_buttons.retain(|b| *b != button);
        if down {
            self.held_buttons.push(button);
        }
        Ok(())
    }

    /// A drag that may not end here goes back to where it began, so that
    /// letting go there drops nothing on anybody.
    fn take_back(&mut self) -> Result<(), String> {
        let Some((x, y)) = self.pressed_at else {
            return Ok(());
        };
        self.move_to(x, y, &self.monitors.clone())?;
        self.pump()?;
        std::thread::sleep(Duration::from_millis(30));
        Ok(())
    }

    fn scroll(&mut self, dx: i64, dy: i64, abort: &Abort, checks: &Checks) -> Result<(), String> {
        let pointer = self.last_pointer()?;
        for (axis, amount) in [(Axis::HorizontalScroll, dx), (Axis::VerticalScroll, dy)] {
            if amount == 0 {
                continue;
            }
            let notches = (amount.abs() as f64 / NOTCH_POINTS)
                .round()
                .clamp(1.0, 60.0) as u32;
            let sign = amount.signum() as i32;
            for _ in 0..notches {
                (checks.may_press)()?;
                abort.check()?;
                pointer.axis_source(AxisSource::Wheel);
                pointer.axis_discrete(self.time(), axis, 15.0 * sign as f64, sign);
                pointer.frame();
                self.pump()?;
                abort.sleep(Duration::from_millis(10))?;
            }
        }
        Ok(())
    }

    fn load_keymap(&mut self, extra: Vec<char>) -> Result<(), String> {
        if self.keyboard.as_ref().is_some_and(|k| k.extra == extra) {
            return Ok(());
        }
        let text = keymap_text(&extra);
        let mut memory = Memory::new(text.len() + 1)?;
        memory.write(text.as_bytes());
        let device = match self.keyboard.take() {
            Some(k) => k.device,
            None => {
                let manager = self
                    .keyboards
                    .as_ref()
                    .ok_or("input_failed: no virtual keyboard")?;
                manager.create_virtual_keyboard(&self.seat, &self.handle, ())
            }
        };
        const XKB_V1: u32 = 1;
        device.keymap(XKB_V1, memory.fd.as_fd(), text.len() as u32 + 1);
        device.modifiers(0, 0, 0, 0);
        self.keyboard = Some(VirtualKeyboard { device, extra });
        self.pump()?;
        // Apps need a moment to read a new keymap before its first key.
        std::thread::sleep(Duration::from_millis(40));
        Ok(())
    }

    fn mask(&self) -> u32 {
        self.held_keys
            .iter()
            .filter_map(|k| keys::modifier(k))
            .fold(0, |a, b| a | b)
    }

    fn tap(&mut self, code: u32, down: bool) {
        let time = self.time();
        if let Some(k) = &self.keyboard {
            k.device.key(time, code, down as u32);
        }
    }

    fn set_modifiers(&mut self, mask: u32) {
        if let Some(k) = &self.keyboard {
            k.device.modifiers(mask, 0, 0, 0);
        }
    }

    fn ready_for_keys(&mut self) -> Result<(), String> {
        if self.keyboard.is_none() {
            self.load_keymap(Vec::new())?;
        }
        Ok(())
    }

    fn key(&mut self, key: &str, down: bool) -> Result<(), String> {
        let code = keys::evdev(key).ok_or("input_failed: unknown key")?;
        self.ready_for_keys()?;
        self.held_keys.retain(|k| k != key);
        if down {
            self.held_keys.push(key.to_string());
        }
        self.tap(code, down);
        self.set_modifiers(self.mask());
        Ok(())
    }

    fn text(&mut self, text: &str, abort: &Abort, checks: &Checks) -> Result<(), String> {
        let mut extra: Vec<char> = Vec::new();
        for c in text.chars().filter(|c| keys::us_key(*c).is_none()) {
            if c.is_control() {
                return Err("input_failed: that text has characters no keyboard types".into());
            }
            if !extra.contains(&c) {
                extra.push(c);
            }
        }
        if extra.len() > SPARE_KEYS.len() {
            let half = text.chars().count() / 2;
            let split = text.char_indices().nth(half).map_or(0, |(i, _)| i);
            self.text(&text[..split], abort, checks)?;
            return self.text(&text[split..], abort, checks);
        }
        self.load_keymap(extra.clone())?;
        let held = self.mask();
        for c in text.chars() {
            (checks.may_type)()?;
            abort.check()?;
            let (code, shift) = match extra.iter().position(|e| *e == c) {
                Some(i) => (SPARE_KEYS[i] - 8, false),
                None => keys::us_key(c).ok_or("input_failed: no key for a character")?,
            };
            if shift {
                self.set_modifiers(held | keys::SHIFT);
            }
            self.tap(code, true);
            self.tap(code, false);
            if shift {
                self.set_modifiers(held);
            }
            self.pump()?;
            abort.sleep(Duration::from_millis(4))?;
        }
        Ok(())
    }

    pub fn release_all(&mut self) -> Vec<String> {
        let held = self.held();
        for key in std::mem::take(&mut self.held_keys) {
            if let Some(code) = keys::evdev(&key) {
                self.tap(code, false);
            }
        }
        self.set_modifiers(0);
        // Also after the user moved the pointer somewhere else.
        if !self.held_buttons.is_empty() {
            self.take_back().ok();
        }
        for button in self.held_buttons.clone() {
            self.button(button, false).ok();
        }
        self.pump().ok();
        held
    }
}

impl Drop for Wayland {
    fn drop(&mut self) {
        self.release_all();
        for pointer in self.pointer.values() {
            pointer.destroy();
        }
        if let Some(keyboard) = &self.keyboard {
            keyboard.device.destroy();
        }
        self.connection.flush().ok();
    }
}

/// XKB codes of keys no desktop uses, lent to characters the US layout lacks.
const SPARE_KEYS: [u32; 24] = [
    191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 183, 184, 185, 186, 187, 188, 189,
    190, 120, 93, 97, 100,
];

fn keymap_text(extra: &[char]) -> String {
    let mut codes = String::new();
    let mut symbols = String::new();
    for (code, c) in SPARE_KEYS.iter().zip(extra) {
        codes.push_str(&format!("override <FF{code}> = {code};\n"));
        symbols.push_str(&format!(
            "override key <FF{code}> {{ type=\"ONE_LEVEL\", [ U{:04X} ] }};\n",
            *c as u32
        ));
    }
    format!(
        "xkb_keymap {{\n\
         xkb_keycodes {{ include \"evdev+aliases(qwerty)\"\n{codes}}};\n\
         xkb_types {{ include \"complete\" }};\n\
         xkb_compat {{ include \"complete\" }};\n\
         xkb_symbols {{ include \"pc+us+inet(evdev)\"\n{symbols}}};\n\
         }};\n"
    )
}

// ------------------------------------------------------------------ events

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut State,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        handle: &QueueHandle<State>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == "wl_output" => {
                let output = registry.bind(name, version.min(4), handle, name);
                state.outputs.insert(name, (output, OutputInfo::default()));
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.outputs.remove(&name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut State,
        _: &WlOutput,
        event: wl_output::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        let Some((_, info)) = state.outputs.get_mut(name) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => info.name = name,
            wl_output::Event::Geometry {
                transform: WEnum::Value(t),
                ..
            } => info.transform = Some(t),
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut State,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<State>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(c),
        } = event
            && c.contains(wl_seat::Capability::Keyboard)
            && state.keyboard.is_none()
        {
            state.keyboard = Some(seat.get_keyboard(handle, ()));
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        state: &mut State,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        if let wl_keyboard::Event::Keymap {
            format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd,
            size,
        } = event
        {
            let size = size as usize;
            let address = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    libc::PROT_READ,
                    libc::MAP_PRIVATE,
                    fd.as_raw_fd(),
                    0,
                )
            };
            if address != libc::MAP_FAILED {
                let bytes = unsafe { std::slice::from_raw_parts(address.cast::<u8>(), size) };
                let text = bytes.split(|b| *b == 0).next().unwrap_or_default();
                state.keymap = Some(String::from_utf8_lossy(text).into_owned());
                unsafe { libc::munmap(address, size) };
            }
        }
    }
}

impl Shot {
    fn offer(&mut self, format: WEnum<Format>, width: u32, height: u32, stride: u32) {
        if let WEnum::Value(format) = format
            && Picture::readable(format)
            && self.raw.is_none()
        {
            let (width, height, stride) = (width as usize, height as usize, stride as usize);
            self.raw = Some(Raw {
                format,
                width,
                height,
                stride,
                upside_down: false,
            });
        }
    }
}

macro_rules! shot_events {
    ($frame:ty, $module:ident) => {
        impl Dispatch<$frame, ()> for State {
            fn event(
                state: &mut State,
                _: &$frame,
                event: $module::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<State>,
            ) {
                let shot = &mut state.shot;
                match event {
                    $module::Event::Buffer {
                        format,
                        width,
                        height,
                        stride,
                    } => shot.offer(format, width, height, stride),
                    $module::Event::BufferDone => shot.offered = true,
                    $module::Event::Flags {
                        flags: WEnum::Value(flags),
                    } => shot.upside_down = flags.contains($module::Flags::YInvert),
                    $module::Event::Ready { .. } => shot.outcome = Some(true),
                    $module::Event::Failed => shot.outcome = Some(false),
                    _ => {}
                }
            }
        }
    };
}
shot_events!(ScreenFrame, screen_frame);
shot_events!(WindowFrame, window_frame);

impl Dispatch<WlBuffer, ()> for State {
    fn event(
        _: &mut State,
        _: &WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
    }
}
impl Dispatch<WlShm, ()> for State {
    fn event(
        _: &mut State,
        _: &WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
    }
}
impl Dispatch<WlShmPool, ()> for State {
    fn event(
        _: &mut State,
        _: &WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
    }
}
delegate_noop!(State: ScreenCapture);
delegate_noop!(State: WindowCapture);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    use super::*;
    use xkbcommon::xkb;

    #[test]
    fn the_made_up_keymap_types_every_character() {
        let extra: Vec<char> = "éß€日本語😀–ñøåÇ“”…×÷½¿¡µ§°ł".chars().collect();
        assert!(extra.len() <= SPARE_KEYS.len(), "{}", extra.len());
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let text = keymap_text(&extra);
        let keymap = xkb::Keymap::new_from_string(
            &context,
            text,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("valid keymap");
        let state = xkb::State::new(&keymap);
        for (code, c) in SPARE_KEYS.iter().zip(&extra) {
            assert_eq!(state.key_get_utf32((*code).into()), *c as u32, "{c}");
        }
        assert_eq!(
            state.key_get_utf8((keys::evdev("q").unwrap() + 8).into()),
            "q"
        );
    }
}
