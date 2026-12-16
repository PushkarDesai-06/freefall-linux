//! From frame pixels to places on the desktop, and from a line to the input
//! events Drive mode posts.

use std::fmt;

use crate::desktop::{Rect, WindowId};
use crate::lines::{Button, Line};

/// What the pixels of one sent frame stand for.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mapping {
    /// The area shown, in desktop points.
    pub region: Rect,
    pub size: [u32; 2],
    /// Set when the frame was built from windows instead of the screen: their
    /// places at that moment, topmost first.
    pub windows: Option<Vec<(WindowId, Rect)>>,
    /// Otherwise the windows that were showing, topmost first.
    pub on_screen: Vec<(WindowId, Rect)>,
}

impl Mapping {
    pub fn to_desktop(&self, x: i64, y: i64) -> Result<(f64, f64), String> {
        let [w, h] = self.size;
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
            return Err("bad_command: point outside the frame".into());
        }
        let r = self.region;
        Ok((
            r.x + (x as f64 + 0.5) * r.w / w as f64,
            r.y + (y as f64 + 0.5) * r.h / h as f64,
        ))
    }

    /// The window the picture shows at this place on the desktop.
    pub fn window_at(&self, x: f64, y: f64) -> Option<(WindowId, Rect)> {
        let shown = self.windows.as_ref().unwrap_or(&self.on_screen);
        shown.iter().find(|(_, r)| r.contains(x, y)).copied()
    }

    pub fn length(&self, pixels: i64) -> f64 {
        pixels as f64 * self.region.w / self.size[0] as f64
    }

    pub fn to_pixels(&self, r: Rect) -> [i64; 4] {
        let sx = self.size[0] as f64 / self.region.w;
        let sy = self.size[1] as f64 / self.region.h;
        let left = ((r.x - self.region.x) * sx).round();
        let top = ((r.y - self.region.y) * sy).round();
        [
            left as i64,
            top as i64,
            (r.w * sx).round() as i64,
            (r.h * sy).round() as i64,
        ]
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    MoveTo { x: f64, y: f64 },
    ButtonDown(Button),
    ButtonUp(Button),
    Scroll { dx: i64, dy: i64 },
    KeyDown(String),
    KeyUp(String),
    Text(String),
    Pause { ms: u64 },
}

/// Typed text never appears here, only its length: these go into logs.
impl fmt::Display for InputEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InputEvent::MoveTo { x, y } => write!(f, "move to {x:.0} {y:.0}"),
            InputEvent::ButtonDown(b) => write!(f, "{} button down", b.name()),
            InputEvent::ButtonUp(b) => write!(f, "{} button up", b.name()),
            InputEvent::Scroll { dx, dy } => write!(f, "scroll {dx} {dy}"),
            InputEvent::KeyDown(key) => write!(f, "{key} down"),
            InputEvent::KeyUp(key) => write!(f, "{key} up"),
            InputEvent::Text(text) => write!(f, "type {} characters", text.chars().count()),
            InputEvent::Pause { ms } => write!(f, "pause {ms} ms"),
        }
    }
}

const SETTLE_MS: u64 = 30;
const DRAG_STEPS: i64 = 12;

/// The events for a pointer or keyboard line; empty for every other line.
pub fn plan(line: &Line, map: &Mapping) -> Result<Vec<InputEvent>, String> {
    use InputEvent::*;
    let go = |x: i64, y: i64| map.to_desktop(x, y).map(|(x, y)| MoveTo { x, y });
    Ok(match line {
        Line::Move { x, y } => vec![go(*x, *y)?],
        Line::Click {
            x,
            y,
            button,
            count,
        } => {
            let mut events = vec![go(*x, *y)?, Pause { ms: SETTLE_MS }];
            for _ in 0..*count {
                events.extend([
                    ButtonDown(*button),
                    Pause { ms: 20 },
                    ButtonUp(*button),
                    Pause { ms: 20 },
                ]);
            }
            events
        }
        Line::Drag { x1, y1, x2, y2 } => {
            go(*x2, *y2)?;
            let left = Button::Left;
            let mut events = vec![
                go(*x1, *y1)?,
                Pause { ms: SETTLE_MS },
                ButtonDown(left),
                Pause { ms: SETTLE_MS },
            ];
            for step in 1..=DRAG_STEPS {
                events.push(go(
                    x1 + (x2 - x1) * step / DRAG_STEPS,
                    y1 + (y2 - y1) * step / DRAG_STEPS,
                )?);
                events.push(Pause { ms: 12 });
            }
            events.extend([Pause { ms: SETTLE_MS }, ButtonUp(left)]);
            events
        }
        Line::Scroll { x, y, dx, dy } => vec![
            go(*x, *y)?,
            Pause { ms: SETTLE_MS },
            Scroll { dx: *dx, dy: *dy },
        ],
        Line::Type { text } => vec![Text(text.clone())],
        Line::Press { keys } => {
            let down = keys.iter().cloned().map(KeyDown);
            let up = keys.iter().rev().cloned().map(KeyUp);
            down.chain(std::iter::once(Pause { ms: 15 }))
                .chain(up)
                .collect()
        }
        Line::Hold { key } => vec![KeyDown(key.clone())],
        Line::Release { key } => vec![KeyUp(key.clone())],
        Line::HoldMouse { button } => vec![ButtonDown(*button)],
        Line::ReleaseMouse { button } => vec![ButtonUp(*button)],
        _ => vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lines::parse;

    fn map() -> Mapping {
        Mapping {
            region: Rect {
                x: 100.0,
                y: 50.0,
                w: 640.0,
                h: 400.0,
            },
            size: [1280, 800],
            windows: None,
            on_screen: vec![],
        }
    }

    fn planned(line: &str) -> Vec<String> {
        plan(&parse(line).unwrap(), &map())
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn maps_pixels_into_the_region_and_back() {
        assert_eq!(map().to_desktop(0, 0), Ok((100.25, 50.25)));
        assert_eq!(map().to_desktop(1279, 799), Ok((739.75, 449.75)));
        assert!(map().to_desktop(1280, 0).is_err());
        assert!(map().to_desktop(-1, 0).is_err());
        assert_eq!(
            map().to_pixels(Rect {
                x: 110.0,
                y: 60.0,
                w: 20.0,
                h: 10.0
            }),
            [20, 20, 40, 20]
        );
    }

    #[test]
    fn plans_clicks_combos_and_hides_typed_text() {
        assert_eq!(
            planned("click 640 360 left")[..3],
            ["move to 420 230", "pause 30 ms", "left button down"]
        );
        assert_eq!(
            planned("press ctrl+t"),
            ["ctrl down", "t down", "pause 15 ms", "t up", "ctrl up"]
        );
        assert_eq!(planned(r#"type "secret words""#), ["type 12 characters"]);
        assert!(plan(&parse("drag 5 5 5000 5").unwrap(), &map()).is_err());
        let drag = planned("drag 0 0 120 0");
        assert_eq!(drag.last().unwrap(), "left button up");
        assert_eq!(drag.iter().filter(|e| e.starts_with("move")).count(), 13);
    }
}
