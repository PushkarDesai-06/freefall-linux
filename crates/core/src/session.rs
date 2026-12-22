//! One session with the brain: frames and element tables go up, command lines
//! come down and run under the chosen mode.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::abort::{Abort, INTERRUPTED, StopReason};
use crate::desktop::{
    Desktop, Element, ElementAction, Guard, Handle, LetGo, Process, Rect, Spot, Window, WindowId,
};
use crate::lines::{self, Line, Shape, WorkspaceAt};
use crate::media;
use crate::plan::{self, Mapping};
use crate::privacy::{self, Scope, Table};
use crate::protocol::*;
use crate::risk;
use crate::transport::{Incoming, Transport};
use crate::words;
use crate::workspaces::{self, Layout};

#[derive(Debug, Clone)]
pub struct Config {
    pub client: String,
    pub mode: Mode,
    pub scope: Scope,
    pub drive_consent: bool,
    pub confirmations: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ink {
    Point { x: f64, y: f64, label: String },
    Circle { x: f64, y: f64, r: f64 },
    Arrow { x1: f64, y1: f64, x2: f64, y2: f64 },
    Highlight(Rect),
    Clear,
}

/// What the window on screen should show.
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Status(String),
    Say(String),
    Note(String),
    /// `target`: the name of the button or field it was aimed at, when known.
    Step {
        line: String,
        target: Option<String>,
        result: Result<String, String>,
    },
    Ask {
        id: String,
        /// What the step is for, in the model's words.
        purpose: Option<String>,
        /// What the step does, in ours.
        question: String,
        seconds: f64,
        /// It sends, submits or deletes. Only a yes to this very step counts.
        last_step: bool,
    },
    AskOver {
        id: String,
    },
    Ink(Ink),
    /// Where the agent is acting, in desktop points.
    /// It must be gone by `until`: pictures of the screen are taken after that.
    Agent {
        x: f64,
        y: f64,
        until: Instant,
    },
    /// The agent wants something that the panel covers, in desktop points.
    InTheWay {
        x: f64,
        y: f64,
    },
    Error(String),
    Finished {
        ok: bool,
        summary: String,
    },
}

const KEEP_FRAMES: usize = 4096;
const KEEP_TABLES: usize = 16;
const FRAME_EVERY: Duration = Duration::from_millis(250);
const FRAME_AFTER_STEP: Duration = Duration::from_millis(120);
/// How long the marker of a background click shows.
pub const MARKER: Duration = Duration::from_millis(260);
const HEARTBEAT: Duration = Duration::from_millis(900);
const TABLE_EVERY: Duration = Duration::from_millis(700);
const CAPTURE_PATIENCE: Duration = Duration::from_secs(6);
/// For the panel to leave before the next picture is taken.
const STEP_ASIDE: Duration = Duration::from_millis(250);
/// Shorter than the 30 s the brain waits for a command.
const LOCAL_ASK: Duration = Duration::from_secs(25);

enum Pending {
    Wait {
        id: String,
        until: Instant,
    },
    Ask {
        id: String,
        command: Box<WireCommand>,
        about: Seen,
        until: Instant,
        last_step: bool,
    },
}

/// What the user was asked about, and said yes to. None: nothing known.
type Approval = Option<Seen>;

#[derive(Debug, Clone, PartialEq)]
struct Seen {
    window: WindowId,
    handle: Handle,
    role: &'static str,
    name: String,
    description: String,
}

impl Seen {
    fn of(window: &Window, element: &Element) -> Seen {
        Seen {
            window: window.id,
            handle: element.handle.clone(),
            role: element.role,
            name: element.name.clone(),
            description: element.description.clone(),
        }
    }

    /// Something is there, but the app would not say what.
    fn unreadable(window: &Window) -> Seen {
        Seen::of(window, &Element::default())
    }

    /// One more window joins the user's on a workspace. The handle names
    /// each window there, so a yes to these windows is not a yes to others
    /// of the same apps.
    fn joining(window: &Window, workspace: i64, there: &[&Window]) -> Seen {
        let mut occupants: Vec<String> = there
            .iter()
            .map(|w| format!("{:x}/{}/{}", w.id.0, w.process.pid, w.process.started))
            .collect();
        occupants.sort_unstable();
        let name = format!(
            "move {} to workspace {workspace}, where {} already {}",
            words::in_one_line(&window.app),
            words::in_one_line(&workspaces::apps(there)),
            if there.len() == 1 { "is" } else { "are" },
        );
        Seen {
            window: window.id,
            handle: Handle(format!("workspace {workspace}: {}", occupants.join(" "))),
            role: "workspace",
            name,
            description: String::new(),
        }
    }

    fn question(&self) -> String {
        if self.role == "workspace" {
            return self.name.clone();
        }
        let name = words::in_one_line(&self.name);
        let description = words::in_one_line(&self.description);
        match (name.is_empty(), description.is_empty()) {
            (true, true) => "click something without a name".into(),
            (true, false) => format!("press “{description}”"),
            (false, false) if description != name => format!("press “{name}” ({description})"),
            _ => format!("press “{name}”"),
        }
    }
}

/// A question of the brain's that the user has not answered yet.
struct OpenAsk {
    id: String,
    last_step: bool,
    command: Option<String>,
    about: Approval,
}

/// A question of the brain's, with what the app knows about the step.
struct Asked {
    question: String,
    about: Approval,
    harmless: bool,
    last_step: bool,
}

enum Outcome {
    Done(Value),
    Later(Pending),
}

fn via(how: &str) -> Outcome {
    Outcome::Done(json!({ "via": how }))
}

pub struct Session<T: Transport, D: Desktop> {
    pub cfg: Config,
    pub desktop: D,
    transport: T,
    abort: Abort,
    started: Instant,
    serial: u64,
    session: Option<String>,
    /// The model and the checker the brain says it works with.
    pub works_with: (String, String),
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    last_jpeg: Vec<u8>,
    last_sent: Option<Instant>,
    next_capture: Instant,
    /// The agent's marker is on screen until then: no pictures of it.
    quiet_until: Instant,
    capture_failing: Option<(Instant, String)>,
    tables: VecDeque<Table>,
    table_serial: u32,
    last_table: Option<Instant>,
    last_state: Option<ClientState>,
    /// The independent pointer is valid only for the same window and layout.
    background_pointer: Option<(Point, WindowId, Process, Rect, i64)>,
    running: bool,
    /// Stopped, and the brain has not said so yet: its commands are old.
    settling: bool,
    task: Option<Value>,
    outcome: Option<(bool, String)>,
    /// The window keys go to in Background mode.
    aim: Option<(WindowId, Process)>,
    /// What the agent itself gave the focus, and whether Tab moved it since.
    focus: Option<(WindowId, Handle)>,
    tabbed: bool,
    opened: Option<(WindowId, String)>,
    queue: VecDeque<WireCommand>,
    pending: Option<Pending>,
    open_asks: Vec<OpenAsk>,
    approved: HashMap<String, Approval>,
    /// The user wants to be asked about final steps only in this task.
    all_allowed: bool,
    /// What the last step had to let go of because it failed.
    released: Vec<String>,
    /// What was held when a step had to ask first, by the step's id.
    put_down: HashMap<String, Vec<String>>,
    last_error: Option<String>,
    updates: Vec<Update>,
}

impl<T: Transport, D: Desktop> Session<T, D> {
    /// Send `session.create` and wait for the brain to accept it.
    pub fn open(
        cfg: Config,
        transport: T,
        desktop: D,
        abort: Abort,
        timeout: Duration,
    ) -> Result<Self, String> {
        let now = Instant::now();
        let mut s = Session {
            cfg,
            desktop,
            transport,
            abort,
            started: now,
            serial: 0,
            session: None,
            works_with: Default::default(),
            seq: 0,
            frames: VecDeque::new(),
            last_jpeg: Vec::new(),
            last_sent: None,
            next_capture: now,
            quiet_until: now,
            capture_failing: None,
            tables: VecDeque::new(),
            table_serial: 0,
            last_table: None,
            last_state: None,
            background_pointer: None,
            running: false,
            settling: false,
            task: None,
            outcome: None,
            aim: None,
            focus: None,
            tabbed: false,
            opened: None,
            queue: VecDeque::new(),
            pending: None,
            open_asks: Vec::new(),
            approved: HashMap::new(),
            all_allowed: false,
            released: Vec::new(),
            put_down: HashMap::new(),
            last_error: None,
            updates: Vec::new(),
        };
        if s.cfg.mode == Mode::Drive && !s.cfg.drive_consent {
            return Err("Drive mode needs your permission first".into());
        }
        let target_app = s.cfg.scope.app().map(|(_, name)| name.to_string());
        let mut displays = s.desktop.displays();
        if let Scope::Screen { display } = s.cfg.scope {
            // The brain takes the first one as the display it sees.
            displays.sort_by_key(|d| d.id != display);
        }
        let create = SessionCreate {
            client: s.cfg.client.clone(),
            displays,
            modes: vec![s.cfg.mode],
            mode: s.cfg.mode,
            input_backend: s.desktop.name().into(),
            capabilities: target_app
                .iter()
                .map(|_| AX_ELEMENTS_CAPABILITY.to_string())
                .collect(),
            capture: if target_app.is_some() {
                "app"
            } else {
                "screen"
            },
            target_app,
            drive_consent: s.cfg.drive_consent,
            confirmations: s.cfg.confirmations,
        };
        s.send(ev::SESSION_CREATE, &create)?;
        let deadline = now + timeout;
        while s.session.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the brain did not answer".into());
            }
            s.receive(left)?;
        }
        Ok(s)
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn take_updates(&mut self) -> Vec<Update> {
        std::mem::take(&mut self.updates)
    }

    pub fn into_desktop(mut self) -> D {
        self.desktop.release_all();
        self.desktop
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.serial += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.serial, data);
        self.transport.send_text(text)
    }

    // ------------------------------------------------------------- requests

    /// The display to look at from the next request on.
    pub fn look_at(&mut self, shown: u32) {
        if let Scope::Screen { display } = &mut self.cfg.scope {
            *display = shown;
        }
    }

    /// Start a task. The brain sees a fresh frame before it reads the text.
    /// The caller clears the abort flag when the user asks.
    pub fn ask(&mut self, text: &str) -> Result<(), String> {
        self.go_on(text, &[])
    }

    /// The same, as the next message of a conversation.
    pub fn go_on(&mut self, text: &str, conversation: &[Exchange]) -> Result<(), String> {
        if self.running {
            return Err("still working on the last request".into());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.settling && Instant::now() < deadline {
            self.receive(Duration::from_millis(50))?;
        }
        if self.settling {
            return Err("the brain is still stopping the last task".into());
        }
        self.approved.clear();
        self.all_allowed = false;
        self.tables.clear();
        self.last_table = None;
        self.task = None;
        self.outcome = None;
        self.opened = None;
        self.last_error = None;
        self.capture_failing = None;
        self.desktop.new_task();
        self.put_down.clear();
        (self.focus, self.tabbed) = (None, false);
        let first = self.starting_window();
        self.aim_at(first.as_ref());
        if self.cfg.mode == Mode::Drive
            && self.cfg.scope.app().is_some()
            && let Some(window) = first
        {
            self.desktop.wait_for_turn()?;
            self.desktop.focus(&window)?;
        }
        self.last_jpeg.clear();
        self.quiet_until = Instant::now();
        self.capture()?;
        self.send_state()?;
        // Stop may have been pressed while this was getting ready.
        self.abort.check()?;
        self.running = true;
        let said = InputTextAppend { text, conversation };
        self.send(ev::INPUT_TEXT_APPEND, &said)
    }

    fn aim_at(&mut self, window: Option<&Window>) {
        self.aim = window.map(|w| (w.id, w.process));
    }

    /// The window worked in. Another one may have its address by now.
    fn aimed(&mut self) -> Option<Window> {
        let (id, process) = self.aim?;
        self.window(Some(id)).filter(|w| w.process == process)
    }

    fn starting_window(&mut self) -> Option<Window> {
        let active = self.desktop.active();
        let windows = self.desktop.windows();
        let allowed = |w: &&Window| self.cfg.scope.allows(w);
        let active = windows
            .iter()
            .filter(allowed)
            .find(|w| Some(w.id) == active);
        let fallback = || match &self.cfg.scope {
            Scope::Window { .. } => windows.iter().find(allowed).cloned(),
            Scope::App { process, .. } => {
                let (group, _) = privacy::app_windows(&windows, *process, None)?;
                group.into_iter().next()
            }
            Scope::Screen { .. } => None,
        };
        active.cloned().or_else(fallback)
    }

    /// Yes to this question and to every later one of this task, except about
    /// final steps: the user always has the last word on those.
    pub fn allow_all(&mut self, ask: &str) -> Result<(), String> {
        let pending = match &self.pending {
            Some(Pending::Ask { id, last_step, .. }) => Some((id, *last_step)),
            _ => None,
        };
        let brains = self.open_asks.iter().map(|open| (&open.id, open.last_step));
        let asked = brains.chain(pending).find(|(id, _)| *id == ask);
        if let Some((_, last_step)) = asked {
            self.all_allowed |= !last_step;
        }
        self.answer(ask, true)
    }

    pub fn answer(&mut self, ask: &str, approved: bool) -> Result<(), String> {
        if matches!(&self.pending, Some(Pending::Ask { id, .. }) if id == ask) {
            let Some(Pending::Ask { command, about, .. }) = self.pending.take() else {
                unreachable!()
            };
            self.updates.push(Update::AskOver { id: ask.into() });
            self.desktop.user_turn(!self.open_asks.is_empty());
            if approved {
                self.approved.insert(command.cmd_id.clone(), Some(about));
                self.queue.push_front(*command);
                return self.run_queue();
            }
            return self.finish_command(&command, Err("not_confirmed: the user said no".into()));
        }
        let Some(i) = self.open_asks.iter().position(|open| open.id == ask) else {
            return Ok(());
        };
        let OpenAsk {
            id, command, about, ..
        } = self.open_asks.remove(i);
        if approved && let Some(command) = command {
            self.approved.insert(command, about);
        }
        self.updates.push(Update::AskOver { id: id.clone() });
        let asking =
            !self.open_asks.is_empty() || matches!(self.pending, Some(Pending::Ask { .. }));
        self.desktop.user_turn(asking);
        self.send(
            ev::CONFIRM_REPLY,
            &ConfirmReply {
                confirm_id: id,
                approved,
            },
        )
    }

    /// Stop the task now and let go of everything.
    pub fn stop(&mut self, reason: StopReason) -> Result<(), String> {
        let mut released = std::mem::take(&mut self.released);
        released.extend(self.desktop.release_all());
        if !self.running {
            return Ok(());
        }
        let scope = match reason {
            StopReason::UserInput => NackScope::UserInput,
            StopReason::Escape | StopReason::BrainLost => NackScope::Escape,
        };
        let waiting = match self.pending.take() {
            Some(Pending::Wait { id, .. }) => Some(id),
            Some(Pending::Ask { command, .. }) => Some(command.cmd_id),
            None => None,
        };
        let cmd_ids = waiting
            .into_iter()
            .chain(self.queue.drain(..).map(|c| c.cmd_id))
            .collect();
        self.settling = true;
        let summary = match reason {
            StopReason::UserInput => words::TAKEN_OVER,
            StopReason::Escape => words::STOPPED,
            StopReason::BrainLost => "Stopped because the brain is gone",
        };
        self.finished(false, summary.into());
        self.send(
            ev::INPUT_NACK,
            &InputNack {
                scope,
                cmd_ids,
                released,
            },
        )
    }

    fn finished(&mut self, ok: bool, summary: String) {
        if !self.running {
            return;
        }
        self.running = false;
        self.queue.clear();
        self.pending = None;
        for OpenAsk { id, .. } in std::mem::take(&mut self.open_asks) {
            self.updates.push(Update::AskOver { id });
        }
        self.desktop.release_all();
        self.abort.clear();
        self.updates.push(Update::Finished { ok, summary });
    }

    // ----------------------------------------------------------------- loop

    /// One round: take what the brain sent, then do what is due.
    pub fn step(&mut self, timeout: Duration) -> Result<(), String> {
        self.receive(timeout)?;
        if self.running
            && let Some(reason) = self.abort.reason()
        {
            self.stop(reason)?;
        }
        self.run_timers()?;
        if self.running && Instant::now() >= self.next_capture.max(self.quiet_until) {
            self.keep_watching()?;
        }
        Ok(())
    }

    fn run_timers(&mut self) -> Result<(), String> {
        let now = Instant::now();
        match &self.pending {
            Some(Pending::Wait { until, .. }) if now >= *until => {
                let Some(Pending::Wait { id, .. }) = self.pending.take() else {
                    unreachable!()
                };
                self.reply(&id, &Ok(json!({ "via": "noop" })))?;
                self.run_queue()
            }
            Some(Pending::Ask { id, until, .. }) if now >= *until => {
                let id = id.clone();
                self.answer(&id, false)
            }
            _ => Ok(()),
        }
    }

    fn keep_watching(&mut self) -> Result<(), String> {
        match self.capture() {
            Ok(()) => {
                self.capture_failing = None;
                self.send_state()
            }
            Err(why) => {
                self.next_capture = Instant::now() + FRAME_EVERY;
                let since = self
                    .capture_failing
                    .get_or_insert_with(|| (Instant::now(), why.clone()))
                    .0;
                let app_gone = self
                    .cfg
                    .scope
                    .app()
                    .is_some_and(|(p, _)| !self.desktop.running(p));
                if app_gone || since.elapsed() > CAPTURE_PATIENCE {
                    self.updates.push(Update::Error(why));
                    self.stop(StopReason::Escape)?;
                }
                Ok(())
            }
        }
    }

    fn receive(&mut self, timeout: Duration) -> Result<(), String> {
        let text = match self.transport.recv(timeout)? {
            None => return Ok(()),
            Some(Incoming::Closed(why)) if why.is_empty() => {
                return Err("the brain closed the connection".into());
            }
            Some(Incoming::Closed(why)) => {
                return Err(format!("the brain closed the connection: {why}"));
            }
            Some(Incoming::Text(t)) => t,
        };
        match BrainEvent::parse(&text)? {
            BrainEvent::SessionCreated(c) => {
                self.session = Some(c.session);
                self.works_with = (
                    c.provider.unwrap_or_default(),
                    c.decider.unwrap_or_default(),
                );
            }
            BrainEvent::Label(l) => self.label(l.label),
            BrainEvent::Commands(c) => {
                self.queue.extend(c.cmds);
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) => {
                if !self.running || self.abort.reason().is_some() {
                    return self.send(
                        ev::CONFIRM_REPLY,
                        &ConfirmReply {
                            confirm_id: r.confirm_id,
                            approved: false,
                        },
                    );
                }
                let Asked {
                    question,
                    about,
                    harmless,
                    mut last_step,
                } = self.question(&r.summary, r.element.as_ref());
                if r.purpose.is_some() {
                    last_step = true;
                } else if harmless || (self.all_allowed && !last_step) {
                    if let (Some(step), Some(_)) = (r.cmd_id, &about) {
                        self.approved.insert(step, about);
                    }
                    return self.send(
                        ev::CONFIRM_REPLY,
                        &ConfirmReply {
                            confirm_id: r.confirm_id,
                            approved: true,
                        },
                    );
                }
                self.free_the_hands(r.cmd_id.as_deref())?;
                self.updates.push(Update::Ask {
                    id: r.confirm_id.clone(),
                    purpose: r.purpose,
                    question,
                    seconds: r.countdown_s,
                    last_step,
                });
                self.open_asks.push(OpenAsk {
                    last_step,
                    id: r.confirm_id,
                    command: r.cmd_id,
                    about,
                });
                self.desktop.user_turn(true);
            }
            BrainEvent::TaskUpdated(t) => self.task_updated(&t),
            BrainEvent::Error(e) => {
                self.updates.push(Update::Error(e.message.clone()));
                self.last_error = Some(e.message.clone());
                if self.task.is_none() && matches!(e.code.as_str(), "bad_event" | "dry_run_only") {
                    self.finished(false, e.message);
                }
            }
            BrainEvent::Report => {}
        }
        Ok(())
    }

    /// The user answers with the mouse. What the agent held down would turn
    /// that click into something else.
    fn free_the_hands(&mut self, for_step: Option<&str>) -> Result<(), String> {
        let held = self.desktop.release_all();
        if held.is_empty() {
            return Ok(());
        }
        if let Some(id) = for_step {
            self.put_down.insert(id.into(), held);
        }
        self.send_state()
    }

    /// The keys that are down, or will be when the step in `note` runs.
    fn held_keys(&self, note: &str) -> Vec<String> {
        let mut held = self.desktop.held();
        held.retain(|k| !k.starts_with("mouse "));
        for key in words::held_in(note) {
            if !held.contains(&key) {
                held.push(key);
            }
        }
        held.sort();
        held
    }

    /// What the user is asked, with the name of what a click would hit. The
    /// brain goes by the words of the task, so also: can this do no harm?
    fn question(&mut self, summary: &str, element: Option<&ElementRef>) -> Asked {
        let (line, note) = words::split_note(summary);
        let held = self.held_keys(note);
        let parsed = lines::parse(line);
        if parsed.as_ref().is_ok_and(|l| l.element().is_some()) {
            let presses = matches!(parsed, Ok(Line::PressElement { .. }));
            let target = element.and_then(|e| self.numbered(e));
            let harmless = presses && target.as_ref().is_some_and(|(_, e)| risk::is_harmless(e));
            let last_step = !presses || target.as_ref().is_some_and(|(_, e)| risk::may_be_final(e));
            let about = target.map(|(window, e)| Seen::of(&window, &e));
            let question = match &about {
                Some(about) if presses => about.question(),
                _ => words::describe_fully(line, words::quoted(note)),
            };
            return Asked {
                question: words::while_holding(question, &held),
                about,
                harmless,
                last_step,
            };
        }
        let place = match parsed {
            Ok(Line::Click { x, y, .. }) => Some((x, y)),
            _ => None,
        };
        let one_key = match &parsed {
            Ok(Line::Press { keys }) if keys.len() == 1 => keys[0].as_str(),
            _ => "",
        };
        let target = match one_key {
            "return" | "space" => self.has_focus(),
            _ => place.and_then(|(x, y)| self.under(x, y)),
        };
        let looks_up = |e: &Element| one_key == "return" && risk::is_search(e);
        let harmless = target.as_ref().is_some_and(|(_, e)| match one_key {
            "" => risk::is_harmless(e),
            _ if !held.is_empty() => false,
            _ => looks_up(e) || e.role != "field" && risk::is_harmless(e),
        });
        // Text goes into a field. It is not what Enter presses.
        let target = target.filter(|(_, e)| one_key.is_empty() || e.role != "field");
        let moves = matches!(
            parsed,
            Ok(Line::Click { .. } | Line::Drag { .. } | Line::HoldMouse { .. })
        );
        let last_step = !moves || target.as_ref().is_some_and(|(_, e)| risk::may_be_final(e));
        let hit = target.map(|(window, e)| Seen::of(&window, &e));
        let question = match (&hit, &parsed) {
            (Some(hit), Ok(Line::Press { keys })) => {
                words::pressed_with(hit.question(), keys, &held)
            }
            (Some(hit), _) => words::while_holding(hit.question(), &held),
            (None, _) if place.is_some() => {
                words::while_holding("click something without a name".into(), &held)
            }
            (None, _) => words::while_holding(words::describe_fully(line, None), &held),
        };
        Asked {
            question,
            about: hit,
            harmless,
            last_step,
        }
    }

    /// What Enter or Space would go to.
    fn has_focus(&mut self) -> Option<(Window, Element)> {
        let window = if self.cfg.mode == Mode::Drive {
            let active = self.desktop.active();
            self.window(active)
        } else {
            self.aimed()
        };
        let window = window.filter(|w| self.cfg.scope.allows(w))?;
        let element = self.desktop.focused(&window).ok()??;
        Some((window, element))
    }

    /// An element as the table has it that the model was shown.
    fn numbered(&self, element: &ElementRef) -> Option<(Window, Element)> {
        let table = self.tables.iter().find(|t| t.id == element.table)?;
        let (_, row) = table.rows.get((element.n as usize).checked_sub(1)?)?;
        Some((table.window.clone(), row.clone()))
    }

    /// What a click at this place in the newest frame would reach.
    fn under(&mut self, x: i64, y: i64) -> Option<(Window, Element)> {
        let mapping = self.frames.back()?.1.clone();
        let (x, y) = mapping.to_desktop(x, y).ok()?;
        let window = self
            .window_at(&mapping, x, y)
            .filter(|w| self.cfg.scope.allows(w))?;
        match self.desktop.element_at(&window, x, y) {
            Ok(element) => Some((window, element?)),
            Err(_) => Some((window, Element::default())),
        }
    }

    fn label(&mut self, label: String) {
        let ended = matches!(label.as_str(), "Listening" | "Paused");
        if label == "Paused" {
            self.settling = false;
        }
        // "Listening" also arrives when a session opens, before any task.
        if ended && self.task.is_some() && !self.settling {
            let (ok, summary) = self.outcome.take().unwrap_or_else(|| {
                let why = self.last_error.clone();
                (why.is_none(), why.unwrap_or_default())
            });
            self.finished(ok, summary);
        }
        // Shown only when the app does pass the question on to the user.
        if label != "Waiting for you" {
            self.updates.push(Update::Status(label));
        }
    }

    fn task_updated(&mut self, t: &TaskUpdated) {
        if !self.running {
            return;
        }
        match t.state.as_str() {
            "active" if self.task.is_none() => self.task = Some(t.task_id.clone()),
            "done" | "stopped" if self.task.as_ref() == Some(&t.task_id) => {
                let summary = t.last_note().unwrap_or(&t.title).to_string();
                // The brain says "Listening" once it can take another task.
                self.outcome = Some((t.state == "done", summary));
            }
            _ => {}
        }
    }

    // -------------------------------------------------------------- capture

    fn capture(&mut self) -> Result<(), String> {
        let began = Instant::now();
        let windows = self.desktop.windows();
        let visible = windows.iter().filter(|w| w.visible);
        let showing = visible.map(|w| (w.id, w.rect)).collect();
        let aim = self.aim.map(|(id, _)| id);
        let hidden_aim = || {
            let aimed = |w: &&Window| Some((w.id, w.process)) == self.aim;
            windows.iter().filter(aimed).find(|w| !w.visible)
        };
        let (frame, mapping, display) = match &self.cfg.scope {
            Scope::Window { process, name, .. } => {
                let w = windows
                    .iter()
                    .find(|w| self.cfg.scope.allows(w))
                    .ok_or_else(|| format!("The selected {name} window closed"))?;
                if !self.desktop.running(*process) {
                    return Err(format!("{name} was closed"));
                }
                let frame = self
                    .desktop
                    .capture_windows(std::slice::from_ref(w), w.rect)?;
                if !self.desktop.running(*process) {
                    return Err(format!("{name} was closed"));
                }
                (frame, Some((vec![(w.id, w.rect)], w.rect)), w.display)
            }
            Scope::App { process, name } => {
                if !self.desktop.running(*process) {
                    return Err(format!("{name} was closed"));
                }
                let (group, region) = privacy::app_windows(&windows, *process, aim)
                    .ok_or_else(|| format!("{name} has no window to look at"))?;
                let frame = self.desktop.capture_windows(&group, region)?;
                if !self.desktop.running(*process) {
                    return Err(format!("{name} was closed"));
                }
                (
                    frame,
                    Some((group.iter().map(|w| (w.id, w.rect)).collect(), region)),
                    group[0].display,
                )
            }
            // Working in a window the user is not looking at: show that window.
            Scope::Screen { display } => {
                match hidden_aim().filter(|_| self.cfg.mode == Mode::Background) {
                    Some(w) => {
                        let frame = self
                            .desktop
                            .capture_windows(std::slice::from_ref(w), w.rect)?;
                        (frame, Some((vec![(w.id, w.rect)], w.rect)), w.display)
                    }
                    None => (self.desktop.capture_display(*display)?, None, *display),
                }
            }
        };
        let (windows, region) = match mapping {
            Some((windows, region)) => (Some(windows), region),
            None => (None, self.display_rect(display)?),
        };
        self.next_capture = Instant::now() + FRAME_EVERY.max(began.elapsed() * 3);
        let same = frame.jpeg == self.last_jpeg;
        let mapping = Mapping {
            region,
            size: frame.size,
            windows,
            on_screen: showing,
        };
        let same_place = self.frames.back().is_some_and(|(_, m)| *m == mapping);
        if same && same_place && self.last_sent.is_some_and(|t| t.elapsed() < HEARTBEAT) {
            return Ok(());
        }
        self.seq += 1;
        let seq = self.seq;
        self.transport
            .send_binary(media::encode(self.now(), seq, &frame.jpeg))?;
        let r = mapping.region;
        self.send(
            ev::FRAME_META,
            &FrameMeta {
                seq,
                width: frame.size[0],
                height: frame.size[1],
                display,
                scale: frame.size[0] as f64 / r.w,
                region: [r.x, r.y, r.w, r.h],
                windows: mapping.windows.as_ref().map(|w| w.len() as u32),
            },
        )?;
        self.last_jpeg = frame.jpeg;
        self.last_sent = Some(Instant::now());
        self.frames.push_back((seq, mapping));
        if self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        self.send_table(seq)
    }

    fn display_rect(&mut self, display: u32) -> Result<Rect, String> {
        let d = self
            .desktop
            .displays()
            .into_iter()
            .find(|d| d.id == display)
            .ok_or("that display is gone")?;
        Ok(Rect {
            x: d.origin[0],
            y: d.origin[1],
            w: d.width_pt,
            h: d.height_pt,
        })
    }

    fn send_table(&mut self, seq: u32) -> Result<(), String> {
        if self.cfg.scope.app().is_none()
            || self.last_table.is_some_and(|t| t.elapsed() < TABLE_EVERY)
        {
            return Ok(());
        }
        let Some((_, mapping)) = self.frames.back().cloned() else {
            return Ok(());
        };
        let aim = self.aim.map(|(id, _)| id);
        let shown = mapping.windows.as_ref().and_then(|w| {
            w.iter()
                .find(|(id, _)| Some(*id) == aim)
                .or_else(|| w.first())
                .map(|(id, _)| *id)
        });
        // Its address may belong to another app's window by now.
        let shown = self.window(shown).filter(|w| self.cfg.scope.allows(w));
        let Some(window) = shown else {
            return Ok(());
        };
        // An app without accessibility still works through the screenshot.
        let elements = self.desktop.elements(&window).unwrap_or_default();
        self.last_table = Some(Instant::now());
        let (rows, truncated) = privacy::number_elements(&elements, &mapping);
        let wire: Vec<AxElement> = rows.iter().map(|(row, _)| row.clone()).collect();
        if let Some(last) = self.tables.back_mut()
            && last.size == mapping.size
            && (last.window.id, last.window.process) == (window.id, window.process)
            && last.rows.len() == rows.len()
            && (last.rows.iter().zip(&rows))
                .all(|((a, old), (b, new))| a == b && old.handle == new.handle)
        {
            last.rows = rows;
            last.window = window;
            let table = last.id.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: mapping.size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let id = format!("t{}", self.table_serial);
        self.tables.push_back(Table {
            id: id.clone(),
            rows,
            size: mapping.size,
            window,
        });
        if self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table: id,
                frame_seq: seq,
                frame: mapping.size,
                elements: Some(wire),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    fn window(&mut self, id: Option<WindowId>) -> Option<Window> {
        let id = id?;
        self.desktop.windows().into_iter().find(|w| w.id == id)
    }

    /// The app the work is happening in, as the brain should know it. With
    /// "one app only" on, no other app's name is ever sent.
    fn frontmost(&mut self) -> Option<String> {
        let window = if self.cfg.mode == Mode::Background {
            self.aimed()
        } else {
            let active = self.desktop.active();
            self.window(active)
        };
        let window = window.filter(|w| self.cfg.scope.allows(w))?;
        if let Some((_, name)) = self.cfg.scope.app() {
            return Some(name.to_string());
        }
        match &self.opened {
            // The brain checks that what it opened is what it works in.
            Some((id, asked)) if *id == window.id && !window.app.eq_ignore_ascii_case(asked) => {
                Some(format!("{asked} ({})", window.app))
            }
            _ => Some(window.app),
        }
    }

    /// What the model is told about workspaces. With one app only, nothing
    /// about any other app but how many windows share its workspace.
    fn workspaces(&mut self) -> Option<String> {
        let layout = Layout::read(&mut self.desktop).ok()?;
        match self.cfg.scope {
            Scope::Screen { display } => Some(layout.summary(display)),
            Scope::Window { .. } | Scope::App { .. } => {
                let window = self.window_to_move()?;
                Some(layout.summary_for(&window))
            }
        }
    }

    pub fn forget_pointer(&mut self) {
        self.background_pointer = None;
    }

    fn background_position(&mut self) -> Option<Point> {
        let (point, id, process, rect, workspace) = self.background_pointer?;
        let valid = self.window(Some(id)).is_some_and(|w| {
            self.cfg.scope.allows(&w)
                && w.visible
                && (w.process, w.rect, w.workspace) == (process, rect, workspace)
        });
        if !valid {
            self.forget_pointer();
        }
        valid.then_some(point)
    }

    fn send_state(&mut self) -> Result<(), String> {
        let pointer = if self.cfg.mode == Mode::Background {
            self.background_position()
        } else {
            self.desktop.pointer().map(|(x, y)| Point { x, y })
        };
        let state = ClientState {
            held: self.desktop.held(),
            frontmost_app: self.frontmost(),
            pointer,
            drive_consent: self.cfg.drive_consent,
            workspaces: self.workspaces(),
        };
        if self.last_state.as_ref() == Some(&state) {
            return Ok(());
        }
        self.send(ev::CLIENT_STATE, &state)?;
        self.last_state = Some(state);
        Ok(())
    }

    // ------------------------------------------------------------- commands

    fn run_queue(&mut self) -> Result<(), String> {
        while self.pending.is_none()
            && let Some(command) = self.queue.pop_front()
        {
            match self.run(&command) {
                Ok(Outcome::Later(pending)) => self.pending = Some(pending),
                Ok(Outcome::Done(observed)) => self.finish_command(&command, Ok(observed))?,
                Err(error) => self.finish_command(&command, Err(error))?,
            }
        }
        Ok(())
    }

    fn finish_command(
        &mut self,
        command: &WireCommand,
        result: Result<Value, String>,
    ) -> Result<(), String> {
        let acted = lines::parse(&command.line)
            .map(|l| l.acts())
            .unwrap_or(true);
        if acted {
            self.updates.push(Update::Step {
                line: command.line.clone(),
                target: self.target_name(command).or_else(|| {
                    let title = result.as_ref().ok()?["element"]["title"].as_str()?;
                    (!title.is_empty()).then(|| title.to_string())
                }),
                result: result
                    .clone()
                    .map(|o| o["via"].as_str().unwrap_or_default().to_string()),
            });
            // What the step did has to reach the brain before its "ok".
            self.send_state()?;
        }
        self.next_capture = self.next_capture.min(Instant::now() + FRAME_AFTER_STEP);
        self.reply(&command.cmd_id, &result)
    }

    fn target_name(&self, command: &WireCommand) -> Option<String> {
        let aimed = command.element.as_ref()?;
        let table = self.tables.iter().find(|t| t.id == aimed.table)?;
        let (_, element) = table.rows.iter().find(|(row, _)| row.n == Some(aimed.n))?;
        let name = if element.name.is_empty() {
            &element.description
        } else {
            &element.name
        };
        (!name.is_empty()).then(|| name.clone())
    }

    fn reply(&mut self, cmd_id: &str, result: &Result<Value, String>) -> Result<(), String> {
        let result = CommandResult {
            cmd_id: cmd_id.into(),
            ok: result.is_ok(),
            at: self.now(),
            error: result.as_ref().err().cloned(),
            observed: result.as_ref().ok().cloned(),
        };
        self.send(
            ev::COMMAND_RESULTS,
            &CommandResults {
                results: vec![result],
            },
        )
    }

    fn run(&mut self, c: &WireCommand) -> Result<Outcome, String> {
        if !self.running || self.settling {
            return Err(INTERRUPTED.into());
        }
        self.abort.check()?;
        if c.mode.is_some_and(|m| m != self.cfg.mode) {
            return Err("mode_unavailable".into());
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if line.acts() {
            return match self.cfg.mode {
                Mode::Guide => Err("mode_unavailable: Guide mode never acts".into()),
                Mode::Drive if !self.cfg.drive_consent => {
                    Err("mode_unavailable: no permission to drive".into())
                }
                Mode::DryRun => self.rehearse(c, &line),
                Mode::Background | Mode::Drive => self.act(c, &line),
            };
        }
        match line {
            Line::Wait { ms } => {
                let until = Instant::now() + Duration::from_millis(ms);
                return Ok(Outcome::Later(Pending::Wait {
                    id: c.cmd_id.clone(),
                    until,
                }));
            }
            Line::Show(shape) => {
                let map = self.mapping(c)?;
                let mut at = |x, y| self.locate(&map, x, y);
                let ink = match shape {
                    Shape::Point { x, y, label } => {
                        at(x, y).map(|(x, y)| Ink::Point { x, y, label })?
                    }
                    Shape::Circle { x, y, r } => at(x, y).map(|(x, y)| Ink::Circle {
                        x,
                        y,
                        r: map.length(r),
                    })?,
                    Shape::Arrow { x1, y1, x2, y2 } => {
                        let ((x1, y1), (x2, y2)) = (at(x1, y1)?, at(x2, y2)?);
                        Ink::Arrow { x1, y1, x2, y2 }
                    }
                    Shape::Highlight { x, y, w, h } => {
                        let (x, y) = at(x, y)?;
                        Ink::Highlight(Rect {
                            x,
                            y,
                            w: map.length(w),
                            h: map.length(h),
                        })
                    }
                };
                self.updates.push(Update::Ink(ink));
                return Ok(via("overlay"));
            }
            Line::PointElement { label, .. } => {
                let (_, element) = self.current_element(c, &lines::parse(&c.line)?)?;
                let r = element.rect;
                let label = if label.is_empty() {
                    element.name
                } else {
                    label
                };
                self.updates.push(Update::Ink(Ink::Point {
                    x: r.x + r.w / 2.0,
                    y: r.y + r.h / 2.0,
                    label,
                }));
                return Ok(via("overlay"));
            }
            Line::Clear => self.updates.push(Update::Ink(Ink::Clear)),
            Line::Say { text } => self.updates.push(Update::Say(text)),
            Line::Note { text } => self.updates.push(Update::Note(text)),
            _ => {}
        }
        Ok(via("noop"))
    }

    /// The frame the model was looking at when it wrote this line.
    fn mapping(&mut self, c: &WireCommand) -> Result<Mapping, String> {
        let seq = c.frame_seq.ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| m.clone())
            .ok_or("no_frame_mapping")?;
        Ok(mapping)
    }

    /// A place in the frame, on the desktop. The window the model saw there
    /// must not have moved since.
    fn locate(&mut self, mapping: &Mapping, x: i64, y: i64) -> Result<(f64, f64), String> {
        let (x, y) = mapping.to_desktop(x, y)?;
        if let Some((id, rect)) = mapping.window_at(x, y)
            && !(self.desktop.windows().iter()).any(|w| w.id == id && w.rect == rect)
        {
            return Err("stale_target: the window moved".into());
        }
        Ok((x, y))
    }

    /// Nothing may have opened on top of it either.
    fn still_on_top(
        mapping: &Mapping,
        x: f64,
        y: f64,
        now: Option<WindowId>,
    ) -> Result<(), String> {
        if mapping.window_at(x, y).map(|(id, _)| id) == now {
            return Ok(());
        }
        Err("stale_target: another window is there now".into())
    }

    fn rehearse(&mut self, c: &WireCommand, line: &Line) -> Result<Outcome, String> {
        let planned: Vec<String> = match line {
            Line::Open { name } => vec![format!("open {name:?}")],
            Line::ShowWorkspace { at } => vec![format!("workspace {at}")],
            Line::MoveToWorkspace { at } => vec![format!("movetoworkspace {at}")],
            line if line.element().is_some() => {
                let (_, element) = self.current_element(c, line)?;
                vec![format!("{} {:?}", element.role, element.name)]
            }
            line => {
                let mapping = self.mapping(c)?;
                let events = plan::plan(line, &mapping)?;
                self.show_agent(line, &mapping)?;
                events.iter().map(ToString::to_string).collect()
            }
        };
        Ok(Outcome::Done(
            json!({ "via": "dry-run", "planned": planned }),
        ))
    }

    fn show_agent(&mut self, line: &Line, mapping: &Mapping) -> Result<(), String> {
        let (Line::Move { x, y }
        | Line::Click { x, y, .. }
        | Line::Scroll { x, y, .. }
        | Line::Drag { x2: x, y2: y, .. }) = line
        else {
            return Ok(());
        };
        let (x, y) = mapping.to_desktop(*x, *y)?;
        self.mark(x, y, mapping.window_at(x, y).map(|(id, _)| id))
    }

    fn mark(&mut self, x: f64, y: f64, window: Option<WindowId>) -> Result<(), String> {
        let drawn = self.desktop.indicate(x, y, window)?;
        self.abort.check()?;
        let until = Instant::now() + MARKER;
        if !drawn {
            self.updates.push(Update::Agent { x, y, until });
        }
        if matches!(self.cfg.scope, Scope::Screen { .. }) {
            self.quiet_until = until + Duration::from_millis(60);
        }
        Ok(())
    }

    fn act(&mut self, c: &WireCommand, line: &Line) -> Result<Outcome, String> {
        if self.cfg.mode != Mode::Drive {
            return match line {
                Line::Open { name } => self.open_app(name),
                Line::ShowWorkspace { at } => self.show_workspace(*at),
                Line::MoveToWorkspace { at } => self.move_to_workspace(c, *at),
                line if line.element().is_some() => self.act_on_element(c, line),
                line => self.act_in_background(c, line),
            };
        }
        self.released.clear();
        let turn = self.desktop.wait_for_turn();
        let ready = turn.and_then(|()| self.take_up(c));
        let result = ready.and_then(|()| match line {
            Line::Open { name } => self.open_app(name),
            Line::ShowWorkspace { at } => self.show_workspace(*at),
            Line::MoveToWorkspace { at } => self.move_to_workspace(c, *at),
            line if line.element().is_some() => self.act_on_element(c, line),
            line => self.drive(c, line),
        });
        if result.is_err() {
            // The model plans anew from here and may not know what it held.
            self.released = self.desktop.release_all();
        }
        result
    }

    /// Takes up again what was held when this step had to ask.
    fn take_up(&mut self, c: &WireCommand) -> Result<(), String> {
        let keys = self.put_down.remove(&c.cmd_id).unwrap_or_default();
        if keys.iter().any(|k| k.starts_with("mouse ")) {
            return Err("stale_target: the drag was called off to ask the user".into());
        }
        for key in keys {
            self.drive(c, &Line::Hold { key })?;
        }
        Ok(())
    }

    fn open_app(&mut self, name: &str) -> Result<Outcome, String> {
        let drive = self.cfg.mode == Mode::Drive;
        if let Some((process, target)) = self.cfg.scope.app() {
            if !same_name(name, target) {
                return Err("off_target_app".into());
            }
            let windows: Vec<_> = self
                .desktop
                .windows()
                .into_iter()
                .filter(|w| self.cfg.scope.allows(w))
                .collect();
            let aim = self.aim.map(|(id, _)| id);
            let (group, _) =
                privacy::app_windows(&windows, process, aim).ok_or("open_not_found")?;
            self.aim_at(group.first());
            if drive {
                self.desktop.focus(&group[0])?;
            }
            return Ok(via("launch"));
        }
        let opened = self.desktop.open(name, drive)?;
        if let Some(id) = opened.window {
            let window = self.window(Some(id));
            self.aim_at(window.as_ref());
            self.opened = Some((id, name.to_string()));
        }
        Ok(via("launch"))
    }

    /// Drive mode only: in Background the user's screen stays as it is.
    fn show_workspace(&mut self, at: WorkspaceAt) -> Result<Outcome, String> {
        if self.cfg.mode != Mode::Drive {
            return Err("needs_drive: only Drive mode changes the workspace the user sees".into());
        }
        let Scope::Screen { display } = self.cfg.scope else {
            return Err("off_target_app: with one app only, use movetoworkspace".into());
        };
        let layout = Layout::read(&mut self.desktop)?;
        let n = layout.resolve(at, display, None)?;
        let before = layout.shown().to_vec();
        self.abort.check()?;
        self.desktop
            .show_workspace(n)
            .map_err(|e| format!("input_failed: {e}"))?;
        let after = self
            .desktop
            .shown_workspaces()
            .map_err(|e| format!("stale_target: {e}"))?;
        if after.contains(&(display, n)) {
            return Ok(Outcome::Done(json!({ "via": "workspace", "workspace": n })));
        }
        // A new workspace opens where the desktop likes. The screen that
        // shows it now gets back what it showed before, and no other.
        for (d, was) in before {
            if d != display && was != n && after.contains(&(d, n)) {
                let _ = self.desktop.show_workspace(was);
            }
        }
        Err(format!(
            "off_target_display: workspace {n} opened on another screen"
        ))
    }

    /// The window a workspace line moves: the one in front in Drive mode,
    /// the one worked in otherwise. Never one outside the app picked, and in
    /// Drive mode never one in front on a screen the model does not see.
    fn window_to_move(&mut self) -> Option<Window> {
        let scope = self.cfg.scope.clone();
        let allowed = |w: &Window| scope.allows(w);
        let seen = |w: &Window| match scope {
            Scope::Screen { display } => w.display == display,
            Scope::Window { .. } | Scope::App { .. } => true,
        };
        if self.cfg.mode == Mode::Drive {
            let active = self.desktop.active();
            let active = self.window(active).filter(allowed).filter(seen);
            if active.is_some() {
                return active;
            }
        }
        // As capture shows it: the display, and in Background a hidden
        // window worked in, never one showing on another screen.
        let background = self.cfg.mode == Mode::Background;
        let pictured = |w: &Window| seen(w) || (background && !w.visible);
        if let Some(window) = self.aimed().filter(allowed).filter(pictured) {
            return Some(window);
        }
        match scope {
            // The app's window that is left, as its pictures show.
            Scope::Window { .. } | Scope::App { .. } => self.starting_window(),
            Scope::Screen { .. } => None,
        }
    }

    /// Moves one window and nothing else. Onto a workspace that has the
    /// user's windows, which would make room for it, it asks first.
    fn move_to_workspace(&mut self, c: &WireCommand, at: WorkspaceAt) -> Result<Outcome, String> {
        let window = self
            .window_to_move()
            .ok_or("no_window: there is no window to move; open the app first")?;
        let grouped = self
            .desktop
            .grouped_with(&window)
            .map_err(|e| format!("stale_target: {e}"))?;
        if grouped > 0 {
            return Err(format!(
                "grouped_window: {} is grouped with {grouped} other window(s) that would move with it",
                window.app
            ));
        }
        let layout = Layout::read(&mut self.desktop)?;
        let alone = layout.on(window.workspace, Some(window.id)).is_empty();
        let n = match at {
            WorkspaceAt::Empty if alone && window.workspace > 0 => window.workspace,
            at => layout.resolve(at, window.display, Some(window.id))?,
        };
        let done = Outcome::Done(json!({ "via": "workspace", "workspace": n }));
        if n == window.workspace {
            if self.cfg.mode == Mode::Drive && !window.visible {
                // Drive follows the window, here too.
                self.abort.check()?;
                self.desktop
                    .show_workspace(n)
                    .map_err(|e| format!("input_failed: {e}"))?;
            }
            self.aim_at(Some(&window));
            return Ok(done);
        }
        let there = layout.on(n, Some(window.id));
        if !there.is_empty()
            && let Some(ask) = self.ask_to_join(c, Seen::joining(&window, n, &there))?
        {
            return Ok(ask);
        }
        self.abort.check()?;
        let follow = self.cfg.mode == Mode::Drive;
        self.desktop
            .move_to_workspace(&window, n, follow)
            .map_err(|e| format!("input_failed: {e}"))?;
        let now = self
            .window(Some(window.id))
            .filter(|w| w.process == window.process)
            .ok_or("stale_target: the window closed")?;
        if now.workspace != n {
            return Err(format!(
                "stale_target: the window is still on workspace {}",
                now.workspace
            ));
        }
        self.aim_at(Some(&now));
        if now.display != window.display {
            let back = self.put_back(&now, &window, &layout);
            return Err(format!(
                "off_target_display: workspace {n} opened on another screen{}",
                if back {
                    "; the window is back where it was"
                } else {
                    ""
                }
            ));
        }
        Ok(done)
    }

    /// After a move that landed on another screen: back to where the window
    /// was, only if nothing about it or the windows there has changed since.
    fn put_back(&mut self, now: &Window, was: &Window, before: &Layout) -> bool {
        let then: Vec<(WindowId, Process)> = before
            .on(was.workspace, Some(was.id))
            .iter()
            .map(|w| (w.id, w.process))
            .collect();
        let Ok(layout) = Layout::read(&mut self.desktop) else {
            return false;
        };
        let unchanged = layout
            .on(was.workspace, Some(was.id))
            .iter()
            .all(|w| then.contains(&(w.id, w.process)));
        if !unchanged
            || self.abort.check().is_err()
            || self.desktop.grouped_with(now) != Ok(0)
            || self
                .desktop
                .move_to_workspace(now, was.workspace, false)
                .is_err()
        {
            return false;
        }
        let back = self
            .window(Some(was.id))
            .filter(|w| w.process == was.process);
        back.is_some_and(|w| w.workspace == was.workspace && w.display == was.display)
    }

    /// A yes from the user to this very step, from either side, is enough.
    /// A yes to join other windows than are there now is not.
    fn ask_to_join(&mut self, c: &WireCommand, about: Seen) -> Result<Option<Outcome>, String> {
        let (agreed, replaced) = match self.approved.get(&c.cmd_id) {
            Some(Some(seen)) => (*seen == about, *seen != about),
            Some(None) => (true, false),
            None => (false, false),
        };
        if agreed || !self.cfg.confirmations || self.all_allowed && !replaced {
            return Ok(None);
        }
        self.ask_about(c, about, false).map(Some)
    }

    /// Element N of the table the model saw, as it is right now.
    fn current_element(
        &mut self,
        c: &WireCommand,
        line: &Line,
    ) -> Result<(Window, Element), String> {
        let reference = c.element.as_ref().ok_or("bad_command: no element table")?;
        if line.element() != Some(reference.n) {
            return Err("bad_command: the element number does not match".into());
        }
        let table = self
            .tables
            .iter()
            .find(|t| t.id == reference.table)
            .ok_or("stale_target")?;
        let (_, then) = table
            .rows
            .get(reference.n as usize - 1)
            .ok_or("stale_target")?;
        let (then, old_window) = (then.clone(), table.window.clone());
        let window = self.window(Some(old_window.id)).ok_or("stale_target")?;
        if !self.cfg.scope.allows(&window) {
            return Err("off_target_element".into());
        }
        let now = self
            .desktop
            .reread(&window, &then.handle)?
            .ok_or("stale_target")?;
        let place = |e: &Element, w: &Window| {
            [e.rect.x - w.rect.x, e.rect.y - w.rect.y, e.rect.w, e.rect.h]
        };
        let moved = place(&then, &old_window)
            .iter()
            .zip(place(&now, &window))
            .any(|(a, b)| (a - b).abs() > 3.0);
        if moved
            || now.secret
            || (now.role, &now.name, &now.description) != (then.role, &then.name, &then.description)
        {
            return Err("stale_target".into());
        }
        Ok((window, now))
    }

    fn act_on_element(&mut self, c: &WireCommand, line: &Line) -> Result<Outcome, String> {
        let (window, element) = self.current_element(c, line)?;
        let action = match line {
            Line::PressElement { .. } if element.role == "field" => ElementAction::Focus,
            Line::PressElement { .. } => ElementAction::Press,
            Line::TypeElement { text, .. } => ElementAction::Insert(text.clone()),
            _ => ElementAction::Focus,
        };
        if action == ElementAction::Press
            && let Some(ask) = self.ask_first(c, &window, &element)?
        {
            return Ok(ask);
        }
        self.use_element(&window, &element, &action, None)
    }

    fn use_element(
        &mut self,
        window: &Window,
        element: &Element,
        action: &ElementAction,
        requested: Option<(f64, f64)>,
    ) -> Result<Outcome, String> {
        if !element.enabled && *action != ElementAction::Focus {
            return Err("element_disabled".into());
        }
        let r = element.rect;
        // Preserve a pixel request. For a numbered control, aim at the
        // center of the part of the live control inside this window.
        let left = r.x.max(window.rect.x);
        let top = r.y.max(window.rect.y);
        let right = (r.x + r.w).min(window.rect.x + window.rect.w);
        let bottom = (r.y + r.h).min(window.rect.y + window.rect.h);
        let (x, y) = requested.unwrap_or(((left + right) / 2., (top + bottom) / 2.));
        if !r.contains(x, y) || !window.rect.contains(x, y) {
            return Err("stale_target: the control is outside the window".into());
        }
        if window.visible {
            self.mark(x, y, Some(window.id))?;
        }
        let current = self.window(Some(window.id)).ok_or("stale_target")?;
        if current.process != window.process
            || current.rect != window.rect
            || current.workspace != window.workspace
        {
            return Err("stale_target: the window moved".into());
        }
        let now = if requested.is_some() {
            self.desktop.element_at(&current, x, y)?
        } else {
            self.desktop.reread(&current, &element.handle)?
        }
        .ok_or("stale_target")?;
        if now.handle != element.handle
            || now.name != element.name
            || now.role != element.role
            || now.description != element.description
            || now.secret != element.secret
            || now.enabled != element.enabled
            || now.rect != r
        {
            return Err("stale_target: the control changed".into());
        }
        self.abort.check()?;
        let how = self.desktop.act(&current, &now, action)?;
        self.aim_at(Some(window));
        let has_focus = *action != ElementAction::Press;
        self.focus = has_focus.then(|| (window.id, element.handle.clone()));
        self.tabbed = false;
        Ok(Outcome::Done(
            json!({ "via": how, "element": { "role": element.role, "title": element.name } }),
        ))
    }

    /// The window at a place in the frame, topmost first.
    fn window_at(&mut self, mapping: &Mapping, x: f64, y: f64) -> Option<Window> {
        let windows = self.desktop.windows();
        match &mapping.windows {
            Some(_) => {
                let (id, _) = mapping.window_at(x, y)?;
                windows.into_iter().find(|w| w.id == id)
            }
            None => windows
                .into_iter()
                .find(|w| w.visible && w.rect.contains(x, y)),
        }
    }

    /// Ask before "Send" or "Delete" is pressed, unless the user said yes to
    /// exactly this one already.
    fn ask_first(
        &mut self,
        c: &WireCommand,
        window: &Window,
        element: &Element,
    ) -> Result<Option<Outcome>, String> {
        if !self.cfg.confirmations {
            return Ok(None);
        }
        let about = Seen::of(window, element);
        let mut last_step = risk::is_risky(element);
        match self.approved.get(&c.cmd_id) {
            Some(Some(seen)) if *seen == about => return Ok(None),
            // The yes was for something else, whatever this one is called.
            Some(Some(_)) => last_step = true,
            Some(None) if !self.all_allowed => {}
            _ if last_step => {}
            _ => return Ok(None),
        }
        self.ask_about(c, about, last_step).map(Some)
    }

    fn ask_about(
        &mut self,
        c: &WireCommand,
        about: Seen,
        last_step: bool,
    ) -> Result<Outcome, String> {
        let held = self.held_keys("");
        let question = match lines::parse(&c.line) {
            Ok(Line::Press { keys }) => words::pressed_with(about.question(), &keys, &held),
            _ => words::while_holding(about.question(), &held),
        };
        self.free_the_hands(Some(&c.cmd_id))?;
        let id = format!("local-{}", c.cmd_id);
        self.updates.push(Update::Ask {
            id: id.clone(),
            purpose: None,
            question,
            seconds: LOCAL_ASK.as_secs_f64(),
            last_step,
        });
        self.desktop.user_turn(true);
        Ok(Outcome::Later(Pending::Ask {
            id,
            command: Box::new(c.clone()),
            about,
            until: Instant::now() + LOCAL_ASK,
            last_step,
        }))
    }

    fn act_in_background(&mut self, c: &WireCommand, line: &Line) -> Result<Outcome, String> {
        self.forget_pointer();
        match line {
            Line::Move { x, y } => {
                let mapping = self.mapping(c)?;
                let (px, py) = self.locate(&mapping, *x, *y)?;
                if mapping.windows.is_none() {
                    self.not_behind_the_panel(px, py)?;
                }
                if let Some((id, _)) = mapping.window_at(px, py)
                    && let Some(w) = self.window(Some(id))
                    && w.visible
                    && self.cfg.scope.allows(&w)
                {
                    self.background_pointer =
                        Some((Point { x: px, y: py }, id, w.process, w.rect, w.workspace));
                }
                self.show_agent(line, &mapping)?;
                Ok(via("overlay"))
            }
            Line::Click {
                x,
                y,
                button: lines::Button::Left,
                count: 1,
            } => {
                let mapping = self.mapping(c)?;
                let (x, y) = self.locate(&mapping, *x, *y)?;
                let window = self.target_window(&mapping, x, y)?;
                let Some(element) = self.desktop.element_at(&window, x, y)? else {
                    return Err(self.nothing_at(&window));
                };
                if element.secret || element.role == "field" {
                    return self.use_element(
                        &window,
                        &element,
                        &ElementAction::Focus,
                        Some((x, y)),
                    );
                }
                if let Some(ask) = self.ask_first(c, &window, &element)? {
                    return Ok(ask);
                }
                self.use_element(&window, &element, &ElementAction::Press, Some((x, y)))
            }
            Line::Scroll { x, y, dx, dy } => {
                let mapping = self.mapping(c)?;
                let (x, y) = self.locate(&mapping, *x, *y)?;
                let window = self.target_window(&mapping, x, y)?;
                self.show_agent(line, &mapping)?;
                let (key, amount, page) = match (dx.abs() > dy.abs(), *dx, *dy) {
                    (true, dx, _) => (
                        if dx > 0 { "right" } else { "left" },
                        mapping.length(dx.abs()),
                        40.0,
                    ),
                    (false, _, dy) => (
                        if dy > 0 { "pagedown" } else { "pageup" },
                        mapping.length(dy.abs()),
                        window.rect.h * 0.85,
                    ),
                };
                let times = (amount / page).round().clamp(1.0, 20.0) as u32;
                self.desktop
                    .press_in(&window, &[key.to_string()], times)
                    .map(via)
            }
            Line::Press { keys } => {
                if keys.iter().any(|k| k == "super") {
                    return Err("blocked_shortcut".into());
                }
                let window = self.typing_window()?;
                if let Some(ask) = self.ask_for_keys(c, &window, keys)? {
                    return Ok(ask);
                }
                let how = self.desktop.press_in(&window, keys, 1)?;
                self.keys_went_out(keys);
                Ok(via(how))
            }
            Line::Type { text } => {
                let window = self.typing_window()?;
                if text.trim().is_empty()
                    && let Some(ask) = self.ask_for_keys(c, &window, &["space".into()])?
                {
                    return Ok(ask);
                }
                self.desktop.type_in(&window, text).map(via)
            }
            Line::ReleaseAll | Line::Release { .. } | Line::ReleaseMouse { .. } => Ok(via("noop")),
            _ => Err("needs_drive".into()),
        }
    }

    /// Chrome and the apps built on it show no buttons until asked to.
    fn nothing_at(&mut self, window: &Window) -> String {
        let silent = self
            .desktop
            .elements(window)
            .is_ok_and(|all| all.is_empty());
        if silent {
            "no_elements_in_app"
        } else {
            "no_element_here"
        }
        .into()
    }

    fn target_window(&mut self, mapping: &Mapping, x: f64, y: f64) -> Result<Window, String> {
        if mapping.windows.is_none() {
            self.not_behind_the_panel(x, y)?;
        }
        let window = self.window_at(mapping, x, y);
        let on_top = match (&window, self.cfg.scope.app()) {
            // A dialog of the same app. Other apps may well be in front.
            (Some(shown), Some(_)) => {
                let beside = |w: &&Window| {
                    (w.process, w.workspace, w.display)
                        == (shown.process, shown.workspace, shown.display)
                };
                let windows = self.desktop.windows();
                let mut here = windows.iter().filter(beside);
                here.find(|w| w.rect.contains(x, y)).map(|w| w.id)
            }
            _ => window.as_ref().map(|w| w.id),
        };
        Self::still_on_top(mapping, x, y, on_top)?;
        let window = window.ok_or("no_element_here")?;
        if self.cfg.scope.allows(&window) {
            Ok(window)
        } else {
            Err("off_target_window".into())
        }
    }

    fn typing_window(&mut self) -> Result<Window, String> {
        if let Some(window) = self.aimed().filter(|w| self.cfg.scope.allows(w)) {
            return Ok(window);
        }
        if self.cfg.scope.app().is_none() {
            // Whatever is in front now is what the user is working in.
            return Err("stale_target: the window worked in is gone; open or click in one".into());
        }
        let window = self.starting_window();
        self.aim_at(window.as_ref());
        window.ok_or_else(|| "no_element_here: no window to type in".into())
    }

    fn drive(&mut self, c: &WireCommand, line: &Line) -> Result<Outcome, String> {
        if *line == Line::ReleaseAll {
            for button in [
                lines::Button::Left,
                lines::Button::Right,
                lines::Button::Middle,
            ] {
                let name = format!("mouse {}", button.name());
                if self.desktop.held().contains(&name) {
                    self.drive(c, &Line::ReleaseMouse { button })?;
                }
            }
            self.desktop.release_all();
            return Ok(via("virtual-input"));
        }
        let places: Vec<(i64, i64)> = match line {
            Line::Move { x, y } | Line::Click { x, y, .. } | Line::Scroll { x, y, .. } => {
                vec![(*x, *y)]
            }
            Line::Drag { x1, y1, x2, y2 } => vec![(*x1, *y1), (*x2, *y2)],
            _ => vec![],
        };
        // Keys do not depend on where things were in the picture.
        let mapping = if places.is_empty() {
            Mapping::default()
        } else {
            self.mapping(c)?
        };
        let events = plan::plan(line, &mapping)?;
        let mut spots = Vec::new();
        for (x, y) in &places {
            let (x, y) = self.locate(&mapping, *x, *y)?;
            let spot = self.drive_target(x, y)?;
            Self::still_on_top(&mapping, x, y, spot.window.map(|(id, _)| id))?;
            spots.push((x, y, spot));
        }
        let mut spots = spots.into_iter();
        let mut guard = Guard {
            typing_window: match self.cfg.scope {
                Scope::Window { id, .. } => Some(id),
                _ => None,
            },
            aimed_at: spots.next(),
            let_go: match spots.next() {
                Some((x, y, spot)) => LetGo::Over(x, y, spot),
                None => LetGo::Anywhere,
            },
            ..Default::default()
        };
        match line {
            // A drag presses where it starts.
            Line::Click { .. } | Line::Drag { .. } => {
                if let Some((x, y, spot)) = &guard.aimed_at
                    && let Some(ask) = self.ask_at(c, spot, *x, *y)?
                {
                    return Ok(ask);
                }
            }
            Line::HoldMouse { .. } => {
                let (x, y) = self.desktop.pointer().ok_or("input_failed: no pointer")?;
                let spot = self.drive_target(x, y)?;
                if let Some(ask) = self.ask_at(c, &spot, x, y)? {
                    return Ok(ask);
                }
                guard.aimed_at = Some((x, y, spot));
            }
            Line::ReleaseMouse { .. } => {
                let (x, y) = self.desktop.pointer().ok_or("input_failed: no pointer")?;
                guard.let_go = match self.drive_target(x, y) {
                    Ok(spot) => LetGo::Over(x, y, spot),
                    Err(_) => LetGo::Back,
                };
            }
            Line::Press { keys } => {
                guard.typing_in = self.check_keyboard(keys)?;
                if let Some(ask) = self.ask_for_active(c, keys)? {
                    return Ok(ask);
                }
            }
            Line::Hold { key } => {
                guard.typing_in = self.check_keyboard(std::slice::from_ref(key))?
            }
            Line::Type { text } => {
                self.check_text(text)?;
                guard.typing_in = self.check_keyboard(&[])?;
                if text.trim().is_empty()
                    && let Some(ask) = self.ask_for_active(c, &["space".into()])?
                {
                    return Ok(ask);
                }
            }
            _ => {}
        }
        if let Some((x, y, spot)) = &guard.aimed_at {
            self.mark(*x, *y, spot.window.map(|(id, _)| id))?;
            if self.drive_target(*x, *y)? != *spot {
                return Err("stale_target: the window changed".into());
            }
        }
        let how = self.desktop.post(&events, &guard)?;
        if matches!(line, Line::Drag { .. }) {
            self.show_agent(line, &mapping)?;
        }
        match line {
            Line::Press { keys } => self.keys_went_out(keys),
            Line::Click { .. } => (self.focus, self.tabbed) = (None, false),
            _ => {}
        }
        Ok(via(how))
    }

    fn ask_at(
        &mut self,
        c: &WireCommand,
        spot: &Spot,
        x: f64,
        y: f64,
    ) -> Result<Option<Outcome>, String> {
        let window = self.window(spot.window.map(|(id, _)| id));
        let element = match &window {
            // Apps without accessibility still work through the picture.
            Some(window) => match self.desktop.element_at(window, x, y) {
                Ok(found) => found,
                Err(_) => return self.ask_blindly(c, window),
            },
            None => None,
        };
        self.abort.check()?;
        match (window, element) {
            (Some(window), Some(element)) => self.ask_first(c, &window, &element),
            _ => self.nothing_to_ask(c),
        }
    }

    /// Nothing risky is there. But a yes to something that was there is not a
    /// yes to whatever took its place.
    fn nothing_to_ask(&self, c: &WireCommand) -> Result<Option<Outcome>, String> {
        match self.approved.get(&c.cmd_id) {
            Some(Some(_)) => Err("stale_target: what the user said yes to is gone".into()),
            _ => Ok(None),
        }
    }

    /// There may be something risky, but the app does not say.
    fn ask_blindly(&mut self, c: &WireCommand, window: &Window) -> Result<Option<Outcome>, String> {
        self.abort.check()?;
        let about = Seen::unreadable(window);
        let approved = self.approved.get(&c.cmd_id).and_then(Option::as_ref);
        let agreed = approved == Some(&about);
        let replaced = approved.is_some() && !agreed;
        if agreed || !self.cfg.confirmations || self.all_allowed && !replaced {
            return Ok(None);
        }
        self.ask_about(c, about, replaced).map(Some)
    }

    /// Enter and Space press the button that has the focus.
    fn ask_for_keys(
        &mut self,
        c: &WireCommand,
        window: &Window,
        keys: &[String],
    ) -> Result<Option<Outcome>, String> {
        let presses = |k: &String| matches!(k.as_str(), "return" | "space");
        if !keys.iter().any(presses) || !self.cfg.confirmations {
            return Ok(None);
        }
        let element = match self.desktop.focused(window) {
            Ok(found) => found,
            Err(e) if unread(&e) => return self.ask_blindly(c, window),
            Err(_) => {
                let known = self.focus.clone().filter(|(id, _)| *id == window.id);
                match known {
                    Some((_, handle)) => self.desktop.reread(window, &handle)?,
                    None if self.tabbed => return self.ask_blindly(c, window),
                    None => None,
                }
            }
        };
        self.abort.check()?;
        match element {
            // Text goes into a field, and what Enter sends is for the brain.
            Some(e) if e.role != "field" => self.ask_first(c, window, &e),
            _ => self.nothing_to_ask(c),
        }
    }

    fn ask_for_active(
        &mut self,
        c: &WireCommand,
        keys: &[String],
    ) -> Result<Option<Outcome>, String> {
        let active = self.desktop.active();
        match self.window(active) {
            Some(window) => self.ask_for_keys(c, &window, keys),
            None => self.nothing_to_ask(c),
        }
    }

    /// What these keys do to what is known about the focus.
    fn keys_went_out(&mut self, keys: &[String]) {
        if keys.iter().any(|k| k == "tab") {
            (self.focus, self.tabbed) = (None, true);
        }
    }

    /// The model cannot see what is there. The panel steps aside, and the next
    /// picture shows it.
    fn not_behind_the_panel(&mut self, x: f64, y: f64) -> Result<(), String> {
        if !self.desktop.own_panels().iter().any(|p| p.contains(x, y)) {
            return Ok(());
        }
        self.updates.push(Update::InTheWay { x, y });
        self.quiet_until = self.quiet_until.max(Instant::now() + STEP_ASIDE);
        Err("own_window".into())
    }

    fn drive_target(&mut self, x: f64, y: f64) -> Result<Spot, String> {
        self.not_behind_the_panel(x, y)?;
        let spot = self.desktop.spot(x, y)?;
        if let Some((process, _)) = self.cfg.scope.app()
            && (spot.covered || spot.window.is_none_or(|(_, owner)| owner != process))
        {
            return Err("off_target_window".into());
        }
        if let Scope::Window { id, .. } = self.cfg.scope
            && spot.window.map(|(w, _)| w) != Some(id)
        {
            return Err("off_target_window".into());
        }
        Ok(spot)
    }

    /// Keys that are down already are part of every shortcut.
    fn check_shortcut(&mut self, keys: &[String]) -> Result<(), String> {
        let mut all = self.desktop.held();
        all.retain(|k| !k.starts_with("mouse ") && !keys.contains(k));
        all.extend(keys.iter().cloned());
        if all.iter().any(|k| k == "super") || self.desktop.takes_shortcut(&all) {
            return Err("blocked_shortcut".into());
        }
        Ok(())
    }

    fn check_text(&mut self, text: &str) -> Result<(), String> {
        let held = self.desktop.held();
        if held
            .iter()
            .any(|k| matches!(k.as_str(), "ctrl" | "alt" | "super"))
        {
            return Err("blocked_shortcut: let go of the held keys before typing".into());
        }
        let letters: std::collections::BTreeSet<char> =
            text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        for letter in letters {
            let key = letter.to_ascii_lowercase().to_string();
            if letter.is_ascii_uppercase() {
                self.check_shortcut(&["shift".into(), key])?;
            } else {
                self.check_shortcut(&[key])?;
            }
        }
        Ok(())
    }

    /// The app that has the keyboard, when these keys may go to it.
    fn check_keyboard(&mut self, keys: &[String]) -> Result<Option<Process>, String> {
        if !keys.is_empty() {
            self.check_shortcut(keys)?;
        }
        let active = self.desktop.active();
        let window = self.window(active);
        if self.cfg.scope.app().is_some()
            && !window.as_ref().is_some_and(|w| self.cfg.scope.allows(w))
        {
            return Err("off_target_window: another app has the keyboard".into());
        }
        Ok(window.map(|w| w.process))
    }
}

/// Was there perhaps an element that the app did not tell about in time?
fn unread(error: &str) -> bool {
    error.starts_with("stale_target")
}

/// "chrome" names "Google Chrome".
fn same_name(asked: &str, app: &str) -> bool {
    let plain = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let (asked, app) = (plain(asked), plain(app));
    !asked.is_empty() && !app.is_empty() && (asked.contains(&app) || app.contains(&asked))
}
