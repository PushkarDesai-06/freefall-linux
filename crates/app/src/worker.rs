//! The thread that does the work. It owns the desktop, the brain and the
//! session, so the window never waits for any of them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use freefall_core::abort::{Abort, INTERRUPTED, StopReason};
use freefall_core::desktop::Desktop;
use freefall_core::privacy::Scope;
use freefall_core::protocol::Mode;
use freefall_core::session::{Config, Session, Update};
use freefall_core::transport::WsTransport;

use crate::brain::Brain;
use crate::linux::desktop::Linux;
use crate::linux::monitor::Monitor;

const WORKING_STEP: Duration = Duration::from_millis(20);
/// Often enough to answer the brain's keep-alive messages.
const IDLE_STEP: Duration = Duration::from_millis(500);
const OPEN_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub text: String,
    pub model: String,
    pub mode: Mode,
    /// The only app the agent may see and use.
    pub only_app: Option<String>,
    pub confirm_risky: bool,
    /// The user agreed to Drive mode using the mouse and keyboard.
    pub drive_consent: bool,
}

pub enum Request {
    /// Start the brain ahead of the first task.
    Warm {
        model: String,
    },
    ListApps,
    Run {
        task: Task,
        wait: Duration,
    },
    Answer {
        id: String,
        yes: bool,
    },
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Update(Update),
    Apps(Vec<String>),
    /// The task is over and the next one can start.
    Idle,
}

#[derive(Clone)]
pub struct Handle {
    requests: Sender<Request>,
    abort: Abort,
    busy: Arc<AtomicBool>,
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
        self.send(Request::Run { task, wait });
        true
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
    brain: Option<Brain>,
    session: Option<Live>,
    monitor: Option<Monitor>,
    /// Something broke, so the next task starts with fresh connections.
    trouble: bool,
}

pub fn start(emit: impl Fn(Event) + Send + 'static) -> (Handle, std::thread::JoinHandle<()>) {
    let (requests, inbox) = channel();
    let handle = Handle {
        requests,
        abort: Abort::default(),
        busy: Arc::default(),
    };
    let (abort, busy) = (handle.abort.clone(), handle.busy.clone());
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
                monitor: None,
                trouble: false,
            }
            .serve(inbox, &busy)
        });
    (handle, thread.expect("start a thread"))
}

impl Worker {
    fn serve(mut self, inbox: Receiver<Request>, busy: &AtomicBool) {
        // Firefox shows its buttons only if this was on when it started.
        self.desktop().ok();
        loop {
            match inbox.recv_timeout(IDLE_STEP) {
                Ok(Request::Warm { model }) => {
                    // A problem shows up again, with a message, on the first task.
                    self.use_brain(&model).ok();
                }
                Ok(Request::ListApps) => {
                    let apps = self.open_apps();
                    (self.emit)(Event::Apps(apps));
                }
                Ok(Request::Run { task, wait }) => {
                    std::thread::sleep(wait);
                    let quit = self.run(&task, &inbox);
                    self.monitor = None;
                    if std::mem::take(&mut self.trouble) {
                        self.session = None;
                        self.desktop = None;
                    }
                    busy.store(false, Ordering::SeqCst);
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
            if let Some(monitor) = &self.monitor {
                match &update {
                    Update::Ask { .. } => monitor.set_driving(false),
                    Update::AskOver { .. } => {
                        monitor.set_driving(self.session.as_ref().is_some_and(driving))
                    }
                    _ => {}
                }
            }
            (self.emit)(Event::Update(update));
        }
    }

    /// Runs one task to its end. True when the app is quitting.
    fn run(&mut self, task: &Task, inbox: &Receiver<Request>) -> bool {
        if let Err(e) = self.begin(task) {
            self.forward();
            self.fail(e);
            return false;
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
                Ok(Request::Answer { id, yes }) => {
                    let Some(session) = &mut self.session else {
                        return false;
                    };
                    if let Err(e) = session.answer(&id, yes) {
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
        let stopped = self.abort.reason().is_some() || error.starts_with(INTERRUPTED);
        let summary = if stopped {
            "Stopped".to_string()
        } else {
            error.clone()
        };
        if !stopped {
            self.trouble = true;
            (self.emit)(Event::Update(Update::Error(error)));
        }
        (self.emit)(Event::Update(Update::Finished { ok: false, summary }));
    }

    fn begin(&mut self, task: &Task) -> Result<(), String> {
        (self.emit)(Event::Update(Update::Status("Getting ready".into())));
        self.desktop()?;
        if matches!(task.mode, Mode::Background | Mode::Drive) {
            let monitor = Monitor::watch(self.abort.clone(), task.mode == Mode::Drive);
            if !monitor.works() {
                return Err("Freefall cannot see the Esc key, which is how you stop it. Add yourself to the \
                            \"input\" group and log in again: sudo usermod -aG input $USER"
                    .into());
            }
            self.monitor = Some(monitor);
        }
        self.use_brain(&task.model)?;
        let display = self.display()?;
        let scope = self.scope(task.only_app.as_deref(), display)?;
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
            self.session = Some(Session::open(
                cfg,
                brain.connect()?,
                desktop,
                self.abort.clone(),
                OPEN_LIMIT,
            )?);
        }
        let session = self.session.as_mut().ok_or("no session")?;
        session.look_at(display);
        session.ask(&task.text)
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

    fn use_brain(&mut self, model: &str) -> Result<(), String> {
        if self
            .brain
            .as_mut()
            .is_some_and(|b| b.model == model && b.alive())
        {
            return Ok(());
        }
        self.close_session();
        self.brain = None;
        self.brain = Some(Brain::start(model, &self.abort)?);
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

    fn scope(&mut self, only_app: Option<&str>, display: u32) -> Result<Scope, String> {
        let Some(name) = only_app else {
            return Ok(Scope::Screen { display });
        };
        let desktop = self.desktop()?;
        let active = desktop.active();
        let windows = desktop.windows();
        let mut of_app = windows.iter().filter(|w| w.app.eq_ignore_ascii_case(name));
        let window = of_app
            .clone()
            .find(|w| Some(w.id) == active)
            .or_else(|| of_app.next());
        let window = window.ok_or_else(|| format!("{name} is not open"))?;
        Ok(Scope::App {
            process: window.process,
            name: window.app.clone(),
        })
    }

    fn open_apps(&mut self) -> Vec<String> {
        let windows = self.desktop().map(|d| d.windows()).unwrap_or_default();
        let mut names: Vec<String> = windows
            .into_iter()
            .map(|w| w.app)
            .filter(|a| !a.is_empty())
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        names
    }
}

fn driving(session: &Live) -> bool {
    session.cfg.mode == Mode::Drive
}

/// Can a session opened for `have` run a task that wants `want`?
fn fits(have: &Config, want: &Config) -> bool {
    let same_scope = match (&have.scope, &want.scope) {
        (Scope::Screen { .. }, Scope::Screen { .. }) => true,
        (Scope::App { process: a, .. }, Scope::App { process: b, .. }) => a == b,
        _ => false,
    };
    same_scope
        && have.mode == want.mode
        && have.drive_consent == want.drive_consent
        && have.confirmations == want.confirmations
}
