//! Everything a session needs from the desktop. `crates/app` implements it
//! for Hyprland; `fakes` implements it for tests.

use crate::plan::InputEvent;
use crate::protocol::DisplayInfo;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn union(self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect {
            x,
            y,
            w: (self.x + self.w).max(o.x + o.w) - x,
            h: (self.y + self.h).max(o.y + o.h) - y,
        }
    }
}

/// One running program. A pid can be reused, so its start time goes with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Process {
    pub pid: u32,
    pub started: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: WindowId,
    pub process: Process,
    /// The app's name as its launcher shows it, e.g. "Text Editor".
    pub app: String,
    pub title: String,
    pub rect: Rect,
    pub display: u32,
    /// On a workspace that is showing right now.
    pub visible: bool,
    pub workspace: i64,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub size: [u32; 2],
}

/// Where an element lives, opaque to the session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Handle(pub String);

/// One accessibility element, in desktop points.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    pub handle: Handle,
    /// button, field, link, tab, menuitem, cell, row, checkbox, radio,
    /// combobox, slider, text, image, group or window.
    pub role: &'static str,
    pub name: String,
    pub description: String,
    pub value: Option<String>,
    pub enabled: bool,
    /// A password field: never listed, never read.
    pub secret: bool,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ElementAction {
    Press,
    Focus,
    Insert(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    /// The window to work in from now on, once it is there.
    pub window: Option<WindowId>,
}

/// What a click at one place would reach.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spot {
    pub window: Option<(WindowId, Process)>,
    /// Bars, notifications and launchers above it, the topmost first or last
    /// but always in the same order.
    pub layers: Vec<u64>,
    /// One of them surely takes the click. A layer as large as the screen may
    /// let it through, like the frame some desktops draw around everything.
    pub covered: bool,
}

/// Where a button that is down may be let go.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum LetGo {
    #[default]
    Anywhere,
    /// Only when the pointer is still over this.
    Over(f64, f64, Spot),
    /// Not where the pointer is now.
    Back,
}

/// What has to be true still at the moment input goes out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Guard {
    /// Every key must go to this app.
    pub typing_in: Option<Process>,
    /// Browsers may share a process across independent windows.
    pub typing_window: Option<WindowId>,
    /// A button press or the wheel at this place must reach this.
    pub aimed_at: Option<(f64, f64, Spot)>,
    /// When it may not be let go, the pointer returns to where the button
    /// went down, so that nothing is dropped on a stranger.
    pub let_go: LetGo,
}

/// Errors are the codes in `x-client-errors` of the protocol file, optionally
/// followed by ": detail".
pub trait Desktop {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    fn displays(&mut self) -> Vec<DisplayInfo>;
    /// Forget whatever belonged to the last task.
    fn new_task(&mut self) {}
    /// A question is open, so the mouse is the user's until it is answered.
    fn user_turn(&mut self, _on: bool) {}
    /// Drive mode: wait until the user's hand has left the mouse. Comes before
    /// looking at what is under the pointer, so that the look is fresh.
    fn wait_for_turn(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Show the target before dispatch. False delegates to the session event stream.
    fn indicate(&mut self, _x: f64, _y: f64, _window: Option<WindowId>) -> Result<bool, String> {
        Ok(false)
    }
    fn spot(&mut self, x: f64, y: f64) -> Result<Spot, String>;
    /// Topmost first.
    fn windows(&mut self) -> Vec<Window>;
    fn active(&mut self) -> Option<WindowId>;
    fn pointer(&mut self) -> Option<(f64, f64)>;
    /// Freefall's own panels on screen.
    fn own_panels(&mut self) -> Vec<Rect>;
    fn running(&self, process: Process) -> bool;

    fn capture_display(&mut self, display: u32) -> Result<Frame, String>;
    /// Only these windows' own pixels, over black.
    fn capture_windows(&mut self, windows: &[Window], region: Rect) -> Result<Frame, String>;

    /// The elements of one process in one window, controls first.
    fn elements(&mut self, window: &Window) -> Result<Vec<Element>, String>;
    /// The element a click at this place would reach. An error that starts with
    /// `stale_target` means that there may be one but it could not be read.
    fn element_at(&mut self, window: &Window, x: f64, y: f64) -> Result<Option<Element>, String>;
    /// The element that has the keyboard focus in this window, None when the app
    /// has none or does not tell. `focus_unknown` when it should have told, as
    /// for a window in the background.
    fn focused(&mut self, window: &Window) -> Result<Option<Element>, String>;
    /// The element as it is now, or None when it is gone.
    fn reread(&mut self, window: &Window, handle: &Handle) -> Result<Option<Element>, String>;
    fn act(
        &mut self,
        window: &Window,
        element: &Element,
        action: &ElementAction,
    ) -> Result<&'static str, String>;

    /// Would the desktop itself take this shortcut?
    fn takes_shortcut(&mut self, keys: &[String]) -> bool;
    /// Keys for one window, whichever window has the focus.
    fn press_in(
        &mut self,
        window: &Window,
        keys: &[String],
        times: u32,
    ) -> Result<&'static str, String>;
    fn type_in(&mut self, window: &Window, text: &str) -> Result<&'static str, String>;

    /// Real pointer and keyboard input (Drive mode). `guard` is checked right
    /// before every key and button. After an error the session lets go of
    /// everything.
    fn post(&mut self, events: &[InputEvent], guard: &Guard) -> Result<&'static str, String>;
    /// Keys and buttons held down by `post`.
    fn held(&self) -> Vec<String>;
    /// Lets go of everything and says what that was. A drag is called off: it
    /// goes back to where it began first.
    fn release_all(&mut self) -> Vec<String>;

    fn focus(&mut self, window: &Window) -> Result<(), String>;
    /// Launch an app or folder, or find its window. `focus`: bring it to the
    /// user as well (Drive mode).
    fn open(&mut self, name: &str, focus: bool) -> Result<Opened, String>;

    /// Every window, as `windows` gives them, or why the desktop would not
    /// say. Decisions about whose windows are where use this: an empty list
    /// must mean no windows, never an unanswered question.
    fn every_window(&mut self) -> Result<Vec<Window>, String> {
        Ok(self.windows())
    }
    /// The workspace each display shows now: (display, workspace).
    fn shown_workspaces(&mut self) -> Result<Vec<(u32, i64)>, String>;
    /// How many other windows share a group (tabs of windows) with this
    /// one. Moving a grouped window to another workspace moves its group.
    fn grouped_with(&mut self, _window: &Window) -> Result<usize, String> {
        Ok(0)
    }
    /// Show this workspace, made if it is not there yet.
    fn show_workspace(&mut self, workspace: i64) -> Result<(), String>;
    /// Put one window on another workspace and nothing else. `follow`: show
    /// that workspace as well (Drive mode).
    fn move_to_workspace(
        &mut self,
        window: &Window,
        workspace: i64,
        follow: bool,
    ) -> Result<(), String>;
}
