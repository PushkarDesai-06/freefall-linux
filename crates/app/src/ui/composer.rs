//! Where the user writes what to do: one box with the text, what is chosen for
//! it, and the button that sends it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk::keys::constants as key;
use gtk::glib;
use gtk::prelude::*;

use super::icons::{Icon, icon};
use super::{column, label, name_it, row};

const TALLEST: i32 = 140;
const REMEMBERED: usize = 20;

pub struct Composer {
    pub view: gtk::Box,
    pub chips: gtk::Box,
    pub send: gtk::Button,
    text: gtk::TextView,
    scroll: gtk::ScrolledWindow,
    placeholder: gtk::Label,
    /// What was asked since the app started, the latest last.
    asked: RefCell<Vec<String>>,
    /// Those that began a chat, and so make sense on their own.
    openers: RefCell<Vec<String>>,
    /// Which of them is in the box.
    recalled: Cell<Option<usize>>,
}

impl Composer {
    pub fn new() -> Rc<Composer> {
        let composer = Rc::new(Composer {
            view: column(6),
            chips: row(2),
            send: gtk::Button::new(),
            text: gtk::TextView::new(),
            scroll: gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE),
            placeholder: label("", "placeholder"),
            asked: RefCell::default(),
            openers: RefCell::default(),
            recalled: Cell::default(),
        });
        composer.arrange();
        composer.connect();
        composer
    }

    fn arrange(&self) {
        self.view.style_context().add_class("composer");
        self.text.set_wrap_mode(gtk::WrapMode::WordChar);
        self.text.set_accepts_tab(false);
        self.text.set_hexpand(true);
        self.scroll
            .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        self.scroll.add(&self.text);
        let sheet = gtk::Overlay::new();
        sheet.add(&self.scroll);
        self.placeholder.set_halign(gtk::Align::Start);
        self.placeholder.set_valign(gtk::Align::Start);
        sheet.add_overlay(&self.placeholder);
        sheet.set_overlay_pass_through(&self.placeholder, true);
        self.send.add(&icon(Icon::Send, 16));
        self.send.style_context().add_class("send");
        self.send.set_valign(gtk::Align::End);
        self.send.set_sensitive(false);
        name_it(&self.send, "Start");
        let foot = row(8);
        self.chips.style_context().add_class("chips");
        self.chips.set_hexpand(true);
        foot.add(&self.chips);
        foot.add(&self.send);
        self.view.add(&sheet);
        self.view.add(&foot);
    }

    fn connect(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.buffer().connect_changed(move |_| {
            if let Some(this) = this.upgrade() {
                let empty = this.is_empty();
                this.placeholder.set_visible(empty);
                this.send.set_sensitive(!this.text().is_empty());
                this.grow();
            }
        });
        let this = Rc::downgrade(self);
        self.text.connect_size_allocate(move |_, _| {
            if let Some(this) = this.upgrade() {
                this.grow();
            }
        });
        let this = Rc::downgrade(self);
        self.text.connect_preedit_changed(move |_, half_typed| {
            if let Some(this) = this.upgrade() {
                this.placeholder
                    .set_visible(half_typed.is_empty() && this.is_empty());
            }
        });
        for (signal, active) in [("focus-in-event", true), ("focus-out-event", false)] {
            let view = self.view.clone();
            self.text.connect_local(signal, false, move |_| {
                let style = view.style_context();
                if active {
                    style.add_class("active");
                } else {
                    style.remove_class("active");
                }
                Some(false.to_value())
            });
        }
        let this = Rc::downgrade(self);
        self.text.connect_key_press_event(move |text, event| {
            let Some(this) = this.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let held = event.state() & gtk::accelerator_get_default_mod_mask();
            let ours = match event.keyval() {
                // An input method may need Enter to finish a word.
                key::Return | key::KP_Enter if held.is_empty() => {
                    if !text.im_context_filter_keypress(event) {
                        this.send.emit_clicked();
                    }
                    true
                }
                key::Up if held.is_empty() => this.recall(true),
                key::Down if held.is_empty() => this.recall(false),
                _ => false,
            };
            if ours {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }

    /// As tall as its text, up to a limit. The list of lines is right only once
    /// GTK has wrapped them.
    fn grow(self: &Rc<Self>) {
        let this = self.clone();
        glib::idle_add_local_once(move || {
            let end = this.text.iter_location(&this.buffer().end_iter());
            let tall = (end.y() + end.height()).clamp(1, TALLEST);
            if this.scroll.min_content_height() != tall {
                this.scroll.set_min_content_height(tall);
            }
            // It had scrolled down for a line that has its own place by now.
            if tall < TALLEST {
                this.scroll.vadjustment().set_value(0.0);
            }
        });
    }

    fn buffer(&self) -> gtk::TextBuffer {
        self.text.buffer().expect("every text view has one")
    }

    fn is_empty(&self) -> bool {
        self.buffer().char_count() == 0
    }

    pub fn text(&self) -> String {
        let buffer = self.buffer();
        let (start, end) = buffer.bounds();
        let text = buffer.text(&start, &end, false);
        text.map_or_else(String::new, |t| t.trim().to_string())
    }

    pub fn set_text(&self, text: &str) {
        self.recalled.set(None);
        self.buffer().set_text(text);
    }

    pub fn set_placeholder(&self, text: &str) {
        self.placeholder.set_text(text);
        if let Some(accessible) = self.text.accessible() {
            accessible.set_name(text);
        }
    }

    pub fn focus(&self) {
        self.text.grab_focus();
    }

    pub fn remember(&self, text: &str, opens_chat: bool) {
        add_latest(&mut self.asked.borrow_mut(), text);
        if opens_chat {
            add_latest(&mut self.openers.borrow_mut(), text);
        }
        self.recalled.set(None);
    }

    /// What chats began with, the latest first.
    pub fn recent(&self, count: usize) -> Vec<String> {
        let openers = self.openers.borrow();
        openers.iter().rev().take(count).cloned().collect()
    }

    /// Puts an earlier or later request in the box, as long as that loses
    /// nothing the user typed. False when the arrow key is for the text.
    fn recall(&self, earlier: bool) -> bool {
        let asked = self.asked.borrow();
        let here = self
            .recalled
            .get()
            .filter(|&at| asked.get(at).is_some_and(|a| *a == self.text()));
        let to = match (here, earlier) {
            (None, true) if self.is_empty() => asked.len().checked_sub(1),
            (Some(at), true) => Some(at.saturating_sub(1)),
            (Some(at), false) => Some(at + 1),
            _ => return false,
        };
        let Some(to) = to else {
            return false;
        };
        let text = asked.get(to).cloned();
        drop(asked);
        self.set_text(text.as_deref().unwrap_or_default());
        self.recalled.set(text.map(|_| to));
        true
    }
}

fn add_latest(list: &mut Vec<String>, text: &str) {
    list.retain(|old| old != text);
    list.push(text.into());
    let old = list.len().saturating_sub(REMEMBERED);
    list.drain(..old);
}
