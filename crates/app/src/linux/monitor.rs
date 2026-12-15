//! Watches the real keyboards and mice for Esc twice and for the user taking
//! over. It looks at event kinds only: which key was pressed is compared with
//! Esc and then forgotten, never stored, logged or sent.
//!
//! Freefall's own virtual pointer and keyboard live inside the compositor, so
//! they never show up here and everything seen is the user's.

use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use freefall_core::abort::{Abort, StopReason};
use freefall_core::takeover::{Decision, UserEvent, Watcher};

const IDLE: u8 = 0;
const WORKING: u8 = 1;
const DRIVING: u8 = 2;

#[derive(Clone)]
pub struct Monitor {
    phase: Arc<AtomicU8>,
    keyboards: Arc<AtomicUsize>,
    quit: Arc<AtomicBool>,
}

const EVENT_BYTES: usize = std::mem::size_of::<libc::input_event>();
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const KEY_ESC: u16 = 1;
const REL_WHEELS: [u16; 4] = [6, 8, 11, 12];
const FIRST_BUTTON: u16 = 0x100;
const LAST_BUTTON: u16 = 0x160;

fn classify(kind: u16, code: u16, value: i32) -> Option<UserEvent> {
    match (kind, value) {
        (EV_KEY, 1) if code == KEY_ESC => Some(UserEvent::Escape),
        (EV_KEY, 1) if (FIRST_BUTTON..LAST_BUTTON).contains(&code) => Some(UserEvent::Button),
        (EV_KEY, 1) => Some(UserEvent::Key),
        (EV_REL, _) if REL_WHEELS.contains(&code) => Some(UserEvent::Scroll),
        (EV_REL | EV_ABS, _) => Some(UserEvent::Move),
        _ => None,
    }
}

struct Device {
    path: PathBuf,
    file: File,
    keyboard: bool,
}

/// Does this device have an Esc key and letters?
fn is_keyboard(file: &File) -> bool {
    let mut keys = [0u8; 96];
    // EVIOCGBIT(EV_KEY, 96)
    let request = (2u64 << 30) | ((keys.len() as u64) << 16) | ((b'E' as u64) << 8) | 0x21;
    let ok = unsafe { libc::ioctl(file.as_raw_fd(), request as _, keys.as_mut_ptr()) } >= 0;
    let has = |code: usize| keys[code / 8] & (1 << (code % 8)) != 0;
    ok && has(KEY_ESC as usize) && has(30)
}

/// `FREEFALL_INPUT_DEVICES` names other files to watch (tests).
fn device_paths() -> Vec<PathBuf> {
    if let Some(list) = std::env::var_os("FREEFALL_INPUT_DEVICES") {
        return std::env::split_paths(&list).collect();
    }
    let entries = std::fs::read_dir("/dev/input").into_iter().flatten().flatten();
    entries.map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event"))).collect()
}

fn rescan(devices: &mut Vec<Device>) {
    for path in device_paths() {
        if devices.iter().any(|d| d.path == path) {
            continue;
        }
        let open = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(&path);
        if let Ok(file) = open {
            let keyboard = std::env::var_os("FREEFALL_INPUT_DEVICES").is_some() || is_keyboard(&file);
            devices.push(Device { path, file, keyboard });
        }
    }
}

impl Monitor {
    pub fn start(abort: Abort) -> Monitor {
        let monitor = Monitor {
            phase: Arc::new(AtomicU8::new(IDLE)),
            keyboards: Arc::new(AtomicUsize::new(0)),
            quit: Arc::new(AtomicBool::new(false)),
        };
        let mut devices = Vec::new();
        rescan(&mut devices);
        monitor.count(&devices);
        let shared = monitor.clone();
        std::thread::Builder::new()
            .name("input-monitor".into())
            .spawn(move || shared.run(devices, abort))
            .expect("start a thread");
        monitor
    }

    fn count(&self, devices: &[Device]) {
        self.keyboards.store(devices.iter().filter(|d| d.keyboard).count(), Ordering::SeqCst);
    }

    /// Can Esc twice be seen? Without it the agent may not act.
    pub fn works(&self) -> bool {
        self.keyboards.load(Ordering::SeqCst) > 0
    }

    pub fn idle(&self) {
        self.phase.store(IDLE, Ordering::SeqCst);
    }

    pub fn working(&self, driving: bool) {
        self.phase.store(if driving { DRIVING } else { WORKING }, Ordering::SeqCst);
    }

    pub fn stop(&self) {
        self.quit.store(true, Ordering::SeqCst);
    }

    fn run(&self, mut devices: Vec<Device>, abort: Abort) {
        let started = Instant::now();
        let mut scanned = Instant::now();
        let mut watcher = Watcher::default();
        while !self.quit.load(Ordering::SeqCst) {
            if scanned.elapsed() > Duration::from_secs(2) {
                rescan(&mut devices);
                self.count(&devices);
                scanned = Instant::now();
            }
            let poll = |d: &Device| libc::pollfd { fd: d.file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let mut polls: Vec<_> = devices.iter().map(poll).collect();
            unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, 1000) };
            let ready: Vec<bool> = polls.iter().map(|p| p.revents != 0).collect();
            let mut ready = ready.into_iter();
            let mut events = Vec::new();
            devices.retain_mut(|d| !ready.next().unwrap_or(false) || read_events(&mut d.file, &mut events));
            let t = started.elapsed().as_secs_f64();
            let phase = self.phase.load(Ordering::SeqCst);
            for event in events {
                match watcher.observe(event, t, phase == DRIVING) {
                    Decision::StopEverything if phase != IDLE => abort.trip(StopReason::Escape),
                    Decision::TakeOver => abort.trip(StopReason::UserInput),
                    _ => {}
                }
            }
        }
    }
}

/// False when the device is gone.
fn read_events(file: &mut File, out: &mut Vec<UserEvent>) -> bool {
    let mut buffer = [0u8; EVENT_BYTES * 64];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return false,
            Ok(n) => {
                for event in buffer[..n].chunks_exact(EVENT_BYTES) {
                    let tail = &event[EVENT_BYTES - 8..];
                    let kind = u16::from_ne_bytes([tail[0], tail[1]]);
                    let code = u16::from_ne_bytes([tail[2], tail[3]]);
                    let value = i32::from_ne_bytes([tail[4], tail[5], tail[6], tail[7]]);
                    out.extend(classify(kind, code, value));
                }
            }
            Err(e) => return e.kind() == std::io::ErrorKind::WouldBlock,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_events_into_kinds() {
        assert_eq!(classify(EV_KEY, KEY_ESC, 1), Some(UserEvent::Escape));
        assert_eq!(classify(EV_KEY, KEY_ESC, 0), None);
        assert_eq!(classify(EV_KEY, 30, 1), Some(UserEvent::Key));
        assert_eq!(classify(EV_KEY, 30, 2), None, "a held key repeats");
        assert_eq!(classify(EV_KEY, 0x110, 1), Some(UserEvent::Button));
        assert_eq!(classify(EV_REL, 0, 3), Some(UserEvent::Move));
        assert_eq!(classify(EV_REL, 8, 1), Some(UserEvent::Scroll));
        assert_eq!(classify(0, 0, 0), None);
    }
}
