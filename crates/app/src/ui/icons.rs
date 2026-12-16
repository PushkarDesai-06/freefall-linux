//! The panel's own icons, so that it looks the same with every icon theme.
//! They are drawn on a grid of 16 and take the text colour of their place.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use gtk::cairo::{self, Context};
use gtk::glib;
use gtk::prelude::*;

const GRID: f64 = 16.0;
const LINE: f64 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Icon {
    Background,
    Bolt,
    Check,
    Clock,
    Copy,
    Down,
    Drive,
    DryRun,
    Folder,
    Grip,
    Guide,
    Model,
    Pencil,
    Retry,
    Screen,
    Send,
    Shield,
    Stop,
    Up,
    Warning,
    Window,
}

impl Icon {
    fn path(self) -> &'static str {
        match self {
            Icon::Background => {
                "M 8 2 L 14 5.25 L 8 8.5 L 2 5.25 Z \
                 M 2.5 8.25 L 8 11.25 L 13.5 8.25 M 2.5 11 L 8 14 L 13.5 11"
            }
            Icon::Bolt => "M 8.75 1.75 L 3.5 9 L 7.5 9 L 7 14.25 L 12.5 6.75 L 8.5 6.75 Z",
            Icon::Check => "M 3.25 8.5 L 6.5 11.75 L 12.75 4.75",
            Icon::Clock => "O 8 8 6 M 8 4.75 L 8 8 L 10.25 9.5",
            Icon::Copy => {
                "R 5.75 5.75 8 8 1.5 M 3.75 10.25 C 2.9 10.25 2.25 9.6 2.25 8.75 L 2.25 3.75 \
                 C 2.25 2.9 2.9 2.25 3.75 2.25 L 8.75 2.25 C 9.6 2.25 10.25 2.9 10.25 3.75"
            }
            Icon::Down => "M 4.5 6.5 L 8 10 L 11.5 6.5",
            Icon::Up => "M 4.5 9.5 L 8 6 L 11.5 9.5",
            Icon::Drive => "M 3 2.5 L 13.25 6.75 L 8.75 8.5 L 7 13 Z",
            Icon::DryRun => {
                "M 2.25 4.25 L 3.5 5.5 L 5.5 2.75 M 8 4.25 L 14 4.25 \
                 M 2.25 11.25 L 3.5 12.5 L 5.5 9.75 M 8 11.25 L 14 11.25"
            }
            Icon::Grip => {
                "M 6 4 L 6 4 M 10 4 L 10 4 M 6 8 L 6 8 M 10 8 L 10 8 M 6 12 L 6 12 M 10 12 L 10 12"
            }
            Icon::Folder => {
                "M 2 4.5 C 2 3.7 2.7 3 3.5 3 L 6 3 L 7.5 4.75 L 12.5 4.75 \
                 C 13.3 4.75 14 5.4 14 6.25 L 14 11.5 C 14 12.3 13.3 13 12.5 13 \
                 L 3.5 13 C 2.7 13 2 12.3 2 11.5 Z"
            }
            Icon::Guide => "O 8 8 6 M 10.75 5.25 L 9.1 9.1 L 5.25 10.75 L 6.9 6.9 Z",
            Icon::Model => {
                "M 8 1.75 C 8.4 5.6 10.4 7.6 14.25 8 C 10.4 8.4 8.4 10.4 8 14.25 \
                 C 7.6 10.4 5.6 8.4 1.75 8 C 5.6 7.6 7.6 5.6 8 1.75 Z"
            }
            Icon::Pencil => {
                "M 7.5 3 L 4.25 3 C 3.3 3 2.5 3.8 2.5 4.75 L 2.5 11.75 C 2.5 12.7 3.3 13.5 4.25 13.5 \
                 L 11.25 13.5 C 12.2 13.5 13 12.7 13 11.75 L 13 8.5 \
                 M 6.25 9.75 L 6.75 7.5 L 12 2.25 C 12.5 1.75 13.25 1.75 13.75 2.25 \
                 C 14.25 2.75 14.25 3.5 13.75 4 L 8.5 9.25 Z"
            }
            Icon::Retry => {
                "M 13 8 C 13 10.8 10.8 13 8 13 C 5.2 13 3 10.8 3 8 C 3 5.2 5.2 3 8 3 \
                 C 9.9 3 11.6 4.1 12.5 5.75 M 12.75 2.5 L 12.75 5.75 L 9.5 5.75"
            }
            Icon::Screen => "R 1.75 2.5 12.5 8.5 1.5 M 8 11 L 8 13.5 M 5 13.5 L 11 13.5",
            Icon::Send => "M 8 12.75 L 8 3.25 M 3.9 7.35 L 8 3.25 L 12.1 7.35",
            Icon::Shield => {
                "M 8 1.75 L 13 3.75 L 13 7.5 C 13 10.75 10.9 13.1 8 14.25 \
                 C 5.1 13.1 3 10.75 3 7.5 L 3 3.75 Z"
            }
            Icon::Stop => "R 4 4 8 8 1.75",
            Icon::Warning => "O 8 8 6 M 8 4.9 L 8 8.6 M 8 11 L 8 11.05",
            Icon::Window => "R 2 2.75 12 10.5 1.5 M 2 6 L 14 6",
        }
    }

    fn is_solid(self) -> bool {
        self == Icon::Stop
    }
}

/// Follows a path: `M`ove, `L`ine, `C`urve, `Z` to close, as in SVG, and
/// besides a circle (`O x y r`) and a rounded box (`R x y w h r`).
pub fn trace(cr: &Context, path: &str) {
    let mut parts = path.split_whitespace();
    while let Some(letter) = parts.next() {
        let mut next = || parts.next().and_then(|n| n.parse().ok()).unwrap_or(0.0);
        match letter {
            "M" => cr.move_to(next(), next()),
            "L" => cr.line_to(next(), next()),
            "C" => cr.curve_to(next(), next(), next(), next(), next(), next()),
            "O" => {
                let (x, y, r) = (next(), next(), next());
                cr.new_sub_path();
                cr.arc(x, y, r, 0.0, TAU);
            }
            "R" => round_box(cr, next(), next(), next(), next(), next()),
            _ => cr.close_path(),
        }
    }
}

pub fn round_box(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, PI + FRAC_PI_2);
    cr.close_path();
}

pub fn icon(which: Icon, size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(size, size);
    area.set_halign(gtk::Align::Center);
    area.set_valign(gtk::Align::Center);
    area.style_context().add_class("icon");
    area.connect_draw(move |area, cr| {
        let style = area.style_context();
        let colour = style.color(style.state());
        let scale = f64::from(size) / GRID;
        cr.scale(scale, scale);
        cr.set_source_rgba(colour.red(), colour.green(), colour.blue(), colour.alpha());
        trace(cr, which.path());
        if which.is_solid() {
            cr.fill().ok();
        } else {
            cr.set_line_width(LINE);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.stroke().ok();
        }
        glib::Propagation::Proceed
    });
    area
}
