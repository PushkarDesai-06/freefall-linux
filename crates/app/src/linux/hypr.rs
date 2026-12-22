//! Hyprland over its control socket: windows, monitors, shortcuts, and keys
//! sent to one window.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use freefall_core::desktop::{Process, Rect, Spot, WindowId};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::process;

#[derive(Clone)]
pub struct Hypr {
    socket: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Workspace {
    pub id: i64,
}

// Hyprland 0.57 omits the ID of an empty special slot and of named scratchpads.
// Use stable, negative internal IDs so distinct scratchpads never compare equal
// to an empty slot or a numbered workspace.
impl<'de> Deserialize<'de> for Workspace {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            id: Option<i64>,
            #[serde(default)]
            address: String,
        }
        let raw = Raw::deserialize(d)?;
        let id = match raw.id {
            Some(n) => n,
            None if raw.address.is_empty() => 0,
            None if raw.address.starts_with("special:") => {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut h = DefaultHasher::new();
                raw.address.hash(&mut h);
                (h.finish() | 1 << 63) as i64
            }
            None => return Err(serde::de::Error::custom("unknown workspace")),
        };
        Ok(Self { id })
    }
}

#[test]
fn named_scratchpads_are_not_empty_monitors() {
    let ws = |s: &str| serde_json::from_str::<Workspace>(s).unwrap().id;
    assert_eq!(ws(r#"{"address":""}"#), 0);
    assert_eq!(ws(r#"{"address":"16","id":16}"#), 16);
    let a = ws(r#"{"address":"special:a"}"#);
    assert!(a < 0);
    assert_ne!(a, ws(r#"{"address":"special:b"}"#));
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    pub width: f64,
    pub height: f64,
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub transform: u32,
    /// What bars keep for themselves: left, top, right, bottom.
    #[serde(default)]
    pub reserved: [f64; 4],
    pub active_workspace: Workspace,
    pub special_workspace: Workspace,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub disabled: bool,
}

impl Monitor {
    /// The monitor's place on the desktop, in points.
    pub fn rect(&self) -> Rect {
        let (w, h) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        Rect {
            x: self.x,
            y: self.y,
            w: (w / self.scale).round(),
            h: (h / self.scale).round(),
        }
    }

    /// What bars leave of it.
    pub fn usable(&self) -> Rect {
        let (r, [left, top, right, bottom]) = (self.rect(), self.reserved);
        Rect {
            x: r.x + left,
            y: r.y + top,
            w: r.w - left - right,
            h: r.h - top - bottom,
        }
    }

    fn shows(&self, workspace: i64) -> bool {
        self.active_workspace.id == workspace
            || (self.special_workspace.id != 0 && self.special_workspace.id == workspace)
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub address: String,
    pub mapped: bool,
    pub hidden: bool,
    pub at: [f64; 2],
    pub size: [f64; 2],
    pub workspace: Workspace,
    pub floating: bool,
    pub pinned: bool,
    pub fullscreen: i64,
    pub monitor: i64,
    pub class: String,
    pub initial_class: String,
    pub title: String,
    pub pid: i64,
    pub xwayland: bool,
    #[serde(default, rename = "focusHistoryID")]
    pub history: Option<i64>,
    /// Every window of its group, itself too. Empty when it has none;
    /// None when Hyprland did not say.
    #[serde(default)]
    pub grouped: Option<Vec<String>>,
}

impl Client {
    pub fn id(&self) -> Option<WindowId> {
        u64::from_str_radix(self.address.strip_prefix("0x")?, 16)
            .ok()
            .map(WindowId)
    }

    pub fn rect(&self) -> Rect {
        Rect {
            x: self.at[0],
            y: self.at[1],
            w: self.size[0],
            h: self.size[1],
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct Bind {
    pub modmask: u32,
    pub key: String,
    pub keycode: u32,
    pub mouse: bool,
    pub submap: String,
}

#[derive(Deserialize)]
struct Layer {
    address: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    namespace: String,
    pid: i64,
}

impl Layer {
    // Omacast leaves a full-output surface mapped after it closes, with
    // an empty input mask. Only its own shell can confirm it is hidden.
    fn hidden_launcher(
        &self,
        overlay: bool,
        whole: bool,
        closed: impl FnOnce(i64) -> bool,
    ) -> bool {
        overlay && whole && self.namespace == "omacast" && self.pid > 0 && closed(self.pid)
    }

    fn rect(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }
}

#[derive(Deserialize)]
struct Layers {
    levels: std::collections::HashMap<String, Vec<Layer>>,
}

#[derive(Deserialize)]
struct Keyboard {
    main: bool,
    active_layout_index: u32,
}

#[derive(Deserialize)]
struct Devices {
    keyboards: Vec<Keyboard>,
}

#[derive(Deserialize)]
struct Cursor {
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
struct Locked {
    locked: bool,
}

/// A Lua string literal. JSON's escapes are not all Lua's, so every byte
/// outside a small safe set is written as `\ddd`.
pub fn lua_string(s: &str) -> String {
    let mut out = String::from("\"");
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b" _-./:=+,@%".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("\\{b:03}"));
        }
    }
    out.push('"');
    out
}

impl Hypr {
    fn omacast_closed(&self, pid: i64) -> bool {
        let exe = std::fs::read_link(format!("/proc/{pid}/exe"));
        if exe.as_deref().ok() != Some(std::path::Path::new("/usr/bin/quickshell")) {
            return false;
        }
        // Ask the owner of this particular surface on every hit test, including
        // the final check before button-down. Never cache a previous "closed".
        let answer = std::process::Command::new("/usr/bin/timeout")
            .args([
                "-k",
                "0.1s",
                "0.4s",
                "/usr/bin/qs",
                "ipc",
                "--pid",
                &pid.to_string(),
                "call",
                "omacast",
                "isOpen",
            ])
            .output();
        answer.is_ok_and(|o| o.status.success() && o.stdout.trim_ascii() == b"false")
            && self.request("/submap").is_ok_and(|s| s.trim() == "default")
    }

    pub fn connect() -> Result<Hypr, String> {
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .map_err(|_| "Freefall needs Hyprland, and this session is not running it")?;
        let runtime = std::env::var("XDG_RUNTIME_DIR").map_err(|_| "XDG_RUNTIME_DIR is not set")?;
        let hypr = Hypr {
            socket: PathBuf::from(runtime)
                .join("hypr")
                .join(signature)
                .join(".socket.sock"),
        };
        hypr.json::<serde_json::Value>("version")?;
        Ok(hypr)
    }

    fn request(&self, text: &str) -> Result<String, String> {
        let talk = || -> std::io::Result<String> {
            let mut socket = UnixStream::connect(&self.socket)?;
            let limit = Some(Duration::from_secs(3));
            socket.set_read_timeout(limit)?;
            socket.set_write_timeout(limit)?;
            socket.write_all(text.as_bytes())?;
            let mut answer = Vec::new();
            socket.read_to_end(&mut answer)?;
            Ok(String::from_utf8_lossy(&answer).into_owned())
        };
        talk().map_err(|e| format!("Hyprland did not answer: {e}"))
    }

    fn json<T: DeserializeOwned>(&self, what: &str) -> Result<T, String> {
        let answer = self.request(&format!("j/{what}"))?;
        serde_json::from_str(&answer).map_err(|e| format!("Hyprland's {what}: {e}"))
    }

    /// Run a Lua statement inside Hyprland. Callers build it only from
    /// checked numbers, fixed names and `lua_string`.
    pub fn eval(&self, code: &str) -> Result<(), String> {
        let answer = self.request(&format!("/eval {code}"))?;
        match answer.trim() {
            "ok" | "" => Ok(()),
            other => Err(format!(
                "Hyprland refused: {}",
                other.chars().take(200).collect::<String>()
            )),
        }
    }

    /// What happens in Hyprland, one line each.
    pub fn events(&self) -> std::io::Result<UnixStream> {
        UnixStream::connect(self.socket.with_file_name(".socket2.sock"))
    }

    pub fn uses_lua(&self) -> bool {
        self.request("/eval local _ = 1")
            .is_ok_and(|a| a.trim() == "ok")
    }

    pub fn monitors(&self) -> Result<Vec<Monitor>, String> {
        Ok(self
            .json::<Vec<Monitor>>("monitors")?
            .into_iter()
            .filter(|m| !m.disabled && m.scale > 0.0)
            .collect())
    }

    /// Every mapped window, topmost first, and whether it is showing.
    pub fn clients(&self, monitors: &[Monitor]) -> Result<Vec<(Client, bool)>, String> {
        let mut clients = self.every_client(monitors)?;
        clients.retain(|(c, _)| !c.hidden);
        Ok(clients)
    }

    /// As `clients`, hidden ones too, such as the windows of a group that
    /// are not in front: they still take up their workspace.
    pub fn every_client(&self, monitors: &[Monitor]) -> Result<Vec<(Client, bool)>, String> {
        let clients: Vec<Client> = self.json("clients")?;
        let special = |c: &Client| {
            monitors
                .iter()
                .any(|m| m.special_workspace.id == c.workspace.id)
        };
        let mut shown: Vec<(usize, Client, bool)> = clients
            .into_iter()
            .enumerate()
            .filter(|(_, c)| c.mapped && c.pid > 0)
            .map(|(i, c)| {
                let showing = c.pinned || monitors.iter().any(|m| m.shows(c.workspace.id));
                (i, c, showing)
            })
            .collect();
        shown.sort_by_key(|(i, c, _)| {
            std::cmp::Reverse((
                c.workspace.id != 0 && special(c),
                c.pinned,
                c.fullscreen > 1,
                c.floating,
                *i,
            ))
        });
        Ok(shown
            .into_iter()
            .map(|(_, c, showing)| (c, showing))
            .collect())
    }

    /// How many other windows share this one's group, hidden ones too.
    pub fn grouped_with(&self, window: WindowId) -> Result<usize, String> {
        let clients: Vec<Client> = self.json("clients")?;
        let client = clients
            .iter()
            .find(|c| c.id() == Some(window))
            .ok_or("that window is gone")?;
        let group = client
            .grouped
            .as_ref()
            .ok_or("Hyprland did not say whether that window is in a group")?;
        Ok(group.iter().filter(|a| *a != &client.address).count())
    }

    fn active_client(&self) -> Option<Client> {
        self.json("activewindow").ok()
    }

    // The panel is a layer, so on some builds activewindow is temporarily
    // empty while it owns the keyboard. Use only the latest visible client.
    pub fn current(&self) -> Option<WindowId> {
        self.active().or_else(|| {
            let monitors = self.monitors().ok()?;
            self.clients(&monitors)
                .ok()?
                .into_iter()
                .filter(|(c, shown)| *shown && c.history == Some(0))
                .find_map(|(c, _)| c.id())
        })
    }

    pub fn active(&self) -> Option<WindowId> {
        self.active_client()?.id()
    }

    /// The program that gets the keys right now.
    pub fn active_process(&self, window: Option<WindowId>) -> Option<Process> {
        let active = self.active_client()?;
        if window.is_some() && active.id() != window {
            return None;
        }
        process::of(u32::try_from(active.pid).ok()?)
    }

    pub fn binds(&self) -> Result<Vec<Bind>, String> {
        self.json("binds")
    }

    pub fn cursor(&self) -> Option<(f64, f64)> {
        self.json::<Cursor>("cursorpos").ok().map(|c| (c.x, c.y))
    }

    pub fn locked(&self) -> bool {
        self.json::<Locked>("locked").is_ok_and(|l| l.locked)
    }

    pub fn layout_index(&self) -> u32 {
        let devices: Option<Devices> = self.json("devices").ok();
        devices
            .and_then(|d| d.keyboards.into_iter().find(|k| k.main))
            .map_or(0, |k| k.active_layout_index)
    }

    /// Where the layer surfaces of this process with that namespace are.
    pub fn own_layers(&self, namespace: &str) -> Vec<Rect> {
        let me = std::process::id() as i64;
        let all: std::collections::HashMap<String, Layers> =
            self.json("layers").unwrap_or_default();
        all.into_values()
            .flat_map(|l| l.levels.into_values().flatten())
            .filter(|l| l.namespace == namespace && l.pid == me)
            .map(|l| l.rect())
            .collect()
    }

    /// What a click here reaches. Freefall's own drawings let clicks through.
    pub fn spot(&self, x: f64, y: f64, panel: &str) -> Result<Spot, String> {
        let blind = |e| format!("input_failed: cannot tell what is on top: {e}");
        let monitors = self.monitors().map_err(blind)?;
        let clients = self.clients(&monitors).map_err(blind)?;
        let window = clients
            .iter()
            .find(|(c, visible)| *visible && c.rect().contains(x, y))
            .map(|(c, _)| c);
        let fullscreen = window.is_some_and(|c| c.fullscreen > 1);
        let me = std::process::id() as i64;
        let all: std::collections::HashMap<String, Layers> = self.json("layers").map_err(blind)?;
        let mut found: Vec<(u64, bool)> = all
            .into_values()
            .flat_map(|l| l.levels)
            // Two levels are below the windows, and a full screen window is
            // above all but the last one.
            .filter(|(level, _)| level == "3" || (level == "2" && !fullscreen))
            .flat_map(|(level, layers)| layers.into_iter().map(move |l| (level == "3", l)))
            .filter(|(_, l)| l.pid != me || l.namespace == panel)
            .filter(|(_, l)| l.rect().contains(x, y))
            .filter_map(|(overlay, l)| {
                let address = u64::from_str_radix(l.address.strip_prefix("0x")?, 16).ok()?;
                let whole_screen = monitors.iter().any(|m| {
                    let (a, b) = (m.rect(), l.rect());
                    (a.w - b.w).abs() < 2.0 && (a.h - b.h).abs() < 2.0
                });
                if l.hidden_launcher(overlay, whole_screen, |pid| self.omacast_closed(pid)) {
                    return None;
                }
                // Desktop shells draw their frame on a sheet that lets clicks
                // through. On the last level, a sheet is there to be clicked.
                Some((address, overlay || !whole_screen))
            })
            .collect();
        found.sort_unstable();
        Ok(Spot {
            window: window.and_then(|c| {
                let owner = process::of(u32::try_from(c.pid).ok()?)?;
                Some((c.id()?, owner))
            }),
            covered: found.iter().any(|(_, solid)| *solid),
            layers: found.into_iter().map(|(address, _)| address).collect(),
        })
    }

    /// Does this window still belong to that program? Addresses are reused.
    pub fn owns(&self, window: WindowId, process: Process) -> bool {
        let clients: Vec<Client> = self.json("clients").unwrap_or_default();
        clients
            .iter()
            .find(|c| c.id() == Some(window))
            .and_then(|c| process::of(u32::try_from(c.pid).ok()?))
            == Some(process)
    }

    pub fn focus(&self, window: WindowId) -> Result<(), String> {
        self.eval(&format!(
            "hl.dispatch(hl.dsp.focus({{window=\"address:{:#x}\"}}))",
            window.0
        ))
    }

    /// Press keys in one window without moving the focus. `strokes`: XKB
    /// keycode and modifier names.
    pub fn send_keys(&self, window: WindowId, strokes: &[(u32, String)]) -> Result<(), String> {
        let code: Vec<String> = strokes
            .iter()
            .map(|(keycode, mods)| {
                format!(
                    "hl.dispatch(hl.dsp.send_shortcut({{mods=\"{mods}\",key=\"code:{keycode}\",window=\"address:{:#x}\"}}))",
                    window.0
                )
            })
            .collect();
        self.eval(&code.join(" "))
    }

    pub fn show_workspace(&self, workspace: i64) -> Result<(), String> {
        self.eval(&show_workspace_lua(workspace))
    }

    pub fn move_to_workspace(
        &self,
        window: WindowId,
        workspace: i64,
        follow: bool,
    ) -> Result<(), String> {
        self.eval(&move_to_workspace_lua(window, workspace, follow))
    }

    pub fn launch(&self, command: &str, take_focus: bool) -> Result<(), String> {
        let rules = if take_focus {
            ""
        } else {
            ", {no_initial_focus=true}"
        };
        self.eval(&format!("hl.exec_cmd({}{rules})", lua_string(command)))
    }
}

fn show_workspace_lua(workspace: i64) -> String {
    format!("hl.dispatch(hl.dsp.focus({{workspace={workspace}}}))")
}

/// Only the window named by its address moves, never the one in front.
fn move_to_workspace_lua(window: WindowId, workspace: i64, follow: bool) -> String {
    format!(
        "hl.dispatch(hl.dsp.window.move({{window=\"address:{:#x}\",workspace={workspace},follow={follow}}}))",
        window.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_confirmed_hidden_omacast_layer_is_transparent() {
        let mut layer: Layer = serde_json::from_str(
            r#"{"address":"0x1","x":0,"y":0,"w":1920,"h":1080,"namespace":"omacast","pid":88}"#,
        )
        .unwrap();
        assert!(layer.hidden_launcher(true, true, |pid| pid == 88));
        assert!(!layer.hidden_launcher(true, true, |_| false));
        assert!(!layer.hidden_launcher(true, false, |_| true));
        layer.namespace = "notification".into();
        assert!(!layer.hidden_launcher(true, true, |_| true));
    }

    #[test]
    fn workspace_lines_name_the_window_and_the_number() {
        assert_eq!(
            show_workspace_lua(3),
            "hl.dispatch(hl.dsp.focus({workspace=3}))"
        );
        assert_eq!(
            move_to_workspace_lua(WindowId(0xabc_def0), 2, false),
            "hl.dispatch(hl.dsp.window.move({window=\"address:0xabcdef0\",workspace=2,follow=false}))"
        );
    }

    #[test]
    fn lua_strings_cannot_be_broken_out_of() {
        assert_eq!(
            lua_string("gtk-launch org.gnome.TextEditor"),
            "\"gtk-launch org.gnome.TextEditor\""
        );
        assert_eq!(
            lua_string("a\"b\\c\n]]é"),
            "\"a\\034b\\092c\\010\\093\\093\\195\\169\""
        );
    }

    #[test]
    fn a_rotated_monitor_is_as_tall_as_it_was_wide() {
        let json = r#"{"id":0,"name":"X","width":1920,"height":1080,"x":10,"y":0,"scale":1.25,"transform":1,
            "activeWorkspace":{"id":1},"specialWorkspace":{"id":0}}"#;
        let m: Monitor = serde_json::from_str(json).unwrap();
        assert_eq!(
            m.rect(),
            Rect {
                x: 10.0,
                y: 0.0,
                w: 864.0,
                h: 1536.0
            }
        );
        assert!(m.shows(1) && !m.shows(0));
    }
}
