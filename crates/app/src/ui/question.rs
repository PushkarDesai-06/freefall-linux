//! A question the user has to answer before anything goes on.

use std::cell::RefCell;
use std::time::Duration;

use freefall_core::words;
use gtk::prelude::*;
use gtk::{glib, pango};

use super::mark::{Look, Mark};
use super::{button, column, key_cap, label, row};

/// A longer one is no headline.
const HEADLINE: usize = 110;
const WIDTH: i32 = 410;
/// What is taller scrolls, so that the buttons stay on the screen.
const TALLEST: i32 = 260;
/// A press this soon was meant for what was there before, such as "Stop".
const TOO_SOON: Duration = Duration::from_millis(450);

pub struct Choice {
    pub name: &'static str,
    pub act: Box<dyn FnOnce()>,
}

pub struct Question {
    pub title: String,
    pub text: String,
    pub no: Choice,
    pub yes: Choice,
    pub besides: Option<Choice>,
}

pub struct Card {
    pub view: gtk::Box,
    mark: Mark,
    time: gtk::Label,
    yes: RefCell<Option<gtk::Button>>,
    tab: gtk::Label,
}

impl Card {
    pub fn new() -> Card {
        let card = Card {
            view: column(14),
            mark: Mark::new(34),
            time: label("", "quiet"),
            yes: RefCell::default(),
            tab: key_cap("Tab"),
        };
        card.tab.set_no_show_all(true);
        card.view.style_context().add_class("question");
        card.mark.area.set_valign(gtk::Align::Start);
        card.time.style_context().add_class("time");
        card.time.set_valign(gtk::Align::Start);
        card
    }

    /// Pressing any of the buttons runs `close` first.
    pub fn show(
        &self,
        question: Question,
        grip: &gtk::EventBox,
        close: impl Fn() + Clone + 'static,
    ) {
        self.clear();
        self.mark.set(Look::Asking);
        let head = row(12);
        head.add(&self.mark.area);
        let words = column(4);
        words.set_hexpand(true);
        words.set_size_request(WIDTH, -1);
        words.set_valign(gtk::Align::Center);
        words.add(&wrapped(&question.title, "title"));
        words.add(&wrapped(&question.text, "detail"));
        let whole = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        whole.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        whole.set_overlay_scrolling(false);
        whole.add(&words);
        head.add(&whole);
        head.add(&self.time);
        self.view.add(&head);

        let buttons = row(8);
        buttons.add(grip);
        let offer = |choice: Choice, class: &str| {
            let button = button(choice.name, class);
            let (act, close) = (RefCell::new(Some(choice.act)), close.clone());
            button.connect_clicked(move |_| {
                if let Some(act) = act.take() {
                    close();
                    act();
                }
            });
            button
        };
        if let Some(besides) = question.besides {
            let besides = offer(besides, "link");
            not_at_once(&besides);
            buttons.add(&besides);
        }
        let name = question.yes.name;
        let yes = offer(question.yes, "primary");
        not_at_once(&yes);
        self.name_yes(&yes, name);
        let no = offer(question.no, "plain");
        buttons.pack_end(&yes, false, false, 0);
        buttons.pack_end(&no, false, false, 0);
        self.view.add(&buttons);
        self.view.show_all();
        let (_, tall) = words.preferred_height_for_width(WIDTH);
        whole.set_min_content_height(tall.min(TALLEST));
        // The safe one, for whoever presses Enter once too often.
        no.grab_focus();
        *self.yes.borrow_mut() = Some(yes);
        self.offer_tab(true);
    }

    fn name_yes(&self, yes: &gtk::Button, name: &str) {
        if let Some(text) = yes.child() {
            yes.remove(&text);
        }
        let face = row(7);
        face.add(&label(name, "name"));
        face.add(&self.tab);
        yes.add(&face);
        if let Some(accessible) = yes.accessible() {
            accessible.set_name(name);
        }
    }

    /// Whether Tab can be a yes to this question at all.
    pub fn offer_tab(&self, on: bool) {
        self.tab.set_visible(on);
    }

    /// Whether Tab would be a yes right now.
    pub fn set_tab_ready(&self, on: bool) {
        self.tab.set_opacity(if on { 1.0 } else { 0.35 });
    }

    pub fn takes_yes(&self) -> bool {
        let yes = self.yes.borrow();
        yes.as_ref().is_some_and(|yes| yes.is_sensitive())
    }

    /// As if the user had clicked it.
    pub fn say_yes(&self) {
        let yes = self.yes.borrow().clone();
        if let Some(yes) = yes.filter(|yes| yes.is_sensitive()) {
            yes.clicked();
        }
    }

    pub fn set_left(&self, seconds: f64, of: f64) {
        self.time.set_text(&format!("{:.0} s", seconds.ceil()));
        self.mark
            .set_left(if of > 0.0 { seconds / of } else { 0.0 });
    }

    pub fn clear(&self) {
        self.time.set_text("");
        self.mark.set(Look::Ready);
        self.set_tab_ready(true);
        if let Some(face) = self.tab.parent().and_downcast::<gtk::Box>() {
            face.remove(&self.tab);
        }
        self.yes.take();
        for part in self.view.children() {
            if let Some(part) = part.downcast_ref::<gtk::Box>() {
                part.foreach(|inner| part.remove(inner));
            }
            self.view.remove(&part);
        }
    }
}

/// A yes counts only when the whole press came after the question could be
/// seen. A no always counts.
fn not_at_once(yes: &gtk::Button) {
    yes.set_sensitive(false);
    yes.connect_map(|yes| {
        let yes = yes.downgrade();
        glib::timeout_add_local_once(TOO_SOON, move || {
            if let Some(yes) = yes.upgrade() {
                yes.set_sensitive(true);
            }
        });
    });
}

fn wrapped(text: &str, class: &str) -> gtk::Label {
    let label = label(text, class);
    label.set_line_wrap(true);
    label.set_line_wrap_mode(pango::WrapMode::WordChar);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label
}

/// The headline and the text under it. What the step really does is always
/// there in full: the purpose is only what the model says it is.
pub fn wording(purpose: Option<&str>, step: &str, last_step: bool) -> (String, String) {
    let fits = |text: &str| text.chars().count() <= HEADLINE;
    let whole = format!("{}.", words::capitalized(step));
    match purpose.map(str::trim).filter(|p| !p.is_empty()) {
        Some(purpose) if fits(purpose) => {
            (words::as_question(purpose), format!("Next step: {step}"))
        }
        Some(purpose) => (
            "Allow the last step?".into(),
            format!("{purpose}\n\nNext step: {step}"),
        ),
        None if !fits(step) => ("Allow this step?".into(), whole),
        None if last_step => (
            words::as_question(step),
            "This may send, submit or delete something.".into(),
        ),
        None => (
            words::as_question(step),
            "Freefall asks before a step like this.".into(),
        ),
    }
}

/// The same in one line, for the terminal.
pub fn in_a_line(purpose: Option<&str>, step: &str) -> String {
    match purpose {
        Some(purpose) => format!("{}: {step}", words::inside_a_sentence(purpose)),
        None => step.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_shows_the_purpose_and_the_step() {
        let (title, text) = wording(Some("send “Hi” to Bob."), "press “Send”", true);
        assert_eq!(title, "Send “Hi” to Bob?");
        assert_eq!(text, "Next step: press “Send”");
        let (title, _) = wording(None, "press “Delete”", true);
        assert_eq!(title, "Press “Delete”?");
        assert_eq!(
            in_a_line(Some("Send it to Bob."), "press “Send”"),
            "send it to Bob: press “Send”"
        );
        assert_eq!(in_a_line(None, "press “Send”"), "press “Send”");
    }

    #[test]
    fn nothing_the_user_agrees_to_is_cut_off() {
        let long = format!("type “{}”", "x".repeat(900));
        let (_, text) = wording(None, &long, true);
        assert!(text.contains(&"x".repeat(900)));
        let (_, text) = wording(Some(&long), &long, true);
        assert_eq!(text.matches(&"x".repeat(900)).count(), 2);
        let (_, text) = wording(Some("send it"), &long, true);
        assert!(text.contains(&"x".repeat(900)));
    }
}
