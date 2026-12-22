//! What may be captured and read. With "one app only" on, everything comes
//! from that app's own windows, and when the app is gone capture stops.

use crate::desktop::{Element, Process, Rect, Window, WindowId};
use crate::plan::Mapping;
use crate::protocol::AxElement;

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    Screen {
        display: u32,
    },
    App {
        process: Process,
        name: String,
    },
    Window {
        process: Process,
        name: String,
        id: WindowId,
    },
}

impl Scope {
    pub fn app(&self) -> Option<(Process, &str)> {
        match self {
            Scope::App { process, name } | Scope::Window { process, name, .. } => {
                Some((*process, name))
            }
            Scope::Screen { .. } => None,
        }
    }

    pub fn allows(&self, window: &Window) -> bool {
        if let Scope::Window { id, .. } = self
            && *id != window.id
        {
            return false;
        }
        self.app()
            .is_none_or(|(process, _)| window.process == process)
    }
}

/// The app's windows that go into one frame: the one being worked in and the
/// others next to it on the same workspace.
pub fn app_windows(
    windows: &[Window],
    process: Process,
    aim: Option<WindowId>,
) -> Option<(Vec<Window>, Rect)> {
    let mine: Vec<&Window> = windows
        .iter()
        .filter(|w| w.process == process && w.rect.w >= 1.0 && w.rect.h >= 1.0)
        .collect();
    let main = mine
        .iter()
        .find(|w| Some(w.id) == aim)
        .or_else(|| mine.iter().find(|w| w.visible))
        .or_else(|| mine.first())?;
    let together: Vec<Window> = mine
        .iter()
        .filter(|w| w.workspace == main.workspace && w.display == main.display)
        .map(|w| (*w).clone())
        .collect();
    let region = together.iter().map(|w| w.rect).reduce(Rect::union)?;
    Some((together, region))
}

pub const MAX_ELEMENTS: usize = 150;
const CONTROLS: [&str; 11] = [
    "button", "field", "link", "tab", "menuitem", "cell", "row", "checkbox", "radio", "combobox",
    "slider",
];

/// The numbered elements of one window, as the model was shown them.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub id: String,
    pub rows: Vec<(AxElement, Element)>,
    pub size: [u32; 2],
    pub window: Window,
}

/// Numbers the elements of a frame: usable controls, disabled ones, then
/// text and images, each in reading order.
pub fn number_elements(elements: &[Element], map: &Mapping) -> (Vec<(AxElement, Element)>, bool) {
    let mut found: Vec<(u8, [i64; 4], &Element)> = elements
        .iter()
        .filter(|e| !e.secret)
        .filter_map(|e| {
            let group = match e.role {
                role if CONTROLS.contains(&role) => !e.enabled as u8,
                "text" | "image" if !e.name.is_empty() => 2,
                _ => return None,
            };
            let rect @ [x, y, w, h] = map.to_pixels(e.rect);
            let (cx, cy) = (x + w / 2, y + h / 2);
            let inside = w > 0
                && h > 0
                && cx >= 0
                && cy >= 0
                && cx < map.size[0] as i64
                && cy < map.size[1] as i64;
            inside.then_some((group, rect, e))
        })
        .collect();
    found.sort_by_key(|(group, r, _)| (*group, r[1], r[0]));
    let truncated = found.len() > MAX_ELEMENTS;
    let some = |s: &str| (!s.trim().is_empty()).then(|| s.to_string());
    let rows = found
        .into_iter()
        .take(MAX_ELEMENTS)
        .zip(1..)
        .map(|((_, [x, y, w, h], e), n)| {
            let row = AxElement {
                n: Some(n),
                role: e.role.into(),
                title: some(&e.name),
                label: some(&e.description),
                value: e.value.as_deref().and_then(some),
                enabled: (!e.enabled).then_some(false),
                x,
                y,
                w,
                h,
            };
            (row, e.clone())
        })
        .collect();
    (rows, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: Process = Process {
        pid: 42,
        started: 1000,
    };
    const REUSED: Process = Process {
        pid: 42,
        started: 2000,
    };

    fn window(id: u64, process: Process, rect: [f64; 4], workspace: i64) -> Window {
        let [x, y, w, h] = rect;
        Window {
            id: WindowId(id),
            process,
            app: "Fixture".into(),
            title: String::new(),
            rect: Rect { x, y, w, h },
            display: 0,
            visible: workspace == 1,
            workspace,
        }
    }

    #[test]
    fn only_the_apps_own_windows_make_a_frame() {
        let windows = [
            window(1, REUSED, [0.0, 0.0, 1920.0, 1080.0], 1),
            window(2, APP, [100.0, 100.0, 400.0, 300.0], 1),
            window(3, APP, [600.0, 120.0, 100.0, 100.0], 1),
            window(4, APP, [0.0, 0.0, 900.0, 900.0], 2),
        ];
        let ids = |aim| {
            app_windows(&windows, APP, aim)
                .unwrap()
                .0
                .iter()
                .map(|w| w.id.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(None), [2, 3]);
        assert_eq!(
            ids(Some(WindowId(4))),
            [4],
            "a hidden window is captured on its own"
        );
        assert_eq!(
            app_windows(&windows, APP, None).unwrap().1,
            Rect {
                x: 100.0,
                y: 100.0,
                w: 600.0,
                h: 300.0
            }
        );
        assert!(
            app_windows(&windows[..1], APP, None).is_none(),
            "a reused pid is another program"
        );
    }

    #[test]
    fn tables_skip_passwords_and_anything_off_the_frame() {
        let el = |role, name: &str, x: f64, y: f64| Element {
            role,
            name: name.into(),
            enabled: true,
            rect: Rect {
                x,
                y,
                w: 20.0,
                h: 10.0,
            },
            ..Default::default()
        };
        let mut later = el("button", "Later", 0.0, 0.0);
        later.enabled = false;
        let mut password = el("field", "Password", 10.0, 30.0);
        password.secret = true;
        password.value = Some("hunter2".into());
        let elements = [
            el("text", "Welcome", 10.0, 0.0),
            later,
            password,
            el("button", "Sign in", 10.0, 60.0),
            el("field", "User", 10.0, 20.0),
            el("button", "Gone", 5000.0, 10.0),
            el("group", "Box", 10.0, 10.0),
        ];
        let map = Mapping {
            region: Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 100.0,
            },
            size: [400, 200],
            windows: None,
            on_screen: vec![],
        };
        let (rows, truncated) = number_elements(&elements, &map);
        let names: Vec<_> = rows
            .iter()
            .map(|(r, _)| (r.n.unwrap(), r.title.as_deref().unwrap()))
            .collect();
        assert_eq!(
            names,
            [(1, "User"), (2, "Sign in"), (3, "Later"), (4, "Welcome")]
        );
        assert_eq!((rows[0].0.x, rows[0].0.y, rows[0].0.w), (20, 40, 40));
        assert!(!truncated);
        assert!(number_elements(&vec![elements[3].clone(); 200], &map).1);
    }
}
