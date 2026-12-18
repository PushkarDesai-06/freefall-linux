//! Wire types of `protocol/freefall-protocol.v1.json` (checked by `tests/spec.rs`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SESSION_PATH: &str = "/v1/session";

pub mod ev {
    pub const SESSION_CREATE: &str = "session.create";
    pub const INPUT_TEXT_APPEND: &str = "input.text.append";
    pub const COMMAND_RESULTS: &str = "computer.command.results";
    pub const INPUT_NACK: &str = "computer.input.nack";
    pub const TASK_ACTIVATE: &str = "task.activate";
    pub const TASK_DISMISS: &str = "task.dismiss";
    pub const TASK_FINISH: &str = "task.finish";
    pub const CONFIRM_REPLY: &str = "confirm.reply";
    pub const CLIENT_STATE: &str = "client.state";
    pub const FRAME_META: &str = "media.frame.meta";
    pub const AX_ELEMENTS: &str = "ax.elements";

    pub const SESSION_CREATED: &str = "session.created";
    pub const LABEL_UPDATED: &str = "computer.label.updated";
    pub const COMMANDS: &str = "computer.commands";
    pub const SAFETY_STARTED: &str = "computer.safety.started";
    pub const SAFETY_FINISHED: &str = "computer.safety.finished";
    pub const CONFIRM_REQUEST: &str = "confirm.request";
    pub const TASK_UPDATED: &str = "task.updated";
    pub const CLOCK_REPORT: &str = "clock.report";
    pub const ERROR: &str = "error";
}

pub const CLIENT_TO_BRAIN: [&str; 11] = [
    ev::SESSION_CREATE,
    ev::INPUT_TEXT_APPEND,
    ev::COMMAND_RESULTS,
    ev::INPUT_NACK,
    ev::TASK_ACTIVATE,
    ev::TASK_DISMISS,
    ev::TASK_FINISH,
    ev::CONFIRM_REPLY,
    ev::CLIENT_STATE,
    ev::FRAME_META,
    ev::AX_ELEMENTS,
];
pub const BRAIN_TO_CLIENT: [&str; 9] = [
    ev::SESSION_CREATED,
    ev::LABEL_UPDATED,
    ev::COMMANDS,
    ev::SAFETY_STARTED,
    ev::SAFETY_FINISHED,
    ev::CONFIRM_REQUEST,
    ev::TASK_UPDATED,
    ev::CLOCK_REPORT,
    ev::ERROR,
];

pub const AX_ELEMENTS_CAPABILITY: &str = "ax.elements";

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Plan every step, do nothing.
    #[default]
    DryRun,
    /// Act through accessibility and window keys. The pointer stays the user's.
    Background,
    /// Use the real pointer and keyboard.
    Drive,
    /// Answer, point and draw. Never act.
    Guide,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::DryRun, Mode::Background, Mode::Drive, Mode::Guide];

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::DryRun => "dry-run",
            Mode::Background => "background",
            Mode::Drive => "drive",
            Mode::Guide => "guide",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.as_str() == s)
    }

    pub fn acts(self) -> bool {
        matches!(self, Mode::Background | Mode::Drive)
    }
}

// ------------------------------------------------------------- app -> brain

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub width_pt: f64,
    pub height_pt: f64,
    pub scale: f64,
    pub origin: [f64; 2],
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct SessionCreate {
    pub client: String,
    pub displays: Vec<DisplayInfo>,
    pub modes: Vec<Mode>,
    pub mode: Mode,
    pub input_backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_app: Option<String>,
    pub capabilities: Vec<String>,
    pub drive_consent: bool,
    pub capture: &'static str,
    pub confirmations: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Exchange {
    pub user: String,
    pub did: String,
    /// What it wrote down to remember, from the screen or not.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub noted: String,
    pub answer: String,
    /// False when it was stopped or failed.
    pub ok: bool,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct InputTextAppend<'a> {
    pub text: &'a str,
    #[serde(skip_serializing_if = "<[Exchange]>::is_empty")]
    pub conversation: &'a [Exchange],
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct FrameMeta {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub display: u32,
    pub scale: f64,
    pub region: [f64; 4],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<u32>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct CommandResult {
    pub cmd_id: String,
    pub ok: bool,
    pub at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed: Option<Value>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct CommandResults {
    pub results: Vec<CommandResult>,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum NackScope {
    UserInput,
    Escape,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct InputNack {
    pub scope: NackScope,
    pub cmd_ids: Vec<String>,
    pub released: Vec<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ConfirmReply {
    pub confirm_id: String,
    pub approved: bool,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ClientState {
    pub held: Vec<String>,
    pub frontmost_app: Option<String>,
    /// None: not known right now.
    pub pointer: Option<Point>,
    pub drive_consent: bool,
    /// Workspaces and the apps on them; with a target app, only how crowded
    /// its own workspace is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspaces: Option<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Default)]
pub struct AxElement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// `Some(false)` when disabled, left out when enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct AxElements {
    pub table: String,
    pub frame_seq: u32,
    pub frame: [u32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<AxElement>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unchanged: Option<bool>,
}

#[derive(Serialize)]
struct Outgoing<'a, T: Serialize> {
    #[serde(rename = "type")]
    kind: &'a str,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<&'a str>,
    ts: f64,
    data: &'a T,
}

pub fn encode(
    kind: &str,
    session: Option<&str>,
    ts: f64,
    id: u64,
    data: &impl Serialize,
) -> String {
    let envelope = Outgoing {
        kind,
        id: format!("evt_{id:016x}"),
        session,
        ts,
        data,
    };
    serde_json::to_string(&envelope).expect("wire types serialize")
}

// ------------------------------------------------------------- brain -> app

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct SessionCreated {
    pub session: String,
    pub brain: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub decider: Option<String>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct LabelUpdated {
    pub label: String,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct ElementRef {
    pub table: String,
    pub n: u32,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct WireCommand {
    pub cmd_id: String,
    pub line: String,
    #[serde(default)]
    pub frame_seq: Option<u32>,
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default)]
    pub element: Option<ElementRef>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Commands {
    pub cmds: Vec<WireCommand>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct ConfirmRequest {
    pub confirm_id: String,
    #[serde(default)]
    pub cmd_id: Option<String>,
    pub summary: String,
    pub countdown_s: f64,
    /// What a final step does, in the model's words.
    #[serde(default)]
    pub purpose: Option<String>,
    /// The numbered element it is about.
    #[serde(default)]
    pub element: Option<ElementRef>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct TaskUpdated {
    pub task_id: Value,
    pub state: String,
    pub title: String,
    #[serde(default)]
    pub notes: Value,
}

impl TaskUpdated {
    pub fn last_note(&self) -> Option<&str> {
        self.notes
            .as_str()
            .or_else(|| self.notes.as_array()?.last()?.as_str())
    }
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct ErrorEvent {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BrainEvent {
    SessionCreated(SessionCreated),
    Label(LabelUpdated),
    Commands(Commands),
    ConfirmRequest(ConfirmRequest),
    TaskUpdated(TaskUpdated),
    Error(ErrorEvent),
    /// Safety and timing reports: nothing for the app to do.
    Report,
}

#[derive(Deserialize)]
struct Incoming {
    #[serde(rename = "type")]
    kind: String,
    data: Value,
}

impl BrainEvent {
    pub fn parse(text: &str) -> Result<BrainEvent, String> {
        let Incoming { kind, data } =
            serde_json::from_str(text).map_err(|e| format!("bad envelope: {e}"))?;
        fn read<T: serde::de::DeserializeOwned>(kind: &str, data: Value) -> Result<T, String> {
            serde_json::from_value(data).map_err(|e| format!("bad {kind}: {e}"))
        }
        Ok(match kind.as_str() {
            ev::SESSION_CREATED => BrainEvent::SessionCreated(read(&kind, data)?),
            ev::LABEL_UPDATED => BrainEvent::Label(read(&kind, data)?),
            ev::COMMANDS => BrainEvent::Commands(read(&kind, data)?),
            ev::CONFIRM_REQUEST => BrainEvent::ConfirmRequest(read(&kind, data)?),
            ev::TASK_UPDATED => BrainEvent::TaskUpdated(read(&kind, data)?),
            ev::ERROR => BrainEvent::Error(read(&kind, data)?),
            ev::SAFETY_STARTED | ev::SAFETY_FINISHED | ev::CLOCK_REPORT => BrainEvent::Report,
            other => return Err(format!("unknown event {other}")),
        })
    }
}
