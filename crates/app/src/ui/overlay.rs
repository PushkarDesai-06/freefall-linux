//! A see-through, click-through layer over each display for the agent's
//! marker and for what it points at. It is on screen only while it shows
//! something.

use std::cell::RefCell;
use std::f64::consts::{PI, TAU};
use std::rc::Rc;
use std::time::Duration;

use freefall_core::session::{Ink, MARKER};
use gtk::cairo::{self, Context, Operator};
use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk_layer_shell::{Edge, Layer, LayerShell};

const NAMESPACE: &str = "freefall-overlay";
const CANOPY: (f64, f64, f64) = (1.0, 0.447, 0.275);

#[derive(Default)]
struct Picture {
    ink: Vec<Ink>,
    agent: Option<(f64, f64)>,
    /// Tells an old marker's timer that a newer marker took its place.
    serial: u64,
}

struct Pane {
    window: gtk::Window,
    place: gdk::Rectangle,
}

#[derive(Clone)]
pub struct Overlay {
    panes: Rc<RefCell<Vec<Pane>>>,
    picture: Rc<RefCell<Picture>>,
}

impl Overlay {
    pub fn new() -> Overlay {
        let overlay = Overlay {
            panes: Rc::default(),
            picture: Rc::default(),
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
        window.set_monitor(monitor);
        window.set_exclusive_zone(-1);
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            window.set_anchor(edge, true);
        }
        see_through(&window);
        window.connect_realize(|w| w.input_shape_combine_region(Some(&cairo::Region::create())));
        let place = monitor.geometry();
        let picture = self.picture.clone();
        window.connect_draw(move |_, cr| {
            cr.set_operator(Operator::Source);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            cr.paint().ok();
            cr.set_operator(Operator::Over);
            cr.translate(-place.x() as f64, -place.y() as f64);
            paint(cr, &picture.borrow()).ok();
            glib::Propagation::Stop
        });
        Pane { window, place }
    }

    fn refresh(&self) {
        let picture = self.picture.borrow();
        for pane in self.panes.borrow().iter() {
            let holds = |x: f64, y: f64| {
                let p = &pane.place;
                let (left, top) = (p.x() as f64, p.y() as f64);
                x >= left && y >= top && x < left + p.width() as f64 && y < top + p.height() as f64
            };
            let agent_here = picture.agent.is_some_and(|(x, y)| holds(x, y));
            if agent_here || !picture.ink.is_empty() {
                pane.window.show_all();
                pane.window.queue_draw();
            } else {
                pane.window.hide();
            }
        }
    }

    pub fn ink(&self, ink: Ink) {
        {
            let mut picture = self.picture.borrow_mut();
            match ink {
                Ink::Clear => picture.ink.clear(),
                shape => picture.ink.push(shape),
            }
        }
        self.refresh();
    }

    /// Shows for a moment where the agent acts.
    pub fn agent(&self, x: f64, y: f64) {
        let serial = {
            let mut picture = self.picture.borrow_mut();
            picture.agent = Some((x, y));
            picture.serial += 1;
            picture.serial
        };
        self.refresh();
        let overlay = self.clone();
        glib::timeout_add_local_once(MARKER, move || {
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
            picture.agent = None;
            picture.serial += 1;
        }
        self.refresh();
    }

    pub fn clear_after(&self, wait: Duration) {
        let serial = self.picture.borrow().serial;
        let overlay = self.clone();
        glib::timeout_add_local_once(wait, move || {
            if overlay.picture.borrow().serial == serial {
                overlay.clear();
            }
        });
    }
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

fn paint(cr: &Context, picture: &Picture) -> Result<(), cairo::Error> {
    for shape in &picture.ink {
        match shape {
            Ink::Point { x, y, label } => {
                pointer(cr, *x, *y)?;
                caption(cr, *x + 20.0, *y + 22.0, label)?;
            }
            Ink::Circle { x, y, r } => {
                cr.new_path();
                cr.arc(*x, *y, r.max(6.0), 0.0, TAU);
                outline(cr, 3.0)?;
            }
            Ink::Arrow { x1, y1, x2, y2 } => {
                let angle = (y2 - y1).atan2(x2 - x1);
                cr.new_path();
                cr.move_to(*x1, *y1);
                cr.line_to(*x2, *y2);
                for side in [PI * 0.83, -PI * 0.83] {
                    cr.move_to(*x2, *y2);
                    cr.line_to(
                        x2 + 16.0 * (angle + side).cos(),
                        y2 + 16.0 * (angle + side).sin(),
                    );
                }
                outline(cr, 3.0)?;
            }
            Ink::Highlight(r) => {
                cr.new_path();
                cr.rectangle(r.x, r.y, r.w, r.h);
                cr.set_source_rgba(CANOPY.0, CANOPY.1, CANOPY.2, 0.18);
                cr.fill_preserve()?;
                outline(cr, 2.0)?;
            }
            Ink::Clear => {}
        }
    }
    if let Some((x, y)) = picture.agent {
        cr.new_path();
        cr.arc(x, y, 14.0, 0.0, TAU);
        outline(cr, 2.5)?;
        pointer(cr, x, y)?;
    }
    Ok(())
}

fn pointer(cr: &Context, x: f64, y: f64) -> Result<(), cairo::Error> {
    cr.new_path();
    cr.move_to(x, y);
    for (dx, dy) in [(0.0, 18.0), (5.0, 13.5), (12.5, 13.0)] {
        cr.line_to(x + dx, y + dy);
    }
    cr.close_path();
    outline(cr, 1.0)?;
    cr.move_to(x, y);
    for (dx, dy) in [(0.0, 18.0), (5.0, 13.5), (12.5, 13.0)] {
        cr.line_to(x + dx, y + dy);
    }
    cr.close_path();
    cr.fill()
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
    cr.rectangle(x - 8.0, y - 4.0, size.x_advance() + 16.0, 24.0);
    cr.set_source_rgba(0.082, 0.09, 0.11, 0.95);
    cr.fill()?;
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.move_to(x, y + 13.0);
    cr.show_text(text)
}
