//! A scripted desktop that records what would have been done to it.

use std::cell::RefCell;
use std::rc::Rc;

use crate::abort::{Abort, StopReason};
use crate::desktop::*;
use crate::plan::InputEvent;
use crate::protocol::DisplayInfo;

/// 1280x800: white with a blue block in the middle.
pub const FRAME: &[u8] = include_bytes!("../fixtures/frame.jpg");
pub const FRAME_SIZE: [u32; 2] = [1280, 800];

#[derive(Default)]
pub struct State {
    pub windows: Vec<Window>,
    pub active: Option<WindowId>,
    pub elements: Vec<Element>,
    pub focused: Option<Handle>,
    pub panels: Vec<Rect>,
    pub gone: Vec<Process>,
    pub lost_pointer: bool,
    pub shortcuts: Vec<Vec<String>>,
    pub apps: Vec<(String, WindowId)>,
    /// Everything done, as text, in order.
    pub log: Vec<String>,
    pub held: Vec<String>,
    /// Stop from inside the next `post`, as Esc twice in a drag does.
    pub interrupt_next_post: Option<StopReason>,
    /// Another window takes the keyboard during the next `post`.
    pub focus_moves_to: Option<WindowId>,
    /// This opens on top of everything during the next `post`.
    pub opens: Option<Window>,
    /// Notifications and bars.
    pub layers: Vec<Rect>,
    /// The app does not answer questions about its elements.
    pub busy_app: bool,
    pub captures: Vec<String>,
    /// Changes the JPEG bytes, as a changed screen does.
    pub screen: u8,
    /// The workspace display 0 shows.
    pub shown: i64,
    /// The desktop does not answer which windows are where.
    pub layout_unknown: bool,
    /// Windows in a group, with how many others share it.
    pub grouped: Vec<(WindowId, usize)>,
    /// A workspace made by a move opens on this display.
    pub new_workspaces_on: Option<u32>,
    /// Takes the place of the window with its id during the next move.
    pub after_move: Option<Window>,
}

#[derive(Clone, Default)]
pub struct FakeDesktop {
    pub state: Rc<RefCell<State>>,
    pub abort: Abort,
}

pub const SCREEN: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 1280.0,
    h: 800.0,
};

pub fn window(id: u64, pid: u32, app: &str, rect: Rect) -> Window {
    Window {
        id: WindowId(id),
        process: Process { pid, started: 1 },
        app: app.into(),
        title: app.into(),
        rect,
        display: 0,
        visible: true,
        workspace: 1,
    }
}

pub fn element(id: &str, role: &'static str, name: &str, rect: Rect) -> Element {
    Element {
        handle: Handle(id.into()),
        role,
        name: name.into(),
        enabled: true,
        rect,
        ..Default::default()
    }
}

impl FakeDesktop {
    fn frame(&self, what: String) -> Frame {
        let mut s = self.state.borrow_mut();
        s.captures.push(what);
        let mut jpeg = FRAME.to_vec();
        if s.screen > 0 {
            // A JPEG comment: other bytes, same picture.
            jpeg.splice(2..2, [0xff, 0xfe, 0, 3, s.screen]);
        }
        Frame {
            jpeg,
            size: FRAME_SIZE,
        }
    }

    fn log(&self, what: String) {
        self.state.borrow_mut().log.push(what);
    }
}

impl Desktop for FakeDesktop {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn displays(&mut self) -> Vec<DisplayInfo> {
        vec![DisplayInfo {
            id: 0,
            width_pt: SCREEN.w,
            height_pt: SCREEN.h,
            scale: 1.0,
            origin: [0.0, 0.0],
        }]
    }
    fn windows(&mut self) -> Vec<Window> {
        self.state.borrow().windows.clone()
    }
    fn active(&mut self) -> Option<WindowId> {
        self.state.borrow().active
    }
    fn pointer(&mut self) -> Option<(f64, f64)> {
        (!self.state.borrow().lost_pointer).then_some((5.0, 6.0))
    }
    fn own_panels(&mut self) -> Vec<Rect> {
        self.state.borrow().panels.clone()
    }
    fn running(&self, process: Process) -> bool {
        !self.state.borrow().gone.contains(&process)
    }
    fn capture_display(&mut self, display: u32) -> Result<Frame, String> {
        Ok(self.frame(format!("display {display}")))
    }
    fn capture_windows(&mut self, windows: &[Window], _region: Rect) -> Result<Frame, String> {
        Ok(self.frame(format!(
            "windows {:?}",
            windows.iter().map(|w| w.id.0).collect::<Vec<_>>()
        )))
    }
    fn elements(&mut self, _window: &Window) -> Result<Vec<Element>, String> {
        Ok(self.state.borrow().elements.clone())
    }
    fn element_at(&mut self, _window: &Window, x: f64, y: f64) -> Result<Option<Element>, String> {
        if self.state.borrow().busy_app {
            return Err("stale_target: the app does not answer".into());
        }
        Ok(self
            .state
            .borrow()
            .elements
            .iter()
            .find(|e| e.rect.contains(x, y))
            .cloned())
    }
    fn focused(&mut self, window: &Window) -> Result<Option<Element>, String> {
        let s = self.state.borrow();
        if s.active != Some(window.id) {
            return Err("focus_unknown".into());
        }
        let has_it = |e: &&Element| Some(&e.handle) == s.focused.as_ref();
        Ok(s.elements.iter().find(has_it).cloned())
    }
    fn reread(&mut self, _window: &Window, handle: &Handle) -> Result<Option<Element>, String> {
        Ok(self
            .state
            .borrow()
            .elements
            .iter()
            .find(|e| e.handle == *handle)
            .cloned())
    }
    fn act(
        &mut self,
        window: &Window,
        element: &Element,
        action: &ElementAction,
    ) -> Result<&'static str, String> {
        let (what, how) = match action {
            ElementAction::Press => ("press".to_string(), "ax-press"),
            ElementAction::Focus => ("focus".to_string(), "ax-focus"),
            ElementAction::Insert(text) => (format!("insert {text:?} into"), "ax-insert"),
        };
        self.log(format!("{what} {} in {}", element.name, window.app));
        Ok(how)
    }
    fn takes_shortcut(&mut self, keys: &[String]) -> bool {
        self.state.borrow().shortcuts.iter().any(|s| s == keys)
    }
    fn press_in(
        &mut self,
        window: &Window,
        keys: &[String],
        times: u32,
    ) -> Result<&'static str, String> {
        self.log(format!(
            "keys {} x{times} in {}",
            keys.join("+"),
            window.app
        ));
        Ok("window-keys")
    }
    fn type_in(&mut self, window: &Window, text: &str) -> Result<&'static str, String> {
        self.log(format!("type {text:?} in {}", window.app));
        Ok("window-keys")
    }
    fn spot(&mut self, x: f64, y: f64) -> Result<Spot, String> {
        let s = self.state.borrow();
        let hit = |r: &Rect| r.contains(x, y);
        let window = s.windows.iter().find(|w| w.visible && hit(&w.rect));
        let layers: Vec<u64> = (0..s.layers.len())
            .filter(|i| hit(&s.layers[*i]))
            .map(|i| i as u64)
            .collect();
        Ok(Spot {
            window: window.map(|w| (w.id, w.process)),
            covered: layers.iter().any(|i| s.layers[*i as usize] != SCREEN),
            layers,
        })
    }
    fn post(&mut self, events: &[InputEvent], guard: &Guard) -> Result<&'static str, String> {
        for event in events {
            let opens = self.state.borrow_mut().opens.take();
            if let Some(window) = opens {
                self.state.borrow_mut().windows.insert(0, window);
            }
            let presses = matches!(event, InputEvent::ButtonDown(_) | InputEvent::Scroll { .. });
            if presses
                && let Some((x, y, spot)) = &guard.aimed_at
                && self.spot(*x, *y)? != *spot
            {
                return Err("stale_target: something else is there now".into());
            }
            if matches!(event, InputEvent::ButtonUp(_)) {
                let back = match &guard.let_go {
                    LetGo::Anywhere => false,
                    LetGo::Over(x, y, spot) => self.spot(*x, *y)? != *spot,
                    LetGo::Back => true,
                };
                if back {
                    self.log("back to where it began".into());
                    return Err("off_target_window: nothing was dropped".into());
                }
            }
            let interrupt = self.state.borrow_mut().interrupt_next_post.take();
            if let Some(reason) = interrupt {
                self.abort.trip(reason);
            }
            self.abort.check()?;
            let mut s = self.state.borrow_mut();
            if let Some(next) = s.focus_moves_to.take() {
                s.active = Some(next);
            }
            let has_keyboard = s.windows.iter().find(|w| Some(w.id) == s.active);
            if guard.typing_in.is_some() && has_keyboard.map(|w| w.process) != guard.typing_in {
                return Err("off_target_window: another app took the keyboard".into());
            }
            match event {
                InputEvent::KeyDown(key) => s.held.push(key.clone()),
                InputEvent::KeyUp(key) => s.held.retain(|k| k != key),
                InputEvent::ButtonDown(b) => s.held.push(format!("mouse {}", b.name())),
                InputEvent::ButtonUp(b) => s.held.retain(|k| *k != format!("mouse {}", b.name())),
                InputEvent::Pause { .. } => continue,
                _ => {}
            }
            s.log.push(event.to_string());
        }
        Ok("virtual-input")
    }
    fn held(&self) -> Vec<String> {
        self.state.borrow().held.clone()
    }
    fn release_all(&mut self) -> Vec<String> {
        let held = std::mem::take(&mut self.state.borrow_mut().held);
        if held.iter().any(|h| h.starts_with("mouse ")) {
            self.log("back to where it began".into());
        }
        held
    }
    fn focus(&mut self, window: &Window) -> Result<(), String> {
        self.state.borrow_mut().active = Some(window.id);
        Ok(())
    }
    fn open(&mut self, name: &str, focus: bool) -> Result<Opened, String> {
        let found = self
            .state
            .borrow()
            .apps
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, id)| *id);
        let window = Some(found.ok_or("open_not_found")?);
        self.log(format!("open {name}"));
        if focus {
            self.state.borrow_mut().active = window;
        }
        Ok(Opened { window })
    }
    fn every_window(&mut self) -> Result<Vec<Window>, String> {
        if self.state.borrow().layout_unknown {
            return Err("no answer".into());
        }
        Ok(self.windows())
    }
    fn shown_workspaces(&mut self) -> Result<Vec<(u32, i64)>, String> {
        Ok(vec![(0, self.state.borrow().shown.max(1))])
    }
    fn grouped_with(&mut self, window: &Window) -> Result<usize, String> {
        let s = self.state.borrow();
        let group = s.grouped.iter().find(|(id, _)| *id == window.id);
        Ok(group.map_or(0, |(_, others)| *others))
    }
    fn show_workspace(&mut self, workspace: i64) -> Result<(), String> {
        self.log(format!("show workspace {workspace}"));
        let mut s = self.state.borrow_mut();
        s.shown = workspace;
        for w in &mut s.windows {
            w.visible = w.workspace == workspace;
        }
        Ok(())
    }
    fn move_to_workspace(
        &mut self,
        window: &Window,
        workspace: i64,
        follow: bool,
    ) -> Result<(), String> {
        let how = if follow { "" } else { " quietly" };
        self.log(format!("move {} to workspace {workspace}{how}", window.app));
        let moved = {
            let mut s = self.state.borrow_mut();
            let held = s.windows.iter().find(|w| w.workspace == workspace);
            let display = match (held, s.new_workspaces_on) {
                (Some(w), _) => Some(w.display),
                (None, on) => on,
            };
            let w = s.windows.iter_mut().find(|w| w.id == window.id);
            w.map(|w| {
                w.workspace = workspace;
                w.display = display.unwrap_or(w.display);
            })
            .is_some()
        };
        if !moved {
            return Err("stale_target: the window is gone".into());
        }
        let replaced = self.state.borrow_mut().after_move.take();
        if let Some(new) = replaced {
            let mut s = self.state.borrow_mut();
            match s.windows.iter_mut().find(|w| w.id == new.id) {
                Some(old) => *old = new,
                None => s.windows.push(new),
            }
        }
        if follow {
            return self.show_workspace(workspace);
        }
        let mut s = self.state.borrow_mut();
        let shown = s.shown.max(1);
        for w in &mut s.windows {
            w.visible = w.workspace == shown;
        }
        Ok(())
    }
}
