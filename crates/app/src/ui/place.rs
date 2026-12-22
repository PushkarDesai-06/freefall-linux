//! Where the panel is. Its place is kept as parts of the display, so that it
//! holds on every one, and goes by the bottom edge: the panel grows upwards.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk_layer_shell::{Edge, LayerShell};

use super::{Icon, PANEL_NAMESPACE, Ui, icon};
use crate::linux::hypr::Hypr;

use freefall_core::desktop::Rect;

use crate::settings::Place;

pub const FROM_BOTTOM: i32 = 28;
const FROM_EDGES: f64 = 8.0;
/// What is this close to the panel counts as behind it.
const NEAR: f64 = 24.0;

type Size = (f64, f64);

/// Where it is when the user never moved it.
fn usual(area: Rect) -> Place {
    Place {
        x: 0.5,
        y: 1.0 - f64::from(FROM_BOTTOM) / area.h,
    }
}

/// `middle`: of the bottom edge, on the desktop.
fn of(middle: (f64, f64), area: Rect) -> Place {
    Place {
        x: (middle.0 - area.x) / area.w,
        y: (middle.1 - area.y) / area.h,
    }
}

/// The panel of this size there, all of it on the display.
fn rect(place: Place, (w, h): Size, area: Rect) -> Rect {
    let within = |at: f64, room: f64| at.clamp(FROM_EDGES, (room - FROM_EDGES).max(FROM_EDGES));
    Rect {
        x: area.x + within(place.x * area.w - w / 2.0, area.w - w),
        y: area.y + within(place.y * area.h - h, area.h - h),
        w,
        h,
    }
}

/// Its distance from the left and from the bottom.
fn margins(place: Place, size: Size, area: Rect) -> (i32, i32) {
    let r = rect(place, size, area);
    let bottom = area.y + area.h - r.y - r.h;
    ((r.x - area.x).round() as i32, bottom.round() as i32)
}

/// A place from where it does not cover `point`, changing sides as little as
/// possible.
fn away_from(point: (f64, f64), now: Place, size: Size, area: Rect) -> Place {
    let other_side = |part: f64| if part < 0.5 { 1.0 } else { 0.0 };
    let r = rect(now, size, area);
    let up_or_down = other_side((r.y + r.h / 2.0 - area.y) / area.h);
    let sideways = other_side((r.x + r.w / 2.0 - area.x) / area.w);
    let places = [
        (now.x, up_or_down),
        (sideways, now.y),
        (sideways, up_or_down),
    ]
    .map(|(x, y)| Place { x, y });
    let distance = |place: &Place| {
        let r = rect(*place, size, area);
        let beside = |at: f64, from: f64, long: f64| (from - at).max(at - from - long).max(0.0);
        beside(point.0, r.x, r.w).max(beside(point.1, r.y, r.h))
    };
    let free = places.iter().find(|p| distance(p) >= NEAR);
    let farthest = || {
        places
            .iter()
            .max_by(|a, b| distance(a).total_cmp(&distance(b)))
    };
    free.or_else(farthest).copied().unwrap_or(now)
}

pub struct Position {
    hypr: Option<Hypr>,
    area: Cell<Option<Rect>>,
    current: Cell<Option<Place>>,
    drag: Cell<Option<(f64, f64)>>,
}

impl Position {
    pub fn new(saved: Option<Place>) -> Self {
        Self {
            hypr: Hypr::connect().ok(),
            area: Cell::default(),
            current: Cell::new(saved),
            drag: Cell::default(),
        }
    }

    fn area_at(&self, point: Option<(f64, f64)>) -> Option<Rect> {
        let monitors = self.hypr.as_ref()?.monitors().ok()?;
        let monitor = monitors.iter().find(|m| match point {
            Some((x, y)) => m.rect().contains(x, y),
            None => m.focused,
        })?;
        let area = monitor.usable();
        (area.w > 0.0 && area.h > 0.0).then_some(area)
    }

    pub fn prepare(&self, window: &gtk::Window) {
        self.area.set(self.area_at(None));
        self.apply(window);
    }

    fn size(window: &gtk::Window) -> Size {
        (
            window.allocated_width().into(),
            window.allocated_height().into(),
        )
    }

    pub fn apply(&self, window: &gtk::Window) {
        let position = self.current.get().zip(self.area.get());
        window.set_anchor(Edge::Left, position.is_some());
        let (left, bottom) = position.map_or((0, FROM_BOTTOM), |(place, area)| {
            margins(place, Self::size(window), area)
        });
        window.set_layer_shell_margin(Edge::Left, left);
        window.set_layer_shell_margin(Edge::Bottom, bottom);
    }

    pub fn dock(&self, window: &gtk::Window) -> Option<(f64, f64)> {
        let area = self.area.get()?;
        let panel = rect(
            self.current.get().unwrap_or_else(|| usual(area)),
            Self::size(window),
            area,
        );
        let y = if panel.y >= area.y + 62.0 {
            panel.y - 56.0
        } else {
            panel.y + panel.h + 4.0
        };
        Some((panel.x + 16.0, y.min(area.y + area.h - 56.0)))
    }

    fn begin(&self) {
        let Some(hypr) = &self.hypr else { return };
        let Some((x, y)) = hypr.cursor() else { return };
        let Some(panel) = hypr
            .own_layers(PANEL_NAMESPACE)
            .into_iter()
            .find(|p| p.contains(x, y))
        else {
            return;
        };
        let Some(area) = self.area_at(Some((x, y))) else {
            return;
        };
        self.area.set(Some(area));
        self.drag
            .set(Some((panel.x + panel.w / 2.0 - x, panel.y + panel.h - y)));
    }

    fn follow(&self, window: &gtk::Window) {
        let Some((dx, dy)) = self.drag.get() else {
            return;
        };
        let Some((x, y)) = self.hypr.as_ref().and_then(Hypr::cursor) else {
            return;
        };
        let Some(area) = self.area.get() else { return };
        let r = rect(of((x + dx, y + dy), area), Self::size(window), area);
        self.current
            .set(Some(of((r.x + r.w / 2.0, r.y + r.h), area)));
        self.apply(window);
    }

    pub fn step_aside(&self, window: &gtk::Window, point: (f64, f64)) {
        if self.drag.get().is_some() || !window.is_visible() {
            return;
        }
        let Some(area) = self.area_at(Some(point)) else {
            return;
        };
        let now = self.current.get().unwrap_or_else(|| usual(area));
        let size = Self::size(window);
        if !rect(now, size, area).contains(point.0, point.1) {
            return;
        }
        self.area.set(Some(area));
        self.current.set(Some(away_from(point, now, size, area)));
        self.apply(window);
    }

    pub fn restore(&self, window: &gtk::Window, saved: Option<Place>) {
        if self.drag.get().is_none() {
            self.current.set(saved);
            self.apply(window);
        }
    }
}

impl Ui {
    pub(super) fn grip(self: &Rc<Self>) -> gtk::EventBox {
        let grip = gtk::EventBox::new();
        grip.set_above_child(true);
        grip.set_size_request(24, 24);
        grip.add(&icon(Icon::Grip, 18));
        grip.set_tooltip_text(Some("Drag to move Freefall"));
        grip.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::BUTTON1_MOTION_MASK,
        );
        grip.connect_realize(|g| {
            if let Some(w) = g.window() {
                w.set_cursor(gdk::Cursor::from_name(&g.display(), "grab").as_ref());
            }
        });
        let weak = Rc::downgrade(self);
        grip.connect_button_press_event(move |_, e| {
            if e.button() == 1
                && let Some(ui) = weak.upgrade()
            {
                ui.position.begin();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        grip.connect_motion_notify_event(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                ui.position.follow(&ui.window);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        grip.connect_button_release_event(move |_, e| {
            if e.button() == 1
                && let Some(ui) = weak.upgrade()
                && ui.position.drag.get().is_some()
            {
                ui.position.follow(&ui.window);
                ui.position.drag.set(None);
                ui.settings.borrow_mut().place = ui.position.current.get();
                ui.save();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        grip.connect_unmap(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.position.drag.set(None);
            }
        });
        grip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 1596.0,
        y: 10.0,
        w: 1850.0,
        h: 1060.0,
    };
    const BAR: Size = (220.0, 40.0);
    const PANEL: Size = (560.0, 490.0);

    #[test]
    fn the_usual_place_is_the_middle_of_the_bottom() {
        assert_eq!(margins(usual(AREA), PANEL, AREA), (645, FROM_BOTTOM));
        assert_eq!(margins(usual(AREA), BAR, AREA), (815, FROM_BOTTOM));
    }

    #[test]
    fn it_stays_where_it_was_put_and_on_the_display() {
        let place = of((2000.0, 500.0), AREA);
        let r = rect(place, BAR, AREA);
        assert_eq!((r.x + r.w / 2.0, r.y + r.h), (2000.0, 500.0));
        let grown = rect(place, PANEL, AREA);
        assert_eq!(grown.y, AREA.y + FROM_EDGES, "no room to grow upwards");
        for corner in [(0.0, 0.0), (9999.0, 9999.0)] {
            let r = rect(of(corner, AREA), PANEL, AREA);
            assert!(r.x >= AREA.x && r.x + r.w <= AREA.x + AREA.w);
            assert!(r.y >= AREA.y && r.y + r.h <= AREA.y + AREA.h);
        }
        let tiny = Rect { h: 300.0, ..AREA };
        assert_eq!(rect(place, PANEL, tiny).y, AREA.y + FROM_EDGES);
    }

    #[test]
    fn it_steps_aside_for_what_is_behind_it() {
        for size in [BAR, PANEL] {
            for start in [(0.5, 0.97), (0.5, 0.5), (0.0, 0.0), (1.0, 1.0)] {
                let start = Place {
                    x: start.0,
                    y: start.1,
                };
                let r = rect(start, size, AREA);
                for (a, b) in [(0.1, 0.1), (0.5, 0.5), (0.9, 0.9)] {
                    let point = (r.x + r.w * a, r.y + r.h * b);
                    let there = rect(away_from(point, start, size, AREA), size, AREA);
                    assert!(!there.contains(point.0, point.1), "{size:?} {start:?}");
                }
            }
        }
        let up = away_from((2500.0, 1020.0), usual(AREA), BAR, AREA);
        assert_eq!((up.x, up.y), (0.5, 0.0), "straight up");
    }
}
