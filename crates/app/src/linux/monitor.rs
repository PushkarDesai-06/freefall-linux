//! Watches the real keyboards and mice for Esc twice and for the user taking
//! over. It looks at event kinds only: which key was pressed is compared with
//! Esc and Tab and then forgotten, never stored, logged or sent. Only the
//! moments of the last Tab and of the last other key are kept, to tell whether
//! the user is typing.
//!
//! Freefall's own virtual pointer and keyboard live inside the compositor, so
//! they never show up here and everything seen is the user's. The devices are
//! open only while a task runs.

use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use freefall_core::abort::{Abort, StopReason};
use freefall_core::takeover::{Decision, UserEvent, Watcher};

pub struct Monitor {
    quit: Arc<AtomicBool>,
    hands: Hands,
    keyboards: usize,
}

/// The hand that pressed Enter or "Allow" may still be moving the mouse.
const HAND_OFF: Duration = Duration::from_millis(700);

/// Whose mouse and keyboard it is. The watcher and the desktop share this, so
/// the agent never acts while the watcher would overlook the user.
#[derive(Clone, Default)]
pub struct Hands(Arc<Mutex<Turn>>);

#[derive(Clone, Copy, Default)]
enum Turn {
    #[default]
    User,
    /// The agent is getting ready. Keys and clicks say that the user went on.
    Soon,
    /// The agent's, from this moment on.
    Agent(Instant),
}

impl Hands {
    /// The agent drives once the user's hand had time to leave.
    pub fn agent(&self) {
        *self.turn() = Turn::Agent(Instant::now() + HAND_OFF);
    }

    pub fn soon(&self) {
        *self.turn() = Turn::Soon;
    }

    pub fn user(&self) {
        *self.turn() = Turn::User;
    }

    fn turn(&self) -> MutexGuard<'_, Turn> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How long until the agent may act. None: not at all for now.
    pub fn wait(&self) -> Option<Duration> {
        match *self.turn() {
            Turn::Agent(at) => Some(at.saturating_duration_since(Instant::now())),
            Turn::User | Turn::Soon => None,
        }
    }

    /// Does this event count as taking over?
    fn watched(&self, event: UserEvent) -> bool {
        let drifting = matches!(event, UserEvent::Move | UserEvent::Scroll);
        match *self.turn() {
            Turn::User => false,
            Turn::Soon => !drifting,
            Turn::Agent(at) => !drifting || Instant::now() >= at,
        }
    }
}

/// When the user last used Tab, and when any other key. A key that is held
/// down repeats and counts until it is let go of.
#[derive(Clone, Default)]
pub struct Presses(Arc<Mutex<Pressed>>);

#[derive(Default)]
struct Pressed {
    tab: Option<Instant>,
    other: Option<Instant>,
    heard: Option<Box<dyn Fn() + Send>>,
}

impl Presses {
    fn note(&self, code: u16) {
        let mut pressed = self.lock();
        let last = match code {
            KEY_TAB => &mut pressed.tab,
            _ => &mut pressed.other,
        };
        *last = Some(Instant::now());
        if let Some(heard) = &pressed.heard {
            heard();
        }
    }

    /// `heard` runs on another thread each time.
    pub fn listen(&self, heard: impl Fn() + Send + 'static) {
        self.lock().heard = Some(Box::new(heard));
    }

    pub fn tab_within(&self, time: Duration) -> bool {
        self.lock().tab.is_some_and(|at| at.elapsed() < time)
    }

    pub fn other_within(&self, time: Duration) -> bool {
        self.lock().other.is_some_and(|at| at.elapsed() < time)
    }

    fn lock(&self) -> MutexGuard<'_, Pressed> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

const EVENT_BYTES: usize = std::mem::size_of::<libc::input_event>();
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const KEY_ESC: u16 = 1;
const KEY_TAB: u16 = 15;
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
    let entries = std::fs::read_dir("/dev/input")
        .into_iter()
        .flatten()
        .flatten();
    entries
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("event"))
        })
        .collect()
}

fn rescan(devices: &mut Vec<Device>) {
    for path in device_paths() {
        if devices.iter().any(|d| d.path == path) {
            continue;
        }
        let open = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path);
        if let Ok(file) = open {
            let keyboard =
                std::env::var_os("FREEFALL_INPUT_DEVICES").is_some() || is_keyboard(&file);
            devices.push(Device {
                path,
                file,
                keyboard,
            });
        }
    }
}

impl Monitor {
    /// Esc twice trips `abort` from here on. Other input does only while the
    /// agent drives, see `hands`.
    pub fn watch(abort: Abort, presses: Presses) -> Monitor {
        let mut devices = Vec::new();
        rescan(&mut devices);
        let keyboards = count_keyboards(&devices);
        let quit = Arc::new(AtomicBool::new(false));
        let hands = Hands::default();
        let (stop, drives) = (quit.clone(), hands.clone());
        std::thread::Builder::new()
            .name("input-monitor".into())
            .spawn(move || run(devices, abort, drives, presses, stop))
            .expect("start a thread");
        Monitor {
            quit,
            hands,
            keyboards,
        }
    }

    pub fn hands(&self) -> Hands {
        self.hands.clone()
    }

    /// Can Esc twice be seen? Without it the agent may not act.
    pub fn works(&self) -> bool {
        self.keyboards > 0
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::SeqCst);
    }
}

fn count_keyboards(devices: &[Device]) -> usize {
    devices.iter().filter(|d| d.keyboard).count()
}

fn run(
    mut devices: Vec<Device>,
    abort: Abort,
    hands: Hands,
    presses: Presses,
    quit: Arc<AtomicBool>,
) {
    let started = Instant::now();
    let mut scanned = Instant::now();
    let mut watcher = Watcher::default();
    let mut could_stop = count_keyboards(&devices) > 0;
    while !quit.load(Ordering::SeqCst) {
        if scanned.elapsed() > Duration::from_secs(2) {
            rescan(&mut devices);
            scanned = Instant::now();
        }
        let poll = |d: &Device| libc::pollfd {
            fd: d.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let mut polls: Vec<_> = devices.iter().map(poll).collect();
        unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, 200) };
        let mut ready = polls.iter().map(|p| p.revents != 0);
        let mut events = Vec::new();
        devices.retain_mut(|d| {
            !ready.next().unwrap_or(false) || read_events(&mut d.file, &mut events, &presses)
        });
        let t = started.elapsed().as_secs_f64();
        for event in events {
            match watcher.observe(event, t, hands.watched(event)) {
                Decision::StopEverything => abort.trip(StopReason::Escape),
                Decision::TakeOver => abort.trip(StopReason::UserInput),
                Decision::Ignore => {}
            }
        }
        if count_keyboards(&devices) == 0 {
            rescan(&mut devices);
        }
        let can_stop = count_keyboards(&devices) > 0;
        if could_stop && !can_stop {
            // The last keyboard was unplugged, and Esc with it.
            abort.trip(StopReason::Escape);
        }
        could_stop = can_stop;
    }
}

/// False when the device is gone.
fn read_events(file: &mut File, out: &mut Vec<UserEvent>, presses: &Presses) -> bool {
    let mut buffer = [0u8; EVENT_BYTES * 64];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return false,
            Ok(n) => {
                for event in buffer[..n].as_chunks::<EVENT_BYTES>().0 {
                    let tail = &event[EVENT_BYTES - 8..];
                    let kind = u16::from_ne_bytes([tail[0], tail[1]]);
                    let code = u16::from_ne_bytes([tail[2], tail[3]]);
                    let value = i32::from_ne_bytes([tail[4], tail[5], tail[6], tail[7]]);
                    if kind == EV_KEY && !(FIRST_BUTTON..LAST_BUTTON).contains(&code) {
                        presses.note(code);
                    }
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
    fn a_hand_leaving_the_mouse_is_no_takeover() {
        let hands = Hands::default();
        assert!(hands.wait().is_none() && !hands.watched(UserEvent::Key));
        hands.soon();
        assert!(hands.wait().is_none() && !hands.watched(UserEvent::Move));
        assert!(hands.watched(UserEvent::Key));
        hands.agent();
        assert!(!hands.watched(UserEvent::Move) && !hands.watched(UserEvent::Scroll));
        assert!(hands.watched(UserEvent::Key) && hands.watched(UserEvent::Button));
        std::thread::sleep(HAND_OFF);
        assert_eq!(hands.wait(), Some(Duration::ZERO));
        assert!(hands.watched(UserEvent::Move));
        hands.user();
        assert!(!hands.watched(UserEvent::Button));
    }

    #[test]
    fn tab_is_told_from_the_other_keys() {
        let presses = Presses::default();
        let long = Duration::from_secs(60);
        let (heard, hears) = std::sync::mpsc::channel();
        presses.listen(move || heard.send(()).unwrap());
        assert!(!presses.tab_within(long) && !presses.other_within(long));
        presses.note(KEY_TAB);
        assert!(presses.tab_within(long) && !presses.other_within(long));
        std::thread::sleep(Duration::from_millis(30));
        presses.note(KEY_ESC);
        assert!(presses.tab_within(long) && presses.other_within(long));
        assert!(!presses.tab_within(Duration::from_millis(20)));
        assert_eq!(hears.try_iter().count(), 2);
    }

    #[test]
    fn a_key_held_down_is_typing_until_it_is_let_go_of() {
        let path = std::env::temp_dir().join(format!("freefall-keys-{}", std::process::id()));
        let uses = |code: u16, value: i32| {
            let mut event = vec![0u8; EVENT_BYTES - 8];
            event.extend(EV_KEY.to_ne_bytes());
            event.extend(code.to_ne_bytes());
            event.extend(value.to_ne_bytes());
            std::fs::write(&path, event).unwrap();
            let (presses, mut events) = (Presses::default(), Vec::new());
            read_events(&mut File::open(&path).unwrap(), &mut events, &presses);
            let long = Duration::from_secs(60);
            (
                presses.tab_within(long),
                presses.other_within(long),
                events.len(),
            )
        };
        let backspace = 14;
        assert_eq!(uses(backspace, 1), (false, true, 1));
        assert_eq!(uses(backspace, 2), (false, true, 0), "repeats");
        assert_eq!(uses(backspace, 0), (false, true, 0), "let go of");
        assert_eq!(uses(KEY_TAB, 1), (true, false, 1));
        assert_eq!(uses(FIRST_BUTTON + 0x10, 1), (false, false, 1), "a click");
        std::fs::remove_file(&path).unwrap();
    }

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
