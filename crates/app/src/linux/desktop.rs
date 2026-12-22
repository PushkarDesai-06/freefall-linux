//! The Linux desktop as a session sees it: Hyprland for windows and window
//! keys, AT-SPI for buttons and fields, Wayland for pictures and Drive input.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use freefall_core::abort::{Abort, INTERRUPTED};
use freefall_core::desktop::*;
use freefall_core::plan::InputEvent;
use freefall_core::protocol::DisplayInfo;

use super::access::{Access, Awake, Inserted};
use super::apps::{App, Apps, Launch, Target};
use super::hypr::{Bind, Client, Hypr, Monitor};
use super::keys::{self, Layout};
use super::monitor::Hands;
use super::picture::{Picture, compose, sent_size};
use super::process;
use super::wayland::{Checks, Wayland};

pub const PANEL_NAMESPACE: &str = "freefall-panel";
/// The window's thread has the agent's marker on the screen.
pub static MARKER_SHOWS: AtomicBool = AtomicBool::new(false);
/// For a marker that is late to go, and then for the screen to show that.
const MARKER_PATIENCE: Duration = Duration::from_secs(1);
const REDRAWN: Duration = Duration::from_millis(50);
const PANEL_COVER: [u8; 3] = [0x2a, 0x2d, 0x36];
const OPEN_LIMIT: Duration = Duration::from_secs(10);
const KEYS_AT_ONCE: usize = 10;
/// The compositor reports whole points.
const POINTER_SLACK: f64 = 2.0;
const UNSURE: &str = "input_failed: the app did not say whether it took the text; look first";
const UNTYPABLE: &str = "not_editable: this keyboard layout cannot type that text";
/// For a file manager to open a window before one it has is looked at.
const OWN_WINDOW: Duration = Duration::from_millis(1200);

fn wait_for_marker() -> Result<(), String> {
    if !MARKER_SHOWS.load(Ordering::SeqCst) {
        return Ok(());
    }
    let end = Instant::now() + MARKER_PATIENCE;
    while MARKER_SHOWS.load(Ordering::SeqCst) {
        if Instant::now() >= end {
            return Err("Freefall's window does not answer".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(REDRAWN);
    Ok(())
}

pub struct Linux {
    hypr: Hypr,
    wayland: Wayland,
    access: Option<Access>,
    awake: Awake,
    apps: Apps,
    binds: Vec<Bind>,
    layout: Option<(String, u32, Layout)>,
    /// The field last put to use, for apps that only call a field focused
    /// while their window is.
    field: Option<(WindowId, Element)>,
    /// Set while the agent may use the mouse and keyboard.
    hands: Option<Hands>,
    last_heard: Instant,
    abort: Abort,
}

impl Linux {
    pub fn connect(abort: Abort) -> Result<Linux, String> {
        let hypr = Hypr::connect()?;
        if !hypr.uses_lua() {
            return Err("Freefall needs Hyprland 0.56 or newer with a Lua configuration".into());
        }
        Ok(Linux {
            wayland: Wayland::connect()?,
            awake: Awake::wake(),
            // Without it the agent still works through the keyboard.
            access: Access::connect(abort.clone()).ok(),
            apps: Apps::installed(),
            binds: hypr.binds().unwrap_or_default(),
            hypr,
            layout: None,
            field: None,
            hands: None,
            last_heard: Instant::now(),
            abort,
        })
    }

    fn monitors(&self) -> Vec<Monitor> {
        self.hypr.monitors().unwrap_or_default()
    }

    fn places(&self) -> Vec<(String, Rect)> {
        self.monitors()
            .into_iter()
            .map(|m| (m.name.clone(), m.rect()))
            .collect()
    }

    fn window(&self, client: &Client, visible: bool) -> Option<Window> {
        let pid = u32::try_from(client.pid).ok()?;
        let app = self
            .apps
            .of_window(&client.class, &client.initial_class)
            .map(|a| a.name.clone());
        Some(Window {
            id: client.id()?,
            process: process::of(pid)?,
            app: app.unwrap_or_else(|| client.class.clone()),
            title: client.title.clone(),
            rect: client.rect(),
            display: u32::try_from(client.monitor).unwrap_or(0),
            visible,
            workspace: client.workspace.id,
        })
    }

    /// Drive mode: take turns with the user. None: never touch the mouse.
    pub fn drive(&mut self, hands: Option<Hands>) {
        self.hands = hands;
        self.user_turn(false);
    }

    fn access(&mut self) -> Result<&mut Access, String> {
        if self.last_heard.elapsed() > Duration::from_secs(2) {
            // The bus restarts now and then, with a new address.
            self.access = self.access.take().filter(Access::alive);
            self.last_heard = Instant::now();
        }
        if self.access.is_none() {
            self.access = Some(Access::connect(self.abort.clone())?);
            self.awake.again();
        }
        let active = self.hypr.active();
        let access = self.access.as_mut().ok_or("no accessibility")?;
        access.active = active;
        Ok(access)
    }

    fn layout(&mut self) -> &Layout {
        let group = self.hypr.layout_index();
        let keymap = self.wayland.keymap().unwrap_or_default();
        let current = self
            .layout
            .as_ref()
            .is_some_and(|(text, g, _)| *text == keymap && *g == group);
        if !current {
            let layout = Layout::from_keymap(&keymap, group).unwrap_or_else(Layout::us);
            self.layout = Some((keymap, group, layout));
        }
        &self.layout.as_ref().expect("just set").2
    }

    fn strokes(&mut self, text: &str) -> Option<Vec<(u32, String)>> {
        let layout = self.layout();
        text.chars()
            .map(|c| {
                layout
                    .char(c)
                    .map(|(code, mods)| (code, keys::modifier_names(mods)))
            })
            .collect()
    }

    fn still_there(&mut self, window: WindowId) -> bool {
        self.windows().iter().any(|w| w.id == window)
    }

    fn send(&mut self, window: &Window, strokes: &[(u32, String)]) -> Result<&'static str, String> {
        for batch in strokes.chunks(KEYS_AT_ONCE) {
            if !self.hypr.owns(window.id, window.process) {
                return Err("stale_target: that window is gone".into());
            }
            self.abort.check()?;
            self.hypr
                .send_keys(window.id, batch)
                .map_err(|e| format!("input_failed: {e}"))?;
            if strokes.len() > KEYS_AT_ONCE {
                self.abort.sleep(Duration::from_millis(12))?;
            }
        }
        Ok("window-keys")
    }

    /// Waits for a window `wanted` recognises. Other windows may well open in
    /// the meantime; they are none of this task's business.
    fn new_window(
        &self,
        before: &[Window],
        wanted: impl Fn(&Client) -> bool,
        reused: impl Fn(&Client) -> bool,
    ) -> Result<Option<WindowId>, String> {
        let began = Instant::now();
        while began.elapsed() < OPEN_LIMIT {
            self.abort.sleep(Duration::from_millis(60))?;
            let clients = self.hypr.clients(&self.monitors()).unwrap_or_default();
            let fresh = |c: &Client| c.id().is_some_and(|id| before.iter().all(|w| w.id != id));
            if let Some((client, _)) = clients.iter().find(|(c, _)| fresh(c) && wanted(c)) {
                return Ok(client.id());
            }
            if began.elapsed() > OWN_WINDOW
                && let Some((client, _)) = clients.iter().find(|(c, _)| reused(c))
            {
                return Ok(client.id());
            }
        }
        Ok(None)
    }
}

/// Is this a window of `app`, by its class or by how it was started? What a
/// program starts inherits the note about how it was started itself.
fn opened_by(apps: &Apps, app: &App, client: &Client) -> bool {
    let started_from = || {
        let file = process::desktop_file(u32::try_from(client.pid).ok()?)?;
        let name = Path::new(&file).file_stem()?.to_str()?.to_string();
        Some(name == app.id && !apps.belongs_to_another(app, &client.class))
    };
    apps.owns(app, &client.class, &client.initial_class) || started_from().unwrap_or(false)
}

/// The app this desktop opens folders with.
fn folder_app() -> Option<String> {
    let mut ask = Command::new("xdg-mime");
    let answer = ask
        .args(["query", "default", "inode/directory"])
        .output()
        .ok()?;
    let name = String::from_utf8(answer.stdout).ok()?;
    name.trim().strip_suffix(".desktop").map(str::to_string)
}

/// One word of a `sh` command line.
fn shell_word(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

impl Desktop for Linux {
    fn name(&self) -> &'static str {
        "hyprland"
    }

    fn displays(&mut self) -> Vec<DisplayInfo> {
        let info = |m: Monitor| {
            let r = m.rect();
            let id = u32::try_from(m.id).ok()?;
            Some(DisplayInfo {
                id,
                width_pt: r.w,
                height_pt: r.h,
                scale: m.scale,
                origin: [r.x, r.y],
            })
        };
        self.monitors().into_iter().filter_map(info).collect()
    }

    fn new_task(&mut self) {
        self.field = None;
    }

    fn user_turn(&mut self, on: bool) {
        match &self.hands {
            Some(hands) if on => hands.user(),
            Some(hands) => hands.agent(),
            None => {}
        }
    }

    fn wait_for_turn(&mut self) -> Result<(), String> {
        let hands = self
            .hands
            .as_ref()
            .ok_or("input_failed: not in Drive mode")?;
        let wait = hands.wait().ok_or("input_failed: it is the user's turn")?;
        self.abort.sleep(wait)
    }

    fn indicate(&mut self, x: f64, y: f64, window: Option<WindowId>) -> Result<bool, String> {
        if let Some(id) = window {
            let spot = self.spot(x, y)?;
            if spot.covered || spot.window.map(|(w, _)| w) != Some(id) {
                // Never draw over an unrelated app when the target is behind it.
                crate::ui::no_target();
                return Ok(true);
            }
        }
        crate::ui::indicate(x, y, &self.abort)?;
        Ok(true)
    }

    fn spot(&mut self, x: f64, y: f64) -> Result<Spot, String> {
        self.hypr.spot(x, y, PANEL_NAMESPACE)
    }

    fn windows(&mut self) -> Vec<Window> {
        let clients = self.hypr.clients(&self.monitors()).unwrap_or_default();
        clients
            .iter()
            .filter_map(|(client, visible)| self.window(client, *visible))
            .collect()
    }

    /// Hidden windows too, and none left out: a window that cannot be
    /// told apart from others fails the whole answer.
    fn every_window(&mut self) -> Result<Vec<Window>, String> {
        let clients = self.hypr.every_client(&self.hypr.monitors()?)?;
        clients
            .iter()
            .map(|(client, visible)| {
                self.window(client, *visible)
                    .ok_or_else(|| "could not tell which program owns a window".to_string())
            })
            .collect()
    }

    fn active(&mut self) -> Option<WindowId> {
        self.hypr.active()
    }

    fn pointer(&mut self) -> Option<(f64, f64)> {
        self.hypr.cursor()
    }

    fn own_panels(&mut self) -> Vec<Rect> {
        self.hypr.own_layers(PANEL_NAMESPACE)
    }

    fn running(&self, p: Process) -> bool {
        process::of(p.pid) == Some(p)
    }

    fn capture_display(&mut self, display: u32) -> Result<Frame, String> {
        if self.hypr.locked() {
            return Err("the screen is locked".into());
        }
        let monitor = self
            .monitors()
            .into_iter()
            .find(|m| m.id == display as i64)
            .ok_or("that display is gone")?;
        wait_for_marker()?;
        let picture = self.wayland.capture_screen(&monitor.name)?;
        let (w, h) = sent_size(picture.width as f64, picture.height as f64);
        let mut picture = picture.scaled(w, h);
        // The panel is not part of the user's screen, and its own changes
        // must not look like an app reacting.
        let place = monitor.rect();
        let scale = w as f64 / place.w;
        for panel in self.own_panels() {
            let edge = |from: f64, start: f64| ((from - start) * scale).round() as i64;
            let (left, top) = (edge(panel.x, place.x), edge(panel.y, place.y));
            let (right, bottom) = (
                edge(panel.x + panel.w, place.x),
                edge(panel.y + panel.h, place.y),
            );
            let cover = Picture::plain(
                (right - left).max(0) as usize,
                (bottom - top).max(0) as usize,
                PANEL_COVER,
            );
            picture.paste(&cover, left, top);
        }
        picture.into_frame()
    }

    fn capture_windows(&mut self, windows: &[Window], region: Rect) -> Result<Frame, String> {
        if self.hypr.locked() {
            return Err("the screen is locked".into());
        }
        let mut parts = Vec::new();
        for window in windows {
            // Its address may belong to another app's window by now.
            let owned = |desktop: &Linux| desktop.hypr.owns(window.id, window.process);
            if !owned(self) {
                continue;
            }
            match self.wayland.capture_window(window.id.0) {
                Ok(picture) if owned(self) => parts.push((window.rect, picture)),
                Ok(_) => {}
                Err(_) if windows.len() > 1 && !self.still_there(window.id) => {}
                Err(e) => return Err(e),
            }
        }
        if parts.is_empty() {
            return Err("that window is gone".into());
        }
        compose(&parts, region).into_frame()
    }

    fn elements(&mut self, window: &Window) -> Result<Vec<Element>, String> {
        self.access()?.elements(window)
    }

    fn element_at(&mut self, window: &Window, x: f64, y: f64) -> Result<Option<Element>, String> {
        self.access()?.element_at(window, x, y)
    }

    fn focused(&mut self, window: &Window) -> Result<Option<Element>, String> {
        self.access()?.focused(window)
    }

    fn reread(&mut self, window: &Window, handle: &Handle) -> Result<Option<Element>, String> {
        self.access()?.reread(window, handle)
    }

    fn act(
        &mut self,
        window: &Window,
        element: &Element,
        action: &ElementAction,
    ) -> Result<&'static str, String> {
        self.abort.check()?;
        match action {
            ElementAction::Focus => {
                let focused = self.access()?.focus(&element.handle);
                self.field = focused.then(|| (window.id, element.clone()));
                if focused {
                    Ok("ax-focus")
                } else {
                    Err("no_element_here: it cannot be focused".into())
                }
            }
            ElementAction::Press => {
                self.field = None;
                if self.access()?.press(&element.handle) {
                    return Ok("ax-press");
                }
                self.abort.check()?;
                // No action to call: do what a keyboard user would.
                if !self.access()?.can_focus(&element.handle)
                    || !self.access()?.focus(&element.handle)
                {
                    return Err("no_element_here: it cannot be pressed".into());
                }
                let key = if matches!(element.role, "row" | "link" | "cell") {
                    "return"
                } else {
                    "space"
                };
                self.press_in(window, &[key.to_string()], 1)
            }
            ElementAction::Insert(text) => {
                // Taking the focus can select everything, which nobody asked for.
                let selected = self.access()?.selection(&element.handle)?;
                let focused = self.access()?.focus(&element.handle);
                self.field = focused.then(|| (window.id, element.clone()));
                self.abort.check()?;
                // In a field of one line, Enter means something of its own.
                let whole = !text.contains('\n') || self.access()?.takes_lines(&element.handle);
                if whole {
                    match self.access()?.insert(&element.handle, text, selected) {
                        Inserted::Done => return Ok("ax-insert"),
                        Inserted::Unknown => return Err(UNSURE.into()),
                        Inserted::Refused => {}
                    }
                }
                self.abort.check()?;
                if !focused {
                    return Err("not_editable: that field does not take the keyboard".into());
                }
                if element.role != "field" && element.role != "combobox" {
                    return Err("not_editable".into());
                }
                self.type_in(window, text)
            }
        }
    }

    fn takes_shortcut(&mut self, combo: &[String]) -> bool {
        let mask = |skip: usize| {
            combo
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != skip)
                .filter_map(|(_, k)| keys::modifier(k))
                .fold(0, |a, b| a | b)
        };
        let all_modifiers = keys::SHIFT | keys::CTRL | keys::ALT | keys::SUPER;
        let taken = |i: usize, bind: &Bind| {
            let same_mods = bind.modmask & all_modifiers == mask(i);
            !bind.mouse
                && bind.submap.is_empty()
                && same_mods
                && keys::same_key(&bind.key, bind.keycode, &combo[i])
        };
        (0..combo.len()).any(|i| self.binds.iter().any(|b| taken(i, b)))
    }

    fn press_in(
        &mut self,
        window: &Window,
        keys: &[String],
        times: u32,
    ) -> Result<&'static str, String> {
        let (code, mods) = self
            .layout()
            .combo(keys)
            .ok_or("bad_command: no such key")?;
        let stroke = (code, keys::modifier_names(mods));
        self.field = None;
        self.send(window, &vec![stroke; times as usize])
    }

    fn type_in(&mut self, window: &Window, text: &str) -> Result<&'static str, String> {
        if let Some(strokes) = self.strokes(text) {
            return self.send(window, &strokes);
        }
        // Characters this keyboard layout does not have.
        let last = self.field.clone().filter(|(id, _)| *id == window.id);
        let access = self.access()?;
        let last = last.map(|(_, field)| field).filter(|field| {
            let now = access.reread(window, &field.handle).ok().flatten();
            now.is_some_and(|e| {
                matches!(e.role, "field" | "combobox")
                    && (e.role, &e.name, &e.description)
                        == (field.role, &field.name, &field.description)
            })
        });
        let last = last.map(|field| field.handle);
        let Some(field) = access.focused_field(window).or(last) else {
            return Err(UNTYPABLE.into());
        };
        let selected = access.selection(&field)?;
        match access.insert(&field, text, selected) {
            Inserted::Done => Ok("ax-insert"),
            Inserted::Unknown => Err(UNSURE.into()),
            Inserted::Refused => Err(UNTYPABLE.into()),
        }
    }

    fn post(&mut self, events: &[InputEvent], guard: &Guard) -> Result<&'static str, String> {
        self.wait_for_turn()?;
        self.field = None;
        let places = self.places();
        let hypr = &self.hypr;
        let may_type = || match guard.typing_in {
            Some(app) if hypr.active_process(guard.typing_window) != Some(app) => {
                Err("off_target_window: another app took the keyboard".to_string())
            }
            _ => Ok(()),
        };
        let still = |x: f64, y: f64, spot: &Spot| -> Result<bool, String> {
            let there = hypr.cursor().is_some_and(|(px, py)| {
                (px - x).abs() <= POINTER_SLACK && (py - y).abs() <= POINTER_SLACK
            });
            if !there {
                return Err("input_failed: the pointer did not get there".into());
            }
            Ok(hypr.spot(x, y, PANEL_NAMESPACE)? == *spot)
        };
        let may_press = || match &guard.aimed_at {
            Some((x, y, spot)) if !still(*x, *y, spot)? => {
                Err("stale_target: something else is there now".to_string())
            }
            _ => Ok(()),
        };
        let may_let_go = || match &guard.let_go {
            LetGo::Anywhere => Ok(()),
            LetGo::Over(x, y, spot) if still(*x, *y, spot)? => Ok(()),
            _ => Err("off_target_window: something else is there, nothing was dropped".into()),
        };
        let checks = Checks {
            may_type: &may_type,
            may_press: &may_press,
            may_let_go: &may_let_go,
            aimed_at: guard.aimed_at.as_ref().map(|(x, y, _)| (*x, *y)),
        };
        let posted = self.wayland.post(events, &places, &self.abort, &checks);
        posted.map(|_| "virtual-input").map_err(|e| {
            let known = [
                INTERRUPTED,
                "input_failed",
                "off_target_window",
                "stale_target",
            ];
            if known.iter().any(|k| e.starts_with(k)) {
                e
            } else {
                format!("input_failed: {e}")
            }
        })
    }

    fn held(&self) -> Vec<String> {
        self.wayland.held()
    }

    fn release_all(&mut self) -> Vec<String> {
        self.wayland.release_all()
    }

    fn focus(&mut self, window: &Window) -> Result<(), String> {
        self.abort.check()?;
        if !self.hypr.owns(window.id, window.process) {
            return Err("stale_target: that window is gone".into());
        }
        self.abort.check()?;
        self.hypr.focus(window.id)?;
        let end = Instant::now() + Duration::from_millis(800);
        while self.hypr.active() != Some(window.id) {
            if Instant::now() > end {
                return Err("input_failed: that window did not take the focus".into());
            }
            self.abort.sleep(Duration::from_millis(20))?;
        }
        Ok(())
    }

    fn shown_workspaces(&mut self) -> Result<Vec<(u32, i64)>, String> {
        let shown = |m: Monitor| Some((u32::try_from(m.id).ok()?, m.active_workspace.id));
        Ok(self
            .hypr
            .monitors()?
            .into_iter()
            .filter_map(shown)
            .collect())
    }

    fn grouped_with(&mut self, window: &Window) -> Result<usize, String> {
        self.hypr.grouped_with(window.id)
    }

    fn show_workspace(&mut self, workspace: i64) -> Result<(), String> {
        self.hypr.show_workspace(workspace)
    }

    fn move_to_workspace(
        &mut self,
        window: &Window,
        workspace: i64,
        follow: bool,
    ) -> Result<(), String> {
        self.hypr.move_to_workspace(window.id, workspace, follow)
    }

    fn open(&mut self, name: &str, focus: bool) -> Result<Opened, String> {
        let target = self.apps.find(name).ok_or("open_not_found")?;
        self.open_target(target, focus)
    }
}

impl Linux {
    pub fn requested_app(&self, text: &str) -> Option<Launch> {
        self.apps.requested(text)
    }

    pub fn open_app(&mut self, app: App, focus: bool) -> Result<Window, String> {
        let opened = self.open_target(Target::App(app.clone()), focus)?;
        let id = opened.window.ok_or("The app did not open a window")?;
        let clients = self.hypr.clients(&self.monitors())?;
        clients
            .iter()
            .find(|(c, _)| c.id() == Some(id) && opened_by(&self.apps, &app, c))
            .and_then(|(client, visible)| self.window(client, *visible))
            .ok_or_else(|| format!("Could not verify the {} window", app.name))
    }

    fn open_target(&mut self, target: Target, focus: bool) -> Result<Opened, String> {
        let before = self.windows();
        let clients = self.hypr.clients(&self.monitors()).unwrap_or_default();
        let window = match &target {
            Target::App(app) => {
                // `clients` is topmost first.
                let owned =
                    |(c, _): &&(Client, bool)| self.apps.owns(app, &c.class, &c.initial_class);
                let on_screen = clients.iter().filter(owned).find(|(_, visible)| *visible);
                let running = on_screen
                    .or_else(|| clients.iter().find(owned))
                    .and_then(|(c, _)| c.id());
                match running {
                    Some(id) => Some(id),
                    None => {
                        let command = format!("gtk-launch {}", shell_word(&app.id));
                        self.abort.check()?;
                        self.hypr
                            .launch(&command, focus)
                            .map_err(|e| format!("input_failed: {e}"))?;
                        self.new_window(&before, |c| opened_by(&self.apps, app, c), |_| false)?
                    }
                }
            }
            Target::Folder(path) => {
                let command = format!("xdg-open {}", shell_word(&path.to_string_lossy()));
                let viewer = folder_app()
                    .and_then(|id| self.apps.by_id(&id))
                    .ok_or("open_not_found: no app is set up to show folders")?;
                self.abort.check()?;
                self.hypr
                    .launch(&command, focus)
                    .map_err(|e| format!("input_failed: {e}"))?;
                let folder = path.file_name().unwrap_or_default().to_string_lossy();
                let named = |c: &Client| {
                    !folder.is_empty() && c.title.to_lowercase().contains(&folder.to_lowercase())
                };
                // The app set up for folders may only start the one that shows
                // them, as Kitty's does.
                let program = viewer.command.split_whitespace().next().unwrap_or_default();
                let program = Path::new(program).file_name().unwrap_or_default();
                let started = |c: &Client| program.eq_ignore_ascii_case(&c.class);
                let shows = |c: &Client| opened_by(&self.apps, &viewer, c) || started(c);
                // A window it had already, now with this folder in it.
                let turned_to_it = |c: &Client| {
                    let then = before.iter().find(|w| Some(w.id) == c.id());
                    opened_by(&self.apps, &viewer, c)
                        && (named(c) || then.is_some_and(|w| w.title != c.title))
                };
                self.new_window(&before, shows, turned_to_it)?
            }
        };
        let id = window.ok_or("open_not_found: it did not open a window")?;
        // Give a window that just appeared the time to draw itself.
        if before.iter().all(|w| w.id != id) {
            self.abort.sleep(Duration::from_millis(350))?;
        }
        if focus && let Some(window) = self.windows().into_iter().find(|w| w.id == id) {
            self.focus(&window)?;
        }
        Ok(Opened { window: Some(id) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_stay_one_word() {
        assert_eq!(shell_word("a b"), "'a b'");
        assert_eq!(shell_word("a'; rm x"), r"'a'\''; rm x'");
    }
}
