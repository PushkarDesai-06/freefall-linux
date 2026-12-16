//! The conversation: what the user asked, what Freefall did, and its answers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, pango};

use super::icons::{Icon, icon};
use super::{column, icon_button, label, row};

const HEIGHT: i32 = 340;
const TURNS: usize = 40;
const STEPS: usize = 100;

pub struct Thread {
    pub view: gtk::ScrolledWindow,
    turns: gtk::Box,
    now: RefCell<Option<Turn>>,
    /// Stays at the end while things are added there.
    follow: Rc<Cell<bool>>,
    /// Only the last failure can be tried again.
    offer: RefCell<Option<gtk::Widget>>,
}

struct Turn {
    view: gtk::Box,
    again: Rc<dyn Fn()>,
    fold: Fold,
    said: Vec<String>,
    began: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    Done,
    /// By the user, which is no failure.
    Stopped,
    Failed,
}

/// The steps of one turn, behind one line that says how many there were.
struct Fold {
    button: gtk::Button,
    text: gtk::Label,
    arrows: [gtk::DrawingArea; 2],
    steps: gtk::Box,
    count: Cell<usize>,
}

pub fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn in_words(steps: usize, time: Duration) -> String {
    let steps = match steps {
        1 => "1 step".into(),
        n => format!("{n} steps"),
    };
    match time.as_secs() {
        s @ 0..60 => format!("{steps} in {} s", s.max(1)),
        _ => format!("{steps} in {} min", clock(time)),
    }
}

impl Fold {
    fn new() -> Fold {
        let fold = Fold {
            button: gtk::Button::new(),
            text: label("", "quiet"),
            arrows: [icon(Icon::Down, 12), icon(Icon::Up, 12)],
            steps: column(3),
            count: Cell::default(),
        };
        let face = row(6);
        face.add(&fold.text);
        for arrow in &fold.arrows {
            arrow.set_no_show_all(true);
            face.add(arrow);
        }
        fold.button.add(&face);
        fold.button.style_context().add_class("fold");
        fold.button.set_halign(gtk::Align::Start);
        fold.button.set_no_show_all(true);
        face.show_all();
        fold.steps.style_context().add_class("steps");
        fold.steps.set_no_show_all(true);
        fold.open(false);
        let steps = fold.steps.downgrade();
        let arrows = fold.arrows.clone().map(|arrow| arrow.downgrade());
        fold.button.connect_clicked(move |button| {
            let arrows = arrows.each_ref().map(|arrow| arrow.upgrade());
            if let (Some(steps), [Some(down), Some(up)]) = (steps.upgrade(), arrows) {
                unfold(button, &steps, [&down, &up], !steps.is_visible());
            }
        });
        fold
    }

    fn open(&self, open: bool) {
        unfold(&self.button, &self.steps, self.arrows.each_ref(), open);
    }

    fn add(&self, text: &str, failed: bool) {
        self.count.set(self.count.get() + 1);
        let step = paragraph(text, "step");
        if failed {
            step.style_context().add_class("failed");
        }
        self.steps.add(&step);
        step.show();
        let steps = self.steps.children();
        for old in &steps[..steps.len().saturating_sub(STEPS)] {
            self.steps.remove(old);
        }
    }
}

/// Not a method: a button must not own itself through what it does.
fn unfold(button: &gtk::Button, steps: &gtk::Box, arrows: [&gtk::DrawingArea; 2], open: bool) {
    steps.set_visible(open);
    arrows[0].set_visible(!open);
    arrows[1].set_visible(open);
    // Only for screen readers: a tooltip would cover the steps.
    if let Some(accessible) = button.accessible() {
        accessible.set_description(if open {
            "Hides the steps"
        } else {
            "Shows the steps"
        });
    }
}

fn paragraph(text: &str, class: &str) -> gtk::Label {
    let line = label(text, class);
    line.set_line_wrap(true);
    line.set_line_wrap_mode(pango::WrapMode::WordChar);
    line.set_max_width_chars(54);
    line
}

impl Thread {
    pub fn new() -> Thread {
        let thread = Thread {
            view: gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE),
            turns: column(14),
            now: RefCell::default(),
            follow: Rc::new(Cell::new(true)),
            offer: RefCell::default(),
        };
        thread.turns.style_context().add_class("thread");
        thread
            .view
            .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        thread.view.set_propagate_natural_height(true);
        thread.view.set_max_content_height(HEIGHT);
        thread.view.add(&thread.turns);
        let (view, follow) = (thread.view.clone(), thread.follow.clone());
        thread.turns.connect_size_allocate(move |_, _| {
            if follow.get() {
                let bar = view.vadjustment();
                bar.set_value(bar.upper() - bar.page_size());
            }
        });
        thread
    }

    pub fn is_empty(&self) -> bool {
        self.turns.children().is_empty()
    }

    /// A turn that is still going on stays: its answer needs a place.
    pub fn clear(&self) {
        let now = self.now.borrow().as_ref().map(|turn| turn.view.clone());
        for turn in self.turns.children() {
            if now.as_ref().is_none_or(|now| turn != *now) {
                self.turns.remove(&turn);
            }
        }
        self.offer.take();
    }

    /// `again` is for when it fails: to do the very same once more.
    pub fn begin(&self, asked: &str, again: impl Fn() + 'static) {
        self.withdraw_offer();
        self.follow.set(true);
        let turn = Turn {
            view: column(8),
            again: Rc::new(again),
            fold: Fold::new(),
            said: Vec::new(),
            began: Instant::now(),
        };
        let bubble = paragraph(asked, "you");
        bubble.set_halign(gtk::Align::End);
        bubble.set_max_width_chars(40);
        bubble.set_selectable(true);
        turn.view.add(&bubble);
        turn.view.add(&turn.fold.button);
        turn.view.add(&turn.fold.steps);
        let follow = self.follow.clone();
        // Opening the steps of an old turn must not jump to the end.
        turn.fold.button.connect_button_press_event(move |_, _| {
            follow.set(false);
            gtk::glib::Propagation::Proceed
        });
        self.turns.add(&turn.view);
        turn.view.show_all();
        *self.now.borrow_mut() = Some(turn);
        let turns = self.turns.children();
        for old in &turns[..turns.len().saturating_sub(TURNS)] {
            self.turns.remove(old);
        }
    }

    pub fn step(&self, text: &str, failed: bool) {
        if let Some(turn) = &*self.now.borrow() {
            turn.fold.add(text, failed);
        }
    }

    /// Shows the steps while they happen.
    pub fn watch(&self, on: bool) {
        self.follow.set(true);
        if let Some(turn) = &*self.now.borrow() {
            turn.fold.steps.set_visible(on);
        }
    }

    pub fn say(&self, text: &str) {
        if let Some(turn) = &mut *self.now.borrow_mut() {
            // The answer often comes twice: once said, once as the summary.
            if text.trim().is_empty() || turn.said.iter().any(|said| said == text) {
                return;
            }
            turn.said.push(text.into());
            let line = paragraph(text, "said");
            line.set_selectable(true);
            turn.view.add(&line);
            line.show();
        }
    }

    /// Something that went wrong, in the running turn or between two.
    pub fn trouble(&self, text: &str) {
        let mut now = self.now.borrow_mut();
        let place = match &mut *now {
            Some(turn) if turn.said.iter().any(|said| said == text) => return,
            Some(turn) => {
                turn.said.push(text.into());
                &turn.view
            }
            None => &self.turns,
        };
        let line = row(8);
        line.style_context().add_class("problem");
        let sign = icon(Icon::Warning, 16);
        sign.set_valign(gtk::Align::Start);
        line.add(&sign);
        let text = paragraph(text, "said");
        text.set_selectable(true);
        text.set_hexpand(true);
        line.add(&text);
        place.add(&line);
        line.show_all();
    }

    pub fn end(&self, how: End, summary: &str) {
        match how {
            End::Failed => self.trouble(summary),
            _ => self.say(summary),
        }
        let Some(turn) = self.now.take() else {
            return;
        };
        let count = turn.fold.count.get();
        if count > 0 {
            turn.fold
                .text
                .set_text(&in_words(count, turn.began.elapsed()));
            turn.fold.button.show();
        }
        turn.fold.open(false);
        let foot = row(4);
        if how == End::Done {
            let copy = icon_button(Icon::Copy, "Copy the answer");
            let answer = turn.said.join("\n\n");
            copy.connect_clicked(move |copy| {
                if let Some(display) = gdk::Display::default() {
                    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&answer);
                    display.flush();
                    copy.set_tooltip_text(Some("Copied"));
                }
            });
            copy.style_context().add_class("copy");
            foot.add(&copy);
        } else {
            let again = gtk::Button::new();
            let face = row(6);
            face.add(&icon(Icon::Retry, 14));
            face.add(&label("Try again", "name"));
            again.add(&face);
            again.style_context().add_class("plain");
            let start = turn.again.clone();
            again.connect_clicked(move |_| start());
            foot.add(&again);
            *self.offer.borrow_mut() = Some(foot.clone().upcast());
        }
        turn.view.add(&foot);
        foot.show_all();
    }

    fn withdraw_offer(&self) {
        if let Some(offer) = self.offer.take() {
            offer.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_much_work_it_was() {
        let after = Duration::from_secs;
        assert_eq!(in_words(1, after(0)), "1 step in 1 s");
        assert_eq!(in_words(12, after(59)), "12 steps in 59 s");
        assert_eq!(in_words(12, after(125)), "12 steps in 2:05 min");
        assert_eq!(clock(after(61)), "1:01");
    }
}
