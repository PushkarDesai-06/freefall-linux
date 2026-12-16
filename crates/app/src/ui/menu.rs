//! A list to choose from, inside the panel. Wayland lets a program open a
//! popup only in answer to a click, so a list that fills up later cannot be
//! one.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib, pango};

use super::icons::{Icon, icon};
use super::{column, cut_to_fit, label, name_it, row};

const HEIGHT: i32 = 400;
const NAME_WIDTH: i32 = 128;
const PICTURE: i32 = 18;
/// It floats over the list, and must not cover the switch.
const SCROLL_BAR: i32 = 12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Which {
    Mode,
    Sight,
    Model,
}

#[derive(Clone)]
pub enum Picture {
    Own(Icon),
    App(gio::Icon),
}

impl Picture {
    fn widget(&self, size: i32) -> gtk::Widget {
        match self {
            Picture::Own(which) => {
                let own = icon(*which, size - 2);
                own.set_margin_start(1);
                own.set_margin_end(1);
                own.upcast()
            }
            Picture::App(theirs) => {
                let image = gtk::Image::from_gicon(theirs, gtk::IconSize::Menu);
                image.set_pixel_size(size);
                image.upcast()
            }
        }
    }
}

pub struct Item {
    pub picture: Option<Picture>,
    pub name: String,
    pub about: String,
    pub chosen: bool,
    pub choose: Box<dyn Fn()>,
}

pub struct Fast {
    pub on: bool,
    pub changed: Box<dyn Fn(bool)>,
}

#[derive(Default)]
pub struct Section {
    pub heading: &'static str,
    pub fast: Option<Fast>,
    pub items: Vec<Item>,
    pub note: Option<String>,
}

/// The button that opens one of the lists, and shows what is chosen there.
pub struct Chip {
    pub button: gtk::Button,
    picture: gtk::Box,
    text: gtk::Label,
}

impl Chip {
    pub fn new(what: &str) -> Chip {
        let chip = Chip {
            button: gtk::Button::new(),
            picture: row(0),
            text: label("", "chosen-name"),
        };
        let face = row(6);
        chip.text.set_ellipsize(pango::EllipsizeMode::End);
        chip.text.set_max_width_chars(20);
        face.add(&chip.picture);
        face.add(&chip.text);
        face.add(&icon(Icon::Down, 12));
        chip.button.add(&face);
        chip.button.style_context().add_class("chip");
        name_it(&chip.button, what);
        chip
    }

    pub fn set(&self, picture: &Picture, text: &str) {
        self.picture.foreach(|old| self.picture.remove(old));
        self.picture.add(&picture.widget(16));
        self.picture.show_all();
        self.text.set_text(text);
    }

    pub fn set_open(&self, open: bool) {
        let style = self.button.style_context();
        if open {
            style.add_class("open");
        } else {
            style.remove_class("open");
        }
    }
}

pub struct Menu {
    pub view: gtk::ScrolledWindow,
    rows: gtk::Box,
    open: Cell<Option<Which>>,
}

impl Menu {
    pub fn new() -> Menu {
        let menu = Menu {
            view: gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE),
            rows: column(0),
            open: Cell::default(),
        };
        menu.view.style_context().add_class("menu");
        menu.view
            .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        menu.view.set_propagate_natural_height(true);
        menu.view.set_max_content_height(HEIGHT);
        menu.view.add(&menu.rows);
        menu
    }

    pub fn open(&self) -> Option<Which> {
        self.open.get()
    }

    pub fn set_open(&self, which: Option<Which>) {
        self.open.set(which);
    }

    pub fn fill(&self, sections: Vec<Section>) {
        self.rows.foreach(|old| self.rows.remove(old));
        for section in sections {
            if !section.heading.is_empty() {
                let heading = row(8);
                heading.style_context().add_class("heading");
                heading.set_margin_end(SCROLL_BAR);
                let name = label(section.heading, "provider");
                name.set_hexpand(true);
                heading.add(&name);
                if let Some(fast) = section.fast {
                    add_fast_switch(&heading, fast);
                }
                self.rows.add(&heading);
            }
            for item in section.items {
                self.rows.add(&item_row(item));
            }
            if let Some(note) = &section.note {
                let note = label(note, "quiet");
                note.style_context().add_class("note");
                note.set_line_wrap(true);
                note.set_max_width_chars(48);
                self.rows.add(&note);
            }
        }
        self.rows.show_all();
        self.go_to_chosen();
    }

    fn go_to_chosen(&self) {
        let rows = self.rows.clone();
        // Once the rows have their places, so that it scrolls to this one.
        glib::idle_add_local_once(move || {
            let rows = rows.children();
            let chosen = rows
                .iter()
                .find(|r| r.style_context().has_class("chosen"))
                .or(rows.first());
            if let Some(chosen) = chosen {
                chosen.grab_focus();
            }
        });
    }
}

fn add_fast_switch(heading: &gtk::Box, fast: Fast) {
    let switch = gtk::Switch::new();
    switch.set_valign(gtk::Align::Center);
    switch.set_active(fast.on);
    switch.connect_active_notify(move |switch| (fast.changed)(switch.is_active()));
    let what = "Codex answers sooner and uses up your plan faster";
    let name = label("Fast mode", "fast");
    name.set_tooltip_text(Some(what));
    switch.set_tooltip_text(Some(what));
    if let Some(accessible) = switch.accessible() {
        accessible.set_name("Fast mode");
    }
    heading.add(&icon(Icon::Bolt, 13));
    heading.add(&name);
    heading.add(&switch);
}

fn item_row(item: Item) -> gtk::Button {
    let line = row(10);
    if let Some(picture) = &item.picture {
        line.add(&picture.widget(PICTURE));
    }
    let name = label(&item.name, "name");
    line.add(&name);
    let about = label(&item.about, "quiet");
    if item.about.is_empty() {
        cut_to_fit(&name);
    } else {
        name.set_size_request(NAME_WIDTH, -1);
        cut_to_fit(&about);
        line.add(&about);
    }
    if item.chosen {
        let tick = icon(Icon::Check, 14);
        tick.style_context().add_class("tick");
        line.add(&tick);
    }
    let button = gtk::Button::new();
    button.add(&line);
    let style = button.style_context();
    style.add_class("item");
    if item.chosen {
        style.add_class("chosen");
    }
    button.set_has_tooltip(true);
    button.connect_query_tooltip(move |_, _, _, _, hint| {
        let cut = |text: &&gtk::Label| text.layout().is_some_and(|l| l.is_ellipsized());
        let cut = [&about, &name].into_iter().find(cut);
        hint.set_text(cut.map(|text| text.text()).as_deref());
        cut.is_some()
    });
    let choose = Rc::new(item.choose);
    button.connect_clicked(move |_| {
        // The list may be filled anew by this, and the button with it be gone.
        let choose = choose.clone();
        choose();
    });
    button
}
