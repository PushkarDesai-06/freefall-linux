//! A see-through, click-through layer over each display for the agent's
//! marker and for what it points at. It is on screen only while it shows
//! something.

use std::cell::{Cell, RefCell};
use std::f64::consts::{PI, TAU};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use freefall_core::session::Ink;
use gtk::cairo::{self, Context, Operator};
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk_layer_shell::{Edge, Layer, LayerShell};

use super::icons::round_box;
use super::mark::{self, CANOPY, TIP};
use crate::linux::desktop::MARKER_SHOWS;

const NAMESPACE: &str = "freefall-overlay";
const DRAWN_IN: Duration = Duration::from_millis(320);
const FRAME: Duration = Duration::from_millis(16);
/// The mark's grid of 64, as large as a big pointer.
const POINTER: f64 = 0.45;
const PULSE: Duration = Duration::from_millis(320);
type Point = (f64, f64);

#[derive(Clone, Copy)]
struct Cursor {
    from: Point,
    to: Point,
    start: Instant,
    flight: Duration,
    pulse: bool,
}

impl Cursor {
    fn at(self, now: Instant) -> Point {
        if self.flight.is_zero() || now >= self.start + self.flight {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f64() / self.flight.as_secs_f64();
        let t = t * t * (3.0 - 2.0 * t);
        (
            self.from.0 + (self.to.0 - self.from.0) * t,
            self.from.1 + (self.to.1 - self.from.1) * t,
        )
    }

    fn moving(self) -> bool {
        self.start.elapsed() < self.flight + if self.pulse { PULSE } else { Duration::ZERO }
    }
}

#[derive(Default)]
struct Picture {
    ink: Vec<(Ink, Instant)>,
    agent: Option<Cursor>,
    origin: Option<Point>,
    ready: Option<std::sync::mpsc::Sender<()>>,
    // Window exports exclude our layer. Full-display captures must wait
    // for the short-lived pointer to leave the screen.
    persistent: bool,
    /// Tells an old marker's timer that a newer marker took its place.
    serial: u64,
}

struct Pane {
    window: gtk::Window,
    place: gdk::Rectangle,
    /// The marker is in the last picture this one has drawn.
    marked: Rc<Cell<bool>>,
}

#[derive(Clone)]
pub struct Overlay {
    panes: Rc<RefCell<Vec<Pane>>>,
    picture: Rc<RefCell<Picture>>,
    moving: Rc<Cell<bool>>,
}

/// From 0 to 1, fast at first.
fn progress(since: Instant, whole: Duration) -> f64 {
    let part = (since.elapsed().as_secs_f64() / whole.as_secs_f64()).min(1.0);
    1.0 - (1.0 - part).powi(3)
}

impl Picture {
    fn still_moves(&self) -> bool {
        let drawing = |(_, since): &(Ink, Instant)| since.elapsed() < DRAWN_IN;
        self.agent.is_some_and(Cursor::moving) || self.ink.iter().any(drawing)
    }
}

impl Overlay {
    pub fn new() -> Overlay {
        let overlay = Overlay {
            panes: Rc::default(),
            picture: Rc::default(),
            moving: Rc::default(),
        };
        overlay.cover_displays();
        if let Some(display) = gdk::Display::default() {
            let (added, removed) = (overlay.clone(), overlay.clone());
            display.connect_monitor_added(move |_, _| added.cover_displays());
            display.connect_monitor_removed(move |_, _| removed.cover_displays());
        }
        overlay
    }

    fn cover_displays(&self) {
        for pane in self.panes.borrow_mut().drain(..) {
            unsafe { pane.window.destroy() };
        }
        let Some(display) = gdk::Display::default() else {
            return;
        };
        let monitors = (0..display.n_monitors()).filter_map(|i| display.monitor(i));
        let panes = monitors.map(|m| self.pane(&m)).collect();
        *self.panes.borrow_mut() = panes;
        self.refresh();
    }

    fn pane(&self, monitor: &gdk::Monitor) -> Pane {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.init_layer_shell();
        window.set_namespace(NAMESPACE);
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(gtk_layer_shell::KeyboardMode::None);
        window.set_monitor(monitor);
        window.set_exclusive_zone(-1);
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            window.set_anchor(edge, true);
        }
        see_through(&window);
        window.connect_realize(|w| w.input_shape_combine_region(Some(&cairo::Region::create())));
        let place = monitor.geometry();
        let picture = self.picture.clone();
        let marked = Rc::new(Cell::new(false));
        let (drawn, panes) = (marked.clone(), Rc::downgrade(&self.panes));
        window.connect_draw(move |_, cr| {
            cr.set_operator(Operator::Source);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            cr.paint().ok();
            cr.set_operator(Operator::Over);
            cr.translate(-place.x() as f64, -place.y() as f64);
            let now = Instant::now();
            if paint(cr, &picture.borrow(), place).is_ok() {
                let mut p = picture.borrow_mut();
                if let Some(c) = p.agent
                    && now >= c.start + c.flight
                    && c.to.0 >= f64::from(place.x())
                    && c.to.0 < f64::from(place.x() + place.width())
                    && c.to.1 >= f64::from(place.y())
                    && c.to.1 < f64::from(place.y() + place.height())
                    && let Some(ready) = p.ready.take()
                {
                    // Signal only after the draw callback has returned to GTK.
                    glib::idle_add_local_once(move || {
                        let _ = ready.send(());
                    });
                }
            }
            let blocking = {
                let p = picture.borrow();
                p.agent.is_some() && !p.persistent
            };
            if drawn.replace(blocking) && !blocking {
                let (panes, picture) = (panes.clone(), picture.clone());
                // Once this picture is on its way to the screen.
                glib::idle_add_local_once(move || {
                    if let Some(panes) = panes.upgrade() {
                        tell_whether_marked(&panes.borrow(), &picture.borrow());
                    }
                });
            }
            glib::Propagation::Stop
        });
        Pane {
            window,
            place,
            marked,
        }
    }

    fn refresh(&self) {
        let picture = self.picture.borrow();
        for pane in self.panes.borrow().iter() {
            let holds = |x: f64, y: f64| {
                let p = &pane.place;
                let (left, top) = (p.x() as f64, p.y() as f64);
                x >= left && y >= top && x < left + p.width() as f64 && y < top + p.height() as f64
            };
            let agent_here = picture.agent.is_some_and(|agent| {
                let (x, y) = agent.at(Instant::now());
                holds(x, y)
            });
            if agent_here || !picture.ink.is_empty() {
                pane.window.show_all();
                pane.window.queue_draw();
            } else {
                pane.window.hide();
                pane.marked.set(false);
            }
        }
        tell_whether_marked(&self.panes.borrow(), &picture);
    }

    pub fn ink(&self, ink: Ink) {
        {
            let mut picture = self.picture.borrow_mut();
            match ink {
                Ink::Clear => picture.ink.clear(),
                shape => picture.ink.push((shape, Instant::now())),
            }
        }
        self.refresh();
        self.animate();
    }

    fn animate(&self) {
        if self.moving.replace(true) {
            return;
        }
        let overlay = self.clone();
        glib::timeout_add_local(FRAME, move || {
            // Once more when all is in place, for the last picture.
            overlay.refresh();
            let goes_on = overlay.picture.borrow().still_moves();
            overlay.moving.set(goes_on);
            if goes_on {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }

    fn fly(&self, to: Point, pulse: bool, persistent: bool) {
        {
            let mut p = self.picture.borrow_mut();
            let now = Instant::now();
            if !pulse && p.persistent == persistent && p.agent.is_some_and(|a| a.to == to) {
                return;
            }
            let from = p.agent.map_or(p.origin.unwrap_or(to), |a| a.at(now));
            let distance = (to.0 - from.0).hypot(to.1 - from.1);
            let flight = if distance < 1.0 {
                Duration::ZERO
            } else if !persistent {
                Duration::from_millis(90)
            } else {
                Duration::from_secs_f64((0.10 + distance * 0.00012).min(0.28))
            };
            p.agent = Some(Cursor {
                from,
                to,
                start: now,
                flight,
                pulse,
            });
            p.persistent = persistent;
            p.serial += 1;
        }
        self.refresh();
        self.animate();
    }

    pub fn persistent(&self) -> bool {
        self.picture.borrow().persistent
    }

    pub fn begin(&self, origin: Option<Point>, scoped: bool) {
        self.clear();
        let mut p = self.picture.borrow_mut();
        p.origin = origin;
        p.persistent = scoped;
    }

    pub fn indicate(&self, x: f64, y: f64, ready: std::sync::mpsc::Sender<()>) {
        self.picture.borrow_mut().ready = Some(ready);
        self.agent(x, y, Instant::now() + Duration::from_millis(480));
    }

    pub fn hide_agent(&self) {
        {
            let mut p = self.picture.borrow_mut();
            p.agent = None;
            p.ready = None;
            p.serial += 1;
        }
        self.refresh();
    }

    pub fn end_task(&self) {
        {
            let mut p = self.picture.borrow_mut();
            p.ink.retain(|(ink, _)| !matches!(ink, Ink::Point { .. }));
            p.origin = None;
            p.persistent = false;
        }
        self.hide_agent();
    }

    pub fn agent(&self, x: f64, y: f64, until: Instant) {
        let persistent = self.picture.borrow().persistent;
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() && !persistent {
            return;
        }
        self.fly((x, y), true, persistent);
        if persistent {
            return;
        }
        let serial = self.picture.borrow().serial;
        let overlay = self.clone();
        glib::timeout_add_local_once(left, move || {
            if overlay.picture.borrow().serial == serial {
                overlay.picture.borrow_mut().agent = None;
                overlay.refresh();
            }
        });
    }

    pub fn clear(&self) {
        {
            let mut picture = self.picture.borrow_mut();
            picture.ink.clear();
            picture.origin = None;
            picture.ready = None;
            picture.agent = None;
            picture.persistent = false;
            picture.serial += 1;
        }
        self.refresh();
    }

    pub fn clear_after(&self, wait: Duration) {
        let ended = Instant::now();
        let overlay = self.clone();
        glib::timeout_add_local_once(wait, move || {
            overlay
                .picture
                .borrow_mut()
                .ink
                .retain(|(_, since)| *since > ended);
            overlay.refresh();
        });
    }
}

#[test]
fn cursor_eases_to_actual_targets_across_negative_monitor_origins() {
    let now = Instant::now();
    let a = Cursor {
        from: (-400., -1000.),
        to: (2200., -80.),
        start: now,
        flight: Duration::from_millis(240),
        pulse: false,
    };
    assert_eq!(a.at(now), a.from);
    assert_eq!(a.at(now + Duration::from_millis(120)), (900., -540.));
    assert_eq!(a.at(now + Duration::from_secs(30)), a.to);
}

/// For whoever takes pictures of the screen.
fn tell_whether_marked(panes: &[Pane], picture: &Picture) {
    let marked = (picture.agent.is_some() && !picture.persistent)
        || panes.iter().any(|pane| pane.marked.get());
    if !marked && let Some(display) = gdk::Display::default() {
        display.flush();
    }
    MARKER_SHOWS.store(marked, Ordering::SeqCst);
}

pub fn see_through(window: &gtk::Window) {
    if let Some(screen) = WidgetExt::screen(window) {
        window.set_visual(screen.rgba_visual().as_ref());
    }
    window.set_app_paintable(true);
}

/// A white edge keeps the colour visible on any background.
fn outline(cr: &Context, width: f64) -> Result<(), cairo::Error> {
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
    cr.set_line_width(width + 3.0);
    cr.stroke_preserve()?;
    cr.set_source_rgb(CANOPY.0, CANOPY.1, CANOPY.2);
    cr.set_line_width(width);
    cr.stroke()
}

fn paint(cr: &Context, picture: &Picture, place: gdk::Rectangle) -> Result<(), cairo::Error> {
    for (shape, since) in &picture.ink {
        let part = progress(*since, DRAWN_IN);
        match shape {
            Ink::Point { x, y, label } => {
                let away = 14.0 * (1.0 - part);
                pointer(cr, *x + away, *y + away)?;
                caption(cr, *x + 24.0 + away, *y + 26.0 + away, label)?;
            }
            Ink::Circle { x, y, r } => {
                cr.new_path();
                cr.arc(*x, *y, r.max(6.0), -PI / 2.0, -PI / 2.0 + part * TAU);
                outline(cr, 3.0)?;
            }
            Ink::Arrow { x1, y1, x2, y2 } => {
                let angle = (y2 - y1).atan2(x2 - x1);
                let (x2, y2) = (x1 + (x2 - x1) * part, y1 + (y2 - y1) * part);
                cr.new_path();
                cr.move_to(*x1, *y1);
                cr.line_to(x2, y2);
                for side in [PI * 0.83, -PI * 0.83] {
                    cr.move_to(x2, y2);
                    cr.line_to(
                        x2 + 16.0 * (angle + side).cos(),
                        y2 + 16.0 * (angle + side).sin(),
                    );
                }
                outline(cr, 3.0)?;
            }
            Ink::Highlight(r) => {
                cr.push_group();
                cr.new_path();
                round_box(cr, r.x, r.y, r.w, r.h, 8.0);
                cr.set_source_rgba(CANOPY.0, CANOPY.1, CANOPY.2, 0.18);
                cr.fill_preserve()?;
                outline(cr, 2.0)?;
                cr.pop_group_to_source()?;
                cr.paint_with_alpha(part)?;
            }
            Ink::Clear => {}
        }
    }
    if let Some(cursor) = picture.agent {
        let (x, y) = cursor.at(Instant::now());
        let arrived = cursor.start + cursor.flight;
        if cursor.pulse && Instant::now() >= arrived && arrived.elapsed() < PULSE {
            ripple(cr, x, y, progress(arrived, PULSE))?;
        }
        agent_cursor(cr, x, y, place)?;
    }
    Ok(())
}

// A white keyline and a dark outer edge keep the orange pointer distinct
// from the system pointer on light and dark surfaces.
fn agent_cursor(cr: &Context, x: f64, y: f64, place: gdk::Rectangle) -> Result<(), cairo::Error> {
    cr.save()?;
    cr.translate(x, y);
    let right = f64::from(place.x() + place.width()) - x;
    let bottom = f64::from(place.y() + place.height()) - y;
    cr.scale(
        if right < 34. { -1. } else { 1. },
        if bottom < 40. { -1. } else { 1. },
    );
    cr.move_to(0., 0.);
    for (a, b) in [
        (5., 30.),
        (11., 21.),
        (17., 33.),
        (23., 30.),
        (17., 18.),
        (28., 18.),
    ] {
        cr.line_to(a, b);
    }
    cr.close_path();
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_source_rgba(0.08, 0.05, 0.04, 0.72);
    cr.set_line_width(5.);
    cr.stroke_preserve()?;
    cr.set_source_rgb(1., 1., 1.);
    cr.set_line_width(3.);
    cr.stroke_preserve()?;
    cr.set_source_rgb(CANOPY.0, CANOPY.1, CANOPY.2);
    cr.fill()?;
    cr.restore()?;
    let left = if right >= 119. { x + 27. } else { x - 112. };
    let top = if bottom >= 54. { y + 23. } else { y - 48. };
    cr.new_path();
    round_box(cr, left, top, 84., 25., 12.5);
    cr.set_source_rgba(0.10, 0.09, 0.09, 0.96);
    cr.fill_preserve()?;
    cr.set_source_rgb(CANOPY.0, CANOPY.1, CANOPY.2);
    cr.set_line_width(1.5);
    cr.stroke()?;
    cr.arc(left + 12., top + 12.5, 3.5, 0., TAU);
    cr.fill()?;
    cr.select_font_face(
        "sans-serif",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Bold,
    );
    cr.set_font_size(13.);
    cr.set_source_rgb(1., 0.98, 0.96);
    cr.move_to(left + 21., top + 17.);
    cr.show_text("Freefall")
}

fn ripple(cr: &Context, x: f64, y: f64, part: f64) -> Result<(), cairo::Error> {
    let fade = 1.0 - part * 0.8;
    cr.new_path();
    cr.arc(x, y, 6.0 + 16.0 * part, 0.0, TAU);
    cr.set_source_rgba(CANOPY.0, CANOPY.1, CANOPY.2, 0.22 * fade);
    cr.fill_preserve()?;
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.8 * fade);
    cr.set_line_width(4.5);
    cr.stroke_preserve()?;
    cr.set_source_rgba(CANOPY.0, CANOPY.1, CANOPY.2, fade);
    cr.set_line_width(2.5);
    cr.stroke()
}

/// The Freefall mark with its tip on the spot.
fn pointer(cr: &Context, x: f64, y: f64) -> Result<(), cairo::Error> {
    cr.save()?;
    cr.translate(x - TIP.0 * POINTER, y - TIP.1 * POINTER);
    cr.scale(POINTER, POINTER);
    mark::outline(cr);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.set_line_width(4.0 / POINTER);
    cr.stroke()?;
    mark::body(cr, CANOPY)?;
    cr.restore()
}

fn caption(cr: &Context, x: f64, y: f64, text: &str) -> Result<(), cairo::Error> {
    if text.is_empty() {
        return Ok(());
    }
    cr.select_font_face(
        "sans-serif",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Bold,
    );
    cr.set_font_size(14.0);
    let size = cr.text_extents(text)?;
    cr.new_path();
    round_box(cr, x - 12.0, y - 6.0, size.x_advance() + 24.0, 29.0, 14.5);
    cr.set_source_rgba(0.078, 0.086, 0.106, 0.96);
    cr.fill_preserve()?;
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.18);
    cr.set_line_width(1.0);
    cr.stroke()?;
    cr.set_source_rgb(0.95, 0.953, 0.961);
    cr.move_to(x, y + 13.5);
    cr.show_text(text)
}
