//! The Freefall mark. Its colour and the ring around it say how things are.

use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::cairo::{self, Context};
use gtk::glib;
use gtk::prelude::*;

use super::icons::trace;

const SHAPE: &str = "M 6 4 L 44 15 C 55 18 62 28 62 38 C 62 52 51 62 38 62 C 27 62 18 55 15 45 Z";
const GRID: f64 = 64.0;
pub const TIP: (f64, f64) = (6.0, 4.0);
const FRAME: Duration = Duration::from_millis(33);
const ROUND: f64 = 1.1;
const RING: f64 = 2.0;

pub type Colour = (f64, f64, f64);
pub const CANOPY: Colour = (1.0, 0.447, 0.275);
const AMBER: Colour = (0.949, 0.651, 0.0);
const GREEN: Colour = (0.122, 0.663, 0.443);
const RED: Colour = (0.89, 0.212, 0.353);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    Ready,
    Working,
    Asking,
    Ok,
    Failed,
}

impl Look {
    fn colour(self) -> Colour {
        match self {
            Look::Ready | Look::Working => CANOPY,
            Look::Asking => AMBER,
            Look::Ok => GREEN,
            Look::Failed => RED,
        }
    }
}

#[derive(Clone)]
pub struct Mark {
    pub area: gtk::DrawingArea,
    look: Rc<Cell<Look>>,
    /// How much of the time to answer is left, from 1 to 0.
    left: Rc<Cell<Option<f64>>>,
    turning: Rc<Cell<bool>>,
}

impl Mark {
    pub fn new(size: i32) -> Mark {
        let area = gtk::DrawingArea::new();
        area.set_size_request(size, size);
        area.set_valign(gtk::Align::Center);
        let mark = Mark {
            area,
            look: Rc::new(Cell::new(Look::Ready)),
            left: Rc::default(),
            turning: Rc::default(),
        };
        let born = Instant::now();
        let (look, left) = (mark.look.clone(), mark.left.clone());
        mark.area.connect_draw(move |area, cr| {
            let size = f64::from(area.allocated_width());
            let turn = born.elapsed().as_secs_f64() / ROUND;
            paint(cr, size, look.get(), left.get(), turn).ok();
            glib::Propagation::Proceed
        });
        let (look, turning) = (mark.look.clone(), mark.turning.clone());
        mark.area
            .connect_map(move |area| turn(area, &look, &turning));
        mark
    }

    pub fn set(&self, look: Look) {
        self.look.set(look);
        if look != Look::Asking {
            self.left.set(None);
        }
        self.area.queue_draw();
        turn(&self.area, &self.look, &self.turning);
    }

    pub fn set_left(&self, left: f64) {
        self.left.set(Some(left.clamp(0.0, 1.0)));
        self.area.queue_draw();
    }
}

/// Keeps the ring going round, only for as long as someone can see it.
fn turn(area: &gtk::DrawingArea, look: &Rc<Cell<Look>>, turning: &Rc<Cell<bool>>) {
    let moves = area.settings().is_none_or(|s| s.is_gtk_enable_animations());
    if !moves || look.get() != Look::Working || turning.replace(true) {
        return;
    }
    let (area, look, turning) = (area.downgrade(), look.clone(), turning.clone());
    glib::timeout_add_local(FRAME, move || {
        let seen = area.upgrade().filter(|area| area.is_mapped());
        let Some(area) = seen.filter(|_| look.get() == Look::Working) else {
            turning.set(false);
            return glib::ControlFlow::Break;
        };
        area.queue_draw();
        glib::ControlFlow::Continue
    });
}

fn paint(
    cr: &Context,
    size: f64,
    look: Look,
    left: Option<f64>,
    turn: f64,
) -> Result<(), cairo::Error> {
    let colour = look.colour();
    let middle = size / 2.0;
    let ring = match look {
        Look::Working => Some((turn.fract() * TAU, 0.3)),
        Look::Asking => left.map(|left| (-FRAC_PI_2, left)),
        _ => None,
    };
    if let Some((from, part)) = ring {
        let radius = middle - RING / 2.0;
        cr.set_line_width(RING);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
        cr.arc(middle, middle, radius, 0.0, TAU);
        cr.stroke()?;
        cr.set_source_rgb(colour.0, colour.1, colour.2);
        cr.arc(middle, middle, radius, from, from + part * TAU);
        cr.stroke()?;
    }
    let part = if ring.is_some() { 0.5 } else { 0.78 };
    cr.translate(middle - size * part / 2.0, middle - size * part / 2.0);
    cr.scale(size * part / GRID, size * part / GRID);
    body(cr, colour)
}

/// The shape on its own grid, its tip at `TIP`.
pub fn body(cr: &Context, colour: Colour) -> Result<(), cairo::Error> {
    let lit = |part: f64, light: f64| part + (1.0 - part) * light;
    let shade = cairo::LinearGradient::new(6.0, 4.0, 58.0, 58.0);
    shade.add_color_stop_rgb(
        0.0,
        lit(colour.0, 0.28),
        lit(colour.1, 0.28),
        lit(colour.2, 0.28),
    );
    shade.add_color_stop_rgb(0.6, colour.0, colour.1, colour.2);
    shade.add_color_stop_rgb(1.0, colour.0 * 0.9, colour.1 * 0.85, colour.2 * 0.85);
    outline(cr);
    cr.set_source(&shade)?;
    cr.fill()
}

pub fn outline(cr: &Context) {
    cr.new_path();
    trace(cr, SHAPE);
}
