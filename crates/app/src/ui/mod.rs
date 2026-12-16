//! The window: a panel to ask in, a small bar while the agent works, and the
//! questions it has to ask first.

mod overlay;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use freefall_core::conversation::Conversation;
use freefall_core::protocol::Mode;
use freefall_core::session::Update;
use freefall_core::words;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use gtk_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::ipc::{Answer, Call, Reply};
use crate::linux::desktop::PANEL_NAMESPACE;
use crate::settings::{self, MODELS, MODES, Settings};
use crate::worker::{Event, Handle, OnlyApp, OpenApp, Permission, Request, Task};
use overlay::Overlay;

const WIDTH: i32 = 460;
const LOG_HEIGHT: i32 = 240;
const LOG_LINES: usize = 200;
/// For the panel to leave the screen and the focus to go back to the app.
const HAND_OVER: Duration = Duration::from_millis(160);
const INK_STAYS: Duration = Duration::from_secs(20);

thread_local! {
    static UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
}

/// Runs `f` on the window's thread. Callable from any thread.
pub fn on_ui(f: impl FnOnce(&Rc<Ui>) + Send + 'static) {
    glib::idle_add_once(move || {
        let ui = UI.with(|ui| ui.borrow().clone());
        if let Some(ui) = ui {
            f(&ui);
        }
    });
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Look {
    Ready,
    Working,
    Asking,
    Ok,
    Failed,
}

impl Look {
    const ALL: [(Look, &str); 4] = [
        (Look::Working, "working"),
        (Look::Asking, "asking"),
        (Look::Ok, "ok"),
        (Look::Failed, "failed"),
    ];
}

/// From here on a question gets a scroll bar, so that the buttons stay on the
/// screen.
const LONG_QUESTION: usize = 420;

/// One `freefall ask` or one line typed in the panel.
struct Wanted {
    text: String,
    mode: Mode,
    model: String,
    only_app: Option<OnlyApp>,
    caller: Option<Answer>,
}

type Choice = (&'static str, bool, Box<dyn FnOnce(&Rc<Ui>)>);

pub struct Ui {
    worker: Handle,
    settings: RefCell<Settings>,
    caller: RefCell<Option<Answer>>,
    question: RefCell<Option<String>>,
    /// A task that waits for the user to agree: who asked for it, if it came
    /// from a terminal.
    waiting: Cell<Option<Option<u64>>>,
    /// The apps in the picker, in its order after "Whole screen".
    open_apps: RefCell<Vec<OpenApp>>,
    conversation: RefCell<Conversation>,
    overlay: Overlay,
    window: gtk::Window,
    card: gtk::Box,
    top: gtk::Box,
    dot: gtk::Box,
    brand: gtk::Label,
    status: gtk::Label,
    stop: gtk::Button,
    new_chat: gtk::Button,
    close: gtk::Button,
    notice: gtk::Box,
    scroll: gtk::ScrolledWindow,
    log: gtk::Box,
    ask: gtk::Box,
    entry: gtk::Entry,
    choices: gtk::Box,
    mode: gtk::ComboBoxText,
    model: gtk::ComboBoxText,
    app: gtk::ComboBoxText,
    hint: gtk::Label,
    /// Set while code changes a picker, which is not the user choosing.
    filling: Cell<bool>,
    collapsed: Cell<bool>,
    quitting: Cell<bool>,
    /// The current task said how it ended.
    over: Cell<bool>,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.style_context().add_class(class);
    label
}

fn button(text: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::with_label(text);
    button.style_context().add_class(class);
    button
}

fn is(line: &gtk::Widget, class: &str) -> bool {
    line.style_context().has_class(class)
}

fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

impl Ui {
    pub fn build(worker: Handle, settings: Settings) -> Rc<Ui> {
        let css = gtk::CssProvider::new();
        css.load_from_data(include_bytes!("style.css"))
            .expect("our own style sheet");
        if let Some(screen) = gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_USER,
            );
        }
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Freefall");
        window.style_context().add_class("freefall");
        window.init_layer_shell();
        window.set_namespace(PANEL_NAMESPACE);
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Bottom, true);
        window.set_layer_shell_margin(Edge::Bottom, 28);
        window.set_resizable(false);
        overlay::see_through(&window);

        let dot = row(0);
        dot.style_context().add_class("dot");
        dot.set_valign(gtk::Align::Center);
        let status = label("What should I do?", "quiet");
        status.set_ellipsize(pango::EllipsizeMode::End);
        status.set_hexpand(true);
        let ui = Rc::new(Ui {
            worker,
            settings: RefCell::new(settings),
            caller: RefCell::default(),
            question: RefCell::default(),
            waiting: Cell::default(),
            open_apps: RefCell::default(),
            conversation: RefCell::default(),
            overlay: Overlay::new(),
            window,
            card: gtk::Box::new(gtk::Orientation::Vertical, 10),
            top: row(8),
            dot,
            brand: label("Freefall", "brand"),
            status,
            stop: button("Stop", "stop"),
            new_chat: button("New chat", "flat"),
            close: button("Hide", "flat"),
            notice: gtk::Box::new(gtk::Orientation::Vertical, 8),
            scroll: gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE),
            log: gtk::Box::new(gtk::Orientation::Vertical, 5),
            ask: row(8),
            entry: gtk::Entry::new(),
            choices: row(6),
            mode: gtk::ComboBoxText::new(),
            model: gtk::ComboBoxText::new(),
            app: gtk::ComboBoxText::new(),
            hint: label("", "quiet"),
            filling: Cell::new(false),
            quitting: Cell::default(),
            collapsed: Cell::new(false),
            over: Cell::new(true),
        });
        ui.arrange();
        ui.connect();
        ui.fill_pickers();
        UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));
        ui
    }

    fn arrange(&self) {
        self.card.style_context().add_class("card");
        self.top.add(&self.dot);
        self.top.add(&self.brand);
        self.top.add(&self.status);
        self.top.add(&self.stop);
        self.top.add(&self.new_chat);
        self.top.add(&self.close);
        self.notice.style_context().add_class("notice");
        self.log.style_context().add_class("log");
        self.scroll
            .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        self.scroll.set_propagate_natural_height(true);
        self.scroll.set_max_content_height(LOG_HEIGHT);
        self.scroll.add(&self.log);
        self.entry.set_hexpand(true);
        self.ask.add(&self.entry);
        let go = button("Go", "primary");
        let entry = self.entry.clone();
        go.connect_clicked(move |_| entry.emit_activate());
        self.ask.add(&go);
        for (picker, name) in [
            (&self.mode, "Mode"),
            (&self.app, "What it may see"),
            (&self.model, "Model"),
        ] {
            picker.set_tooltip_text(Some(name));
            self.choices.add(picker);
        }
        self.hint.set_line_wrap(true);
        self.hint.set_max_width_chars(48);
        for part in [&self.top, &self.notice] {
            self.card.add(part);
        }
        self.card.add(&self.scroll);
        for part in [&self.ask, &self.choices] {
            part.style_context().add_class("choosing");
            self.card.add(part);
        }
        self.card.add(&self.hint);
        self.window.add(&self.card);
        self.card.show_all();
        self.notice.hide();
        self.scroll.hide();
        self.stop.hide();
        self.show_where_we_are();
    }

    /// Is this the start of a conversation, or in the middle of one?
    fn show_where_we_are(&self) {
        let fresh = self.conversation.borrow().is_empty();
        self.new_chat.set_visible(!fresh && !self.collapsed.get());
        self.entry.set_placeholder_text(Some(if fresh {
            "What should I do?"
        } else {
            "Reply, or ask for something else"
        }));
    }

    fn start_new_chat(&self) {
        self.conversation.borrow_mut().clear();
        self.log.foreach(|line| self.log.remove(line));
        self.scroll.hide();
        if !self.worker.busy() {
            self.forget_waiting();
            self.overlay.clear();
            self.set_look(Look::Ready);
            self.set_status("What should I do?");
        }
        self.show_where_we_are();
        self.window.resize(1, 1);
    }

    fn connect(self: &Rc<Self>) {
        let on = |f: fn(&Rc<Ui>)| {
            let ui = Rc::downgrade(self);
            move || {
                if let Some(ui) = ui.upgrade() {
                    f(&ui);
                }
            }
        };
        let submit = on(Ui::submit_typed);
        self.entry.connect_activate(move |_| submit());
        let stop = on(|ui| ui.stop());
        self.stop.connect_clicked(move |_| stop());
        let new_chat = on(|ui| {
            ui.start_new_chat();
            ui.entry.grab_focus();
        });
        self.new_chat.connect_clicked(move |_| new_chat());
        let hide = on(Ui::hide);
        self.close.connect_clicked(move |_| hide());
        let escape = on(Ui::hide);
        self.window.connect_key_press_event(move |_, key| {
            if key.keyval() == gdk::keys::constants::Escape {
                escape();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window
            .connect_delete_event(|_, _| glib::Propagation::Stop);
        for picker in [&self.mode, &self.model] {
            let chosen = on(Ui::remember_choices);
            picker.connect_changed(move |_| chosen());
        }
        let resized = self.scroll.clone();
        self.log.connect_size_allocate(move |_, _| {
            let bar = resized.vadjustment();
            bar.set_value(bar.upper() - bar.page_size());
        });
    }

    fn fill_pickers(&self) {
        self.filling.set(true);
        let settings = self.settings.borrow();
        for (mode, name, _) in MODES {
            self.mode.append(Some(&format!("{mode:?}")), name);
        }
        self.mode
            .set_active_id(Some(&format!("{:?}", settings.mode)));
        for (spec, name) in MODELS {
            self.model.append(Some(spec), name);
        }
        if MODELS.iter().all(|(spec, _)| *spec != settings.model) {
            self.model.append(Some(&settings.model), &settings.model);
        }
        self.model.set_active_id(Some(&settings.model));
        self.filling.set(false);
        drop(settings);
        self.fill_apps(Vec::new());
        self.show_hint();
    }

    fn fill_apps(&self, mut open: Vec<OpenApp>) {
        // A pick stays when its app is gone. Falling back to the whole screen
        // would show the agent more than the user chose.
        let picked = self.picked_app();
        let mut place = None;
        if let Some(picked) = picked {
            place = open.iter().position(|app| app.process == picked.process);
            if place.is_none() {
                place = Some(open.len());
                open.push(picked);
            }
        }
        self.app.remove_all();
        self.app.append_text("Whole screen");
        for app in &open {
            self.app.append_text(&format!("Only {}", app.name));
        }
        *self.open_apps.borrow_mut() = open;
        self.app.set_active(Some(place.map_or(0, |i| i as u32 + 1)));
    }

    fn picked_app(&self) -> Option<OpenApp> {
        let place = self.app.active()?.checked_sub(1)?;
        self.open_apps.borrow().get(place as usize).cloned()
    }

    fn chosen_mode(&self) -> Mode {
        let id = self.mode.active_id().unwrap_or_default();
        MODES
            .iter()
            .find(|(mode, _, _)| format!("{mode:?}") == id)
            .map_or(Mode::Background, |(mode, _, _)| *mode)
    }

    fn show_hint(&self) {
        let settings = self.settings.borrow();
        let what = MODES
            .iter()
            .find(|(mode, _, _)| *mode == settings.mode)
            .map_or("", |(_, _, hint)| hint);
        let where_to = match settings::recipient(&settings.model) {
            Some(company) => format!("Shares the screen with {company} while it works."),
            None => "Nothing leaves this computer.".into(),
        };
        self.hint.set_text(&format!("{what}. {where_to}"));
    }

    fn remember_choices(self: &Rc<Self>) {
        if self.filling.get() {
            return;
        }
        {
            let mut settings = self.settings.borrow_mut();
            settings.mode = self.chosen_mode();
            if let Some(model) = self.model.active_id() {
                settings.model = model.into();
            }
        }
        self.save();
        self.show_hint();
        self.warm();
    }

    fn save(&self) {
        if let Err(e) = self.settings.borrow().save() {
            self.add_line(&e, "problem");
        }
    }

    /// Starts the brain early, so the first task need not wait for it.
    pub fn warm(&self) {
        let settings = self.settings.borrow();
        if settings.must_agree(&settings.model).is_none() {
            self.worker.send(Request::Warm {
                model: settings.model.clone(),
            });
        }
    }

    fn set_look(&self, look: Look) {
        let style = self.dot.style_context();
        for (this, class) in Look::ALL {
            if this == look {
                style.add_class(class)
            } else {
                style.remove_class(class)
            }
        }
    }

    fn set_status(&self, text: &str) {
        self.status.set_text(text);
    }

    fn add_line(&self, text: &str, class: &str) {
        // The answer often comes twice: once said, once as the summary.
        let so_far = self.log.children();
        let mut this_time = so_far.iter().rev().take_while(|line| !is(line, "you"));
        let says_it = |line: &gtk::Widget| {
            let line = line.downcast_ref::<gtk::Label>();
            line.is_some_and(|line| line.text() == text)
        };
        if matches!(class, "said" | "problem") && this_time.any(says_it) {
            return;
        }
        let line = label(text, class);
        line.set_line_wrap(true);
        line.set_line_wrap_mode(pango::WrapMode::WordChar);
        line.set_max_width_chars(46);
        line.set_selectable(false);
        self.log.add(&line);
        line.show();
        let lines = self.log.children();
        for old in lines.iter().take(lines.len().saturating_sub(LOG_LINES)) {
            self.log.remove(old);
        }
        if !self.collapsed.get() {
            self.scroll.show();
        }
    }

    pub fn show(self: &Rc<Self>) {
        self.set_collapsed(self.worker.busy());
        self.window.show();
        if !self.worker.busy() {
            self.worker.send(Request::ListApps);
            self.entry.grab_focus();
        }
    }

    pub fn hide(self: &Rc<Self>) {
        // While it works, the bar with Stop stays.
        if !self.worker.busy() {
            self.forget_waiting();
            self.window.hide();
            self.overlay.clear();
        }
    }

    fn toggle(self: &Rc<Self>) {
        if !self.window.is_visible() || self.worker.busy() {
            self.show()
        } else if self.window.is_active() {
            self.hide()
        } else {
            // It gets the keyboard only when it appears.
            self.window.hide();
            self.show()
        }
    }

    /// The small bar never takes the keyboard: that belongs to the apps.
    fn set_collapsed(&self, small: bool) {
        self.collapsed.set(small);
        let style = self.card.style_context();
        if small {
            style.add_class("pill")
        } else {
            style.remove_class("pill")
        }
        self.card
            .set_size_request(if small { -1 } else { WIDTH }, -1);
        self.status.set_max_width_chars(if small { 44 } else { 38 });
        self.window.set_keyboard_mode(if small {
            KeyboardMode::None
        } else {
            KeyboardMode::OnDemand
        });
        for part in [
            self.brand.upcast_ref::<gtk::Widget>(),
            self.close.upcast_ref(),
        ] {
            part.set_visible(!small);
        }
        for part in [&self.ask, &self.choices] {
            part.set_visible(!small);
        }
        self.show_where_we_are();
        self.hint.set_visible(!small);
        self.stop.set_visible(small);
        self.scroll
            .set_visible(!small && !self.log.children().is_empty());
        self.window.resize(1, 1);
    }

    fn stop(&self) {
        self.worker.stop();
        if self.worker.busy() {
            self.set_status("Stopping");
        } else {
            self.forget_waiting();
        }
    }

    /// Drops a task the user has not agreed to yet. Its caller gets to know.
    fn forget_waiting(&self) {
        if self.waiting.take().is_some() {
            self.close_notice();
            self.set_look(Look::Ready);
        }
    }

    /// The terminal that asked is gone, and with it what it asked for.
    pub fn hung_up(&self, caller: u64) {
        let running = self.caller.borrow().as_ref().map(|c| c.caller);
        if self.waiting.get() == Some(Some(caller)) || running == Some(caller) {
            self.stop();
        }
    }

    fn submit_typed(self: &Rc<Self>) {
        let text = self.entry.text().trim().to_string();
        if text.is_empty() || self.worker.busy() {
            return;
        }
        let settings = self.settings.borrow();
        let wanted = Wanted {
            text,
            mode: settings.mode,
            model: settings.model.clone(),
            only_app: self.picked_app().map(OnlyApp::Picked),
            caller: None,
        };
        drop(settings);
        self.submit(wanted);
    }

    /// Asks what must be asked first, then starts.
    fn submit(self: &Rc<Self>, wanted: Wanted) {
        let caller = wanted.caller.as_ref().map(|c| c.caller);
        let company = self.settings.borrow().must_agree(&wanted.model);
        if let Some(company) = company {
            let seen = match &wanted.only_app {
                Some(app) => format!("pictures and text of {}", app.name()),
                None => "pictures of your screen and the text of the app you are using".into(),
            };
            let question = format!(
                "While it works, Freefall sends {seen} to {company}, along with your conversation."
            );
            let agree: Choice = (
                "Agree",
                true,
                Box::new(move |ui: &Rc<Ui>| {
                    ui.settings.borrow_mut().agreed.push(company);
                    ui.save();
                    ui.submit(wanted);
                }),
            );
            return self.ask_first(caller, &question, vec![agree]);
        }
        if wanted.mode == Mode::Drive && !self.settings.borrow().drive_allowed {
            let question = "Drive mode moves your real mouse and types on your keyboard. \
                            Touch either one, or press Esc twice, to take over. \
                            Freefall asks this only once.";
            let allow: Choice = (
                "Allow",
                true,
                Box::new(move |ui: &Rc<Ui>| {
                    ui.settings.borrow_mut().drive_allowed = true;
                    ui.save();
                    ui.submit(wanted);
                }),
            );
            return self.ask_first(caller, question, vec![allow]);
        }
        self.start(wanted);
    }

    fn ask_first(self: &Rc<Self>, caller: Option<u64>, question: &str, mut choices: Vec<Choice>) {
        self.set_collapsed(false);
        self.window.show();
        choices.insert(
            0,
            (
                "Not now",
                false,
                Box::new(|ui: &Rc<Ui>| ui.set_look(Look::Ready)),
            ),
        );
        self.set_look(Look::Asking);
        self.show_notice(question, choices);
        self.waiting.set(Some(caller));
        // The answer is about the request as it was made.
        self.let_choose(false);
    }

    /// A question with buttons. Pressing any of them closes it.
    fn show_notice(self: &Rc<Self>, question: &str, choices: Vec<Choice>) {
        self.close_notice();
        self.notice.style_context().add_class("asking");
        let text = label(question, "said");
        text.set_line_wrap(true);
        text.set_line_wrap_mode(pango::WrapMode::WordChar);
        text.set_max_width_chars(44);
        if question.chars().count() < LONG_QUESTION {
            self.notice.add(&text);
        } else {
            let whole = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
            whole.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            whole.set_size_request(340, 200);
            whole.set_overlay_scrolling(false);
            whole.add(&text);
            self.notice.add(&whole);
        }
        let buttons = row(8);
        buttons.set_halign(gtk::Align::End);
        for (name, primary, act) in choices {
            let choice = button(name, if primary { "primary" } else { "plain" });
            let act = RefCell::new(Some(act));
            let ui = Rc::downgrade(self);
            choice.connect_clicked(move |_| {
                if let (Some(ui), Some(act)) = (ui.upgrade(), act.take()) {
                    ui.close_notice();
                    act(&ui);
                }
            });
            buttons.add(&choice);
        }
        self.notice.add(&buttons);
        self.notice.show_all();
        self.window.resize(1, 1);
    }

    fn let_choose(&self, on: bool) {
        self.ask.set_sensitive(on);
        self.choices.set_sensitive(on);
    }

    fn close_notice(&self) {
        self.let_choose(true);
        self.waiting.set(None);
        for part in self.notice.children() {
            self.notice.remove(&part);
        }
        self.notice.hide();
        self.window.resize(1, 1);
    }

    fn start(self: &Rc<Self>, wanted: Wanted) {
        let task = Task {
            text: wanted.text.clone(),
            conversation: self.conversation.borrow().past().to_vec(),
            model: wanted.model,
            mode: wanted.mode,
            only_app: wanted.only_app,
            confirm_risky: self.settings.borrow().confirm_risky,
            drive_consent: wanted.mode == Mode::Drive && self.settings.borrow().drive_allowed,
        };
        self.close_notice();
        self.overlay.clear();
        if !self.worker.run_after(task, HAND_OVER) {
            if let Some(caller) = wanted.caller {
                caller.send(Reply::Done {
                    ok: false,
                    text: "Freefall is already working on something".into(),
                });
            }
            return;
        }
        *self.caller.borrow_mut() = wanted.caller;
        self.entry.set_text("");
        self.conversation.borrow_mut().begin(&wanted.text);
        for old in self.log.children() {
            if is(&old, "step") {
                self.log.remove(&old);
            }
        }
        self.add_line(&wanted.text, "you");
        self.over.set(false);
        self.set_look(Look::Working);
        self.set_status("Getting ready");
        self.set_collapsed(true);
        self.window.show();
    }

    fn tell_caller(&self, text: String) {
        if let Some(caller) = &*self.caller.borrow() {
            caller.send(Reply::Line { text });
        }
    }

    pub fn call(self: &Rc<Self>, call: Call, answer: Answer) {
        if self.quitting.get() {
            // No answer: the caller may start the app anew.
            return;
        }
        match call {
            Call::Show => self.show(),
            Call::Toggle => self.toggle(),
            Call::Stop => self.stop(),
            Call::New => self.start_new_chat(),
            Call::Quit => {
                self.quitting.set(true);
                self.worker.stop();
                gtk::main_quit();
            }
            Call::Ask {
                text,
                mode,
                app,
                model,
            } => {
                if self.worker.busy() {
                    let text = "Freefall is already working on something".into();
                    answer.send(Reply::Done { ok: false, text });
                    return;
                }
                let settings = self.settings.borrow();
                let wanted = Wanted {
                    text,
                    mode: mode.unwrap_or(settings.mode),
                    model: model.unwrap_or_else(|| settings.model.clone()),
                    only_app: app.map(OnlyApp::Named),
                    caller: Some(answer),
                };
                drop(settings);
                self.submit(wanted);
                return;
            }
        }
        let text = String::new();
        answer.send(Reply::Done { ok: true, text });
    }

    pub fn event(self: &Rc<Self>, event: Event) {
        match event {
            Event::Update(update) => self.update(update),
            Event::Apps(open) => self.fill_apps(open),
            Event::Idle => {
                self.worker.done();
                self.close_notice();
                *self.caller.borrow_mut() = None;
                self.overlay.clear_after(INK_STAYS);
                if self.window.is_visible() {
                    self.set_collapsed(false);
                }
            }
        }
    }

    fn update(self: &Rc<Self>, update: Update) {
        match update {
            // The brain says "Listening" once a task is over.
            Update::Status(_) if !self.worker.busy() || self.over.get() => {}
            Update::Status(text) => {
                if self.question.borrow().is_none() {
                    self.set_status(&text);
                }
                self.tell_caller(text);
            }
            Update::Say(text) => {
                self.conversation.borrow_mut().said(&text);
                self.add_line(&text, "said");
                self.set_status(&text);
                self.tell_caller(text);
            }
            Update::Note(text) => {
                self.add_line(&text, "step");
                self.tell_caller(text);
            }
            Update::Step {
                line,
                target,
                result,
            } => {
                let step = words::describe(&line, target.as_deref());
                let text = match &result {
                    Ok(_) => step,
                    Err(e) => format!("{step}: {}", words::explain(e)),
                };
                self.conversation.borrow_mut().did(&text);
                self.add_line(&text, "step");
                if self.question.borrow().is_none() {
                    self.set_status(&text);
                }
                self.tell_caller(format!(
                    "{line} -> {}",
                    result.unwrap_or_else(|e| format!("failed: {e}"))
                ));
            }
            Update::Ask {
                id,
                question,
                seconds,
                last_step,
            } => self.ask_user(id, &question, seconds, last_step),
            Update::AskOver { id } => {
                if self.question.borrow().as_deref() == Some(&id) {
                    self.question.take();
                    self.close_notice();
                    self.set_look(Look::Working);
                }
            }
            Update::Ink(ink) => {
                self.overlay.ink(ink);
            }
            Update::Agent { x, y } => self.overlay.agent(x, y),
            Update::Error(text) => {
                self.add_line(&text, "problem");
                self.tell_caller(text);
            }
            Update::Finished { ok, summary } => {
                self.over.set(true);
                self.question.take();
                self.close_notice();
                self.conversation.borrow_mut().end(ok, &summary);
                let (look, status) = match ok {
                    true if summary.trim_end().ends_with('?') => (Look::Asking, "Your turn"),
                    true => (Look::Ok, "Done"),
                    false => (Look::Failed, "Not done"),
                };
                self.set_look(look);
                self.set_status(status);
                self.add_line(&summary, if ok { "said" } else { "problem" });
                if let Some(caller) = self.caller.take() {
                    caller.send(Reply::Done { ok, text: summary });
                }
            }
        }
    }

    fn ask_user(self: &Rc<Self>, id: String, question: &str, seconds: f64, last_step: bool) {
        self.tell_caller(format!("Waiting for you to allow: {question}"));
        self.set_look(Look::Asking);
        *self.question.borrow_mut() = Some(id.clone());
        let answer = |reply: Permission| {
            let id = id.clone();
            Box::new(move |ui: &Rc<Ui>| ui.worker.send(Request::Answer { id, reply }))
        };
        let mut choices: Vec<Choice> = vec![
            ("No", false, answer(Permission::No)),
            ("Allow", true, answer(Permission::Once)),
        ];
        if !last_step {
            let rest: Choice = (
                "Ask only at the end",
                false,
                answer(Permission::UntilLastStep),
            );
            choices.insert(1, rest);
        }
        self.show_notice(&format!("Freefall wants to {question}."), choices);
        let end = Instant::now() + Duration::from_secs_f64(seconds.clamp(0.0, 600.0));
        let ui = Rc::downgrade(self);
        let tick = move || {
            let Some(ui) = ui.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if ui.question.borrow().as_deref() != Some(&id) {
                return glib::ControlFlow::Break;
            }
            let left = end
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil();
            ui.set_status(&format!("Your turn: {left:.0} s"));
            glib::ControlFlow::Continue
        };
        tick();
        glib::timeout_add_local(Duration::from_millis(250), tick);
    }
}
