//! The thread that does the work. It owns the desktop, the brain and the
//! session, so the window never waits for any of them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use freefall_core::abort::{Abort, INTERRUPTED, StopReason};
use freefall_core::desktop::{Desktop, Process, Window, WindowId};
use freefall_core::privacy::Scope;
use freefall_core::protocol::{Exchange, Mode};
use freefall_core::session::{Config, Session, Update};
use freefall_core::transport::WsTransport;
use freefall_core::words;

use crate::brain::Brain;
use crate::linux::desktop::Linux;
use crate::linux::monitor::{Monitor, Presses};

const WORKING_STEP: Duration = Duration::from_millis(20);
/// Often enough to answer the brain's keep-alive messages.
const IDLE_STEP: Duration = Duration::from_millis(500);
const OPEN_LIMIT: Duration = Duration::from_secs(20);

/// One running app, as offered in the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenApp {
    pub process: Process,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OnlyApp {
    Current(Option<(WindowId, Process)>),
    Picked(OpenApp),
    /// Typed by the user: an app's name or a window's title.
    Named(String),
}

impl OnlyApp {
    pub fn name(&self) -> &str {
        match self {
            OnlyApp::Current(_) => "the active window",
            OnlyApp::Picked(app) => &app.name,
            OnlyApp::Named(name) => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub text: String,
    pub resume_pointer: bool,
    /// What was asked and answered before.
    pub conversation: Vec<Exchange>,
    pub model: String,
    /// Codex fast mode. None: as in the user's Codex settings.
    pub fast: Option<bool>,
    pub mode: Mode,
    /// The only app the agent may see and use.
    pub only_app: Option<OnlyApp>,
    pub confirm_risky: bool,
    /// The user agreed to Drive mode using the mouse and keyboard.
    pub drive_consent: bool,
}

impl Task {
    fn may_launch(&self) -> bool {
        matches!(self.only_app, Some(OnlyApp::Current(_)))
            && !self.model.starts_with("fake:")
            && (self.mode == Mode::Background || (self.mode == Mode::Drive && self.drive_consent))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Permission {
    No,
    Once,
    UntilLastStep,
}

pub enum Request {
    /// Start the brain ahead of the first task.
    Warm {
        model: String,
        fast: Option<bool>,
    },
    ListApps,
    Run {
        task: Task,
        wait: Duration,
        monitor: Monitor,
    },
    Answer {
        id: String,
        reply: Permission,
    },
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Update(Update),
    Apps(Vec<OpenApp>, Option<Window>),
    /// The task is over. Answer with `Handle::done`.
    Idle,
}

#[derive(Clone)]
pub struct Handle {
    requests: Sender<Request>,
    abort: Abort,
    busy: Arc<AtomicBool>,
    presses: Presses,
}

impl Handle {
    pub fn send(&self, request: Request) {
        self.requests.send(request).ok();
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// False when a task is still running.
    /// `wait` first, for the panel to get out of the way.
    pub fn run_after(&self, task: Task, wait: Duration) -> bool {
        if self.busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.abort.clear();
        // Before anything else, so that Esc works from the first moment on.
        let monitor = Monitor::watch(self.abort.clone(), self.presses.clone());
        if task.mode == Mode::Drive {
            monitor.hands().soon();
        }
        self.send(Request::Run {
            task,
            wait,
            monitor,
        });
        true
    }

    /// The user's own keys, as seen while a task runs.
    pub fn presses(&self) -> &Presses {
        &self.presses
    }

    /// The window showed how the task ended, and the next one may start.
    pub fn done(&self) {
        self.busy.store(false, Ordering::SeqCst);
    }

    /// Stops input at once, also in the middle of a step.
    pub fn stop(&self) {
        self.abort.trip(StopReason::Escape);
    }
}

type Live = Session<WsTransport, Linux>;

struct Worker {
    abort: Abort,
    emit: Box<dyn Fn(Event) + Send>,
    /// Here while no session has it.
    desktop: Option<Linux>,
    /// Dropped before the brain, which waits for it to hang up.
    session: Option<Live>,
    brain: Option<Brain>,
    /// Something broke, so the next task starts with fresh connections.
    trouble: bool,
}

pub fn start(emit: impl Fn(Event) + Send + 'static) -> (Handle, std::thread::JoinHandle<()>) {
    let (requests, inbox) = channel();
    let handle = Handle {
        requests,
        abort: Abort::default(),
        busy: Arc::default(),
        presses: Presses::default(),
    };
    let abort = handle.abort.clone();
    let thread = std::thread::Builder::new()
        .name("worker".into())
        .spawn(move || {
            let emit = Box::new(emit);
            Worker {
                abort,
                emit,
                desktop: None,
                brain: None,
                session: None,
                trouble: false,
            }
            .serve(inbox)
        });
    (handle, thread.expect("start a thread"))
}

impl Worker {
    fn serve(mut self, inbox: Receiver<Request>) {
        // Firefox shows its buttons only if this was on when it started.
        self.desktop().ok();
        loop {
            match inbox.recv_timeout(IDLE_STEP) {
                Ok(Request::Warm { model, fast }) => {
                    // A problem shows up again, with a message, on the first task.
                    self.use_brain(&model, fast).ok();
                }
                Ok(Request::ListApps) => {
                    let (apps, current) = self.open_apps();
                    (self.emit)(Event::Apps(apps, current));
                }
                Ok(Request::Run {
                    task,
                    wait,
                    monitor,
                }) => {
                    self.abort.sleep(wait).ok();
                    let quit = self.run(&task, &monitor, &inbox);
                    drop(monitor);
                    if let Ok(desktop) = self.desktop() {
                        desktop.release_all();
                        desktop.drive(None);
                    }
                    if std::mem::take(&mut self.trouble) {
                        self.session = None;
                        self.desktop = None;
                    }
                    (self.emit)(Event::Idle);
                    if quit {
                        return;
                    }
                }
                Ok(Request::Answer { .. }) => {}
                Ok(Request::Quit) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => self.keep_alive(),
            }
        }
    }

    fn keep_alive(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        if session.step(Duration::from_millis(1)).is_err() {
            self.close_session();
        }
        self.forward();
    }

    fn close_session(&mut self) {
        if let Some(session) = self.session.take() {
            self.desktop = Some(session.into_desktop());
        }
    }

    fn forward(&mut self) {
        let updates = self
            .session
            .as_mut()
            .map(|s| s.take_updates())
            .unwrap_or_default();
        for update in updates {
            self.trouble |= matches!(update, Update::Error(_));
            (self.emit)(Event::Update(update));
        }
    }

    /// Runs one task to its end. True when the app is quitting.
    fn run(&mut self, task: &Task, monitor: &Monitor, inbox: &Receiver<Request>) -> bool {
        match self.begin(task, monitor) {
            Ok(Some(summary)) => {
                (self.emit)(Event::Update(Update::Finished { ok: true, summary }));
                return false;
            }
            Ok(None) => {}
            Err(e) => {
                self.forward();
                self.fail(e);
                return false;
            }
        }
        loop {
            let Some(session) = &mut self.session else {
                return false;
            };
            let stepped = session.step(WORKING_STEP);
            let running = session.running();
            self.forward();
            if let Err(e) = stepped {
                self.close_session();
                // Everything after this would fail too.
                self.brain = None;
                if running {
                    self.fail(format!("lost the brain: {e}"));
                }
                return false;
            }
            if !running {
                return false;
            }
            match inbox.try_recv() {
                Ok(Request::Answer { id, reply }) => {
                    let Some(session) = &mut self.session else {
                        return false;
                    };
                    let taken = match reply {
                        Permission::UntilLastStep => session.allow_all(&id),
                        reply => session.answer(&id, reply == Permission::Once),
                    };
                    if let Err(e) = taken {
                        (self.emit)(Event::Update(Update::Error(e)));
                    }
                }
                Ok(Request::Quit) => {
                    self.abort.trip(StopReason::Escape);
                    if let Some(session) = &mut self.session {
                        session.stop(StopReason::Escape).ok();
                    }
                    return true;
                }
                _ => {}
            }
        }
    }

    fn fail(&mut self, error: String) {
        let stopped = match self.abort.reason() {
            Some(reason) => reason != StopReason::BrainLost,
            None => error.starts_with(INTERRUPTED),
        };
        let error = if !stopped && error.starts_with(INTERRUPTED) {
            "the brain stopped unexpectedly, try again".into()
        } else {
            error
        };
        let summary = match self.abort.reason() {
            Some(StopReason::UserInput) => words::TAKEN_OVER.into(),
            _ if stopped => words::STOPPED.into(),
            _ => error.clone(),
        };
        if !stopped {
            self.trouble = true;
            (self.emit)(Event::Update(Update::Error(error)));
        }
        (self.emit)(Event::Update(Update::Finished { ok: false, summary }));
    }

    /// A direct launch can finish locally, before the first frame or planner call.
    fn begin(&mut self, task: &Task, monitor: &Monitor) -> Result<Option<String>, String> {
        (self.emit)(Event::Update(Update::Status("Getting ready".into())));
        self.abort.check()?;
        if matches!(task.mode, Mode::Background | Mode::Drive) && !monitor.works() {
            return Err(
                "Freefall cannot see the Esc key, which is how you stop it. Add yourself to the \
                        \"input\" group and log in again: sudo usermod -aG input $USER"
                    .into(),
            );
        }
        if matches!(task.mode, Mode::Background | Mode::Drive) && task.model == "fake:demo" {
            return Err("The Demo only plans. Pick Dry run, or a real model.".into());
        }
        let drives = task.mode == Mode::Drive;
        let launch = if task.may_launch() {
            self.desktop()?.requested_app(&task.text)
        } else {
            None
        };
        let (display, scope, instruction) = if let Some(launch) = launch {
            let name = launch.app.name.clone();
            (self.emit)(Event::Update(Update::Status(format!("Opening {name}"))));
            let desktop = self.desktop()?;
            if drives {
                desktop.drive(Some(monitor.hands()));
                desktop.wait_for_turn()?;
            }
            let w = desktop.open_app(launch.app, drives)?;
            self.abort.check()?;
            let Some(next) = launch.then else {
                let summary = if drives {
                    format!("Opened {name}.")
                } else {
                    format!(
                        "{name} is open on workspace {} in Background mode.",
                        w.workspace
                    )
                };
                return Ok(Some(summary));
            };
            // Bind the remainder to the verified window, never the old app or the full desktop.
            (
                w.display,
                Scope::Window {
                    process: w.process,
                    name,
                    id: w.id,
                },
                next,
            )
        } else {
            let display = self.display()?;
            let scope = self.scope(task.only_app.as_ref(), display)?;
            (display, scope, task.text.clone())
        };
        self.use_brain(&task.model, task.fast)?;
        self.abort.check()?;
        let cfg = Config {
            client: format!("freefall-linux/{}", env!("CARGO_PKG_VERSION")),
            mode: task.mode,
            scope,
            drive_consent: task.drive_consent,
            confirmations: task.confirm_risky,
        };
        if !self.session.as_ref().is_some_and(|s| fits(&s.cfg, &cfg)) {
            self.close_session();
            let desktop = self.desktop.take().ok_or("no desktop")?;
            let brain = self.brain.as_ref().ok_or("no brain")?;
            let session = Session::open(
                cfg,
                brain.connect(&self.abort)?,
                desktop,
                self.abort.clone(),
                OPEN_LIMIT,
            )?;
            if let Err(e) = brain.check(&session.works_with) {
                self.desktop = Some(session.into_desktop());
                return Err(e);
            }
            self.session = Some(session);
        }
        let session = self.session.as_mut().ok_or("no session")?;
        if !task.resume_pointer {
            session.forget_pointer();
        }
        session.desktop.drive(drives.then(|| monitor.hands()));
        session.look_at(display);
        session.go_on(&instruction, &task.conversation)?;
        Ok(None)
    }

    fn desktop(&mut self) -> Result<&mut Linux, String> {
        if let Some(session) = &mut self.session {
            return Ok(&mut session.desktop);
        }
        if self.desktop.is_none() {
            self.desktop = Some(Linux::connect(self.abort.clone())?);
        }
        self.desktop.as_mut().ok_or_else(|| "no desktop".into())
    }

    fn use_brain(&mut self, model: &str, fast: Option<bool>) -> Result<(), String> {
        if self
            .brain
            .as_mut()
            .is_some_and(|b| b.model == model && b.fast == fast && b.alive())
        {
            return Ok(());
        }
        self.close_session();
        self.brain = None;
        self.brain = Some(Brain::start(model, fast, &self.abort)?);
        Ok(())
    }

    /// The display the pointer is on.
    fn display(&mut self) -> Result<u32, String> {
        let desktop = self.desktop()?;
        let displays = desktop.displays();
        let under = desktop.pointer().and_then(|(x, y)| {
            let holds = |start: f64, length: f64, at: f64| (start..start + length).contains(&at);
            displays
                .iter()
                .find(|d| holds(d.origin[0], d.width_pt, x) && holds(d.origin[1], d.height_pt, y))
        });
        under
            .or(displays.first())
            .map(|d| d.id)
            .ok_or_else(|| "there is no display".into())
    }

    fn scope(&mut self, only_app: Option<&OnlyApp>, display: u32) -> Result<Scope, String> {
        let app = match only_app {
            None => return Ok(Scope::Screen { display }),
            Some(OnlyApp::Current(expected)) => {
                let id = crate::linux::hypr::Hypr::connect()?
                    .current()
                    .ok_or("Focus a window and try again. No screen was shared.")?;
                let window = self
                    .desktop()?
                    .windows()
                    .into_iter()
                    .find(|w| w.id == id && w.visible)
                    .ok_or("The active window is gone. No screen was shared.")?;
                if expected.is_some_and(|seen| seen != (window.id, window.process)) {
                    return Err("Focus changed. Check the active window and try again. No screen was shared.".into());
                }
                return Ok(Scope::Window {
                    process: window.process,
                    name: window.app,
                    id,
                });
            }
            Some(OnlyApp::Picked(app)) => {
                if !self.desktop()?.running(app.process) {
                    return Err(format!("{} was closed. Pick it again.", app.name));
                }
                app.clone()
            }
            Some(OnlyApp::Named(name)) => the_one(&self.desktop()?.windows(), name)?,
        };
        Ok(Scope::App {
            process: app.process,
            name: app.name,
        })
    }

    fn open_apps(&mut self) -> (Vec<OpenApp>, Option<Window>) {
        let windows = self.desktop().map(|d| d.windows()).unwrap_or_default();
        let current = crate::linux::hypr::Hypr::connect()
            .ok()
            .and_then(|h| h.current())
            .and_then(|id| windows.iter().find(|w| w.id == id && w.visible).cloned());
        (tell_apart(&windows), current)
    }
}

/// The one app that `name`, or a window title, stands for.
fn the_one(windows: &[Window], name: &str) -> Result<OpenApp, String> {
    let find = |of: fn(&Window) -> &str| {
        let mut found: Vec<&Window> = Vec::new();
        for window in windows {
            let known = found.iter().any(|w| w.process == window.process);
            if !known && of(window).eq_ignore_ascii_case(name) {
                found.push(window);
            }
        }
        found
    };
    let mut found = find(|w| &w.app);
    if found.is_empty() {
        found = find(|w| &w.title);
    }
    match found[..] {
        [] => Err(format!("{name} is not open")),
        [window] => Ok(OpenApp {
            process: window.process,
            name: window.app.clone(),
        }),
        _ => {
            let titles: Vec<String> = found.iter().map(|w| format!("“{}”", w.title)).collect();
            Err(format!(
                "{name} is open more than once. Name one by its window title: {}",
                titles.join(", ")
            ))
        }
    }
}

/// Every app with a window. Several with one name also get a window title.
fn tell_apart(windows: &[Window]) -> Vec<OpenApp> {
    let mut first: Vec<&Window> = Vec::new();
    for window in windows.iter().filter(|w| !w.app.is_empty()) {
        if first.iter().all(|w| w.process != window.process) {
            first.push(window);
        }
    }
    let label = |window: &Window| {
        let same = first.iter().filter(|w| w.app == window.app).count();
        if same > 1 {
            format!("{} ({})", window.app, words::short(&window.title))
        } else {
            window.app.clone()
        }
    };
    let mut apps: Vec<OpenApp> = first
        .iter()
        .map(|window| OpenApp {
            process: window.process,
            name: label(window),
        })
        .collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// Can a session opened for `have` run a task that wants `want`?
fn fits(have: &Config, want: &Config) -> bool {
    let same_scope = match (&have.scope, &want.scope) {
        (Scope::Screen { .. }, Scope::Screen { .. }) => true,
        (Scope::Window { .. }, Scope::Window { .. }) => have.scope == want.scope,
        (Scope::App { process: a, .. }, Scope::App { process: b, .. }) => a == b,
        _ => false,
    };
    same_scope
        && have.mode == want.mode
        && have.drive_consent == want.drive_consent
        && have.confirmations == want.confirmations
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_core::desktop::{Rect, WindowId};

    fn window(id: u64, pid: u32, app: &str, title: &str) -> Window {
        Window {
            id: WindowId(id),
            process: Process { pid, started: 1 },
            app: app.into(),
            title: title.into(),
            rect: Rect::default(),
            display: 0,
            visible: true,
            workspace: 1,
        }
    }

    #[test]
    fn launch_never_overrides_a_picked_app_or_nonacting_mode() {
        let mut task = Task {
            resume_pointer: false,
            text: "Open Blender".into(),
            conversation: vec![],
            model: "codex:".into(),
            fast: None,
            mode: Mode::Background,
            only_app: Some(OnlyApp::Current(None)),
            confirm_risky: true,
            drive_consent: false,
        };
        assert!(task.may_launch());
        for mode in [Mode::DryRun, Mode::Guide, Mode::Drive] {
            task.mode = mode;
            assert!(!task.may_launch());
        }
        task.drive_consent = true;
        assert!(task.may_launch());
        task.only_app = Some(OnlyApp::Named("Foot".into()));
        assert!(!task.may_launch());
        task.only_app = Some(OnlyApp::Current(None));
        task.model = "fake:demo".into();
        assert!(!task.may_launch());
    }

    #[test]
    fn apps_of_one_name_are_told_apart() {
        let windows = [
            window(1, 10, "Foot", "notes"),
            window(2, 11, "Foot", "server"),
            window(3, 12, "Mail", "Inbox"),
            window(4, 12, "Mail", "Draft"),
        ];
        let names: Vec<String> = tell_apart(&windows).into_iter().map(|a| a.name).collect();
        assert_eq!(names, ["Foot (notes)", "Foot (server)", "Mail"]);
        assert_eq!(the_one(&windows, "mail").unwrap().process.pid, 12);
        assert_eq!(the_one(&windows, "server").unwrap().process.pid, 11);
        assert!(the_one(&windows, "foot").unwrap_err().contains("“server”"));
        assert!(the_one(&windows, "Maps").unwrap_err().contains("not open"));
    }
}
