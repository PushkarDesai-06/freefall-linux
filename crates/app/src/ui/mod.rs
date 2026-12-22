//! The window: a panel to ask in, a small bar while the agent works, and the
//! questions it has to ask first.

mod composer;
mod icons;
mod mark;
mod menu;
mod overlay;
mod place;
mod question;
mod thread;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use freefall_core::conversation::Conversation;
use freefall_core::desktop::Window;
use freefall_core::protocol::Mode;
use freefall_core::session::Update;
use freefall_core::words;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use gtk_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::brain;
use crate::ipc::{Answer, Call, Reply};
use crate::linux::desktop::PANEL_NAMESPACE;
use crate::linux::tab::TabKey;
use crate::settings::{self, CODEX, CodexList, MODES, Settings};
use crate::worker::{Event, Handle, OnlyApp, OpenApp, Permission, Request, Task};
use composer::Composer;
use icons::{Icon, icon};
use mark::{Look, Mark};
use menu::{Chip, Fast, Item, Menu, Picture, Section, Which};
use overlay::Overlay;
use question::{Card, Choice, Question};
use thread::{End, Thread, clock};

const WIDTH: i32 = 560;
const BAR_WIDTH: i32 = 220;
/// For the panel to leave the screen and the focus to go back to the app.
const HAND_OVER: Duration = Duration::from_millis(160);
/// Whoever pressed a key this recently is typing, and the next Tab belongs to
/// what they type.
const TYPING: Duration = Duration::from_millis(1500);
/// For the keyboard to report a press that Hyprland reported already.
const CATCH_UP: Duration = Duration::from_millis(50);
/// How old a press on the keyboard may be to be the one Hyprland reported.
const SAME_PRESS: Duration = Duration::from_millis(500);
const INK_STAYS: Duration = Duration::from_secs(20);
const ROWS: usize = 3;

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

pub(crate) fn no_target() {
    on_ui(|ui| ui.overlay.hide_agent());
}

/// Wait for a frame with the tip on the destination. A busy or closed UI
/// must never allow a delayed click without a marker.
pub(crate) fn indicate(x: f64, y: f64, abort: &freefall_core::abort::Abort) -> Result<(), String> {
    let (ready, drawn) = std::sync::mpsc::channel();
    on_ui(move |ui| {
        if ui.worker.busy() && !ui.over.get() {
            ui.overlay.indicate(x, y, ready);
        }
    });
    let start = Instant::now();
    loop {
        abort.check()?;
        match drawn.recv_timeout(Duration::from_millis(16)) {
            Ok(()) => return abort.sleep(Duration::from_millis(220)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                if start.elapsed() < Duration::from_millis(1500) => {}
            _ => return Err("input_failed: Freefall could not show the target".into()),
        }
    }
}

/// One `freefall ask` or one request typed in the panel.
#[derive(Clone)]
struct Wanted {
    text: String,
    mode: Mode,
    model: String,
    only_app: Option<OnlyApp>,
}

pub struct Ui {
    worker: Handle,
    settings: RefCell<Settings>,
    caller: RefCell<Option<Answer>>,
    question: RefCell<Option<String>>,
    /// While a question is open and the keyboard belongs to the apps.
    tab: RefCell<Option<TabKey>>,
    /// Tab has not been let go of since it was pressed in the panel.
    tab_is_down: Cell<bool>,
    /// A task that waits for the user to agree: who asked for it, if it came
    /// from a terminal.
    waiting: Cell<Option<Option<u64>>>,
    open_apps: RefCell<Vec<OpenApp>>,
    /// The only app the agent may see. It stays when that app is gone: falling
    /// back to the whole screen would show more than the user chose.
    only_app: RefCell<Option<OpenApp>>,
    current_window: Cell<bool>,
    preview: RefCell<Option<Window>>,
    conversation: RefCell<Conversation>,
    codex: RefCell<CodexList>,
    overlay: Overlay,
    pointing: Cell<bool>,
    window: gtk::Window,
    position: place::Position,
    card: gtk::Box,
    bar: Bar,
    header: Header,
    welcome: gtk::Box,
    thread: Thread,
    menu: Menu,
    asks: Card,
    composer: Rc<Composer>,
    mode: Chip,
    sight: Chip,
    model: Chip,
    footer: Footer,
    collapsed: Cell<bool>,
    /// The user wants to see the steps while it works.
    watching: Cell<bool>,
    began: Cell<Option<Instant>>,
    quitting: Cell<bool>,
    /// The current task said how it ended.
    over: Cell<bool>,
}

/// What is left of the panel while the agent works.
struct Bar {
    view: gtk::Box,
    mark: Mark,
    step: gtk::Label,
    time: gtk::Label,
    watch: gtk::Button,
    arrows: [gtk::DrawingArea; 2],
    stop: gtk::Button,
    stop_words: gtk::Box,
}

struct Header {
    view: gtk::Box,
    mark: Mark,
    status: gtk::Label,
    new_chat: gtk::Button,
}

struct Footer {
    view: gtk::Box,
    who_sees: gtk::Label,
    back: gtk::Button,
    back_text: gtk::Label,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.style_context().add_class(class);
    label
}

/// Takes the room there is, and is cut off at the end of it.
fn cut_to_fit(label: &gtk::Label) {
    label.set_ellipsize(pango::EllipsizeMode::End);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
}

fn button(text: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::with_label(text);
    button.style_context().add_class(class);
    button
}

/// For a button without words on it, or with too few.
fn name_it(button: &gtk::Button, what: &str) {
    button.set_tooltip_text(Some(what));
    if let Some(accessible) = button.accessible() {
        accessible.set_name(what);
    }
}

fn icon_button(which: Icon, what: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.add(&icon(which, 15));
    button.style_context().add_class("flat");
    name_it(&button, what);
    button
}

fn key_cap(key: &str) -> gtk::Label {
    let cap = label(key, "key");
    cap.set_valign(gtk::Align::Center);
    cap
}

fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

fn mode_icon(mode: Mode) -> Icon {
    match mode {
        Mode::Background => Icon::Background,
        Mode::Drive => Icon::Drive,
        Mode::Guide => Icon::Guide,
        Mode::DryRun => Icon::DryRun,
    }
}

/// The app's own icon, going by the name its launcher shows.
fn app_picture(name: &str) -> Picture {
    let apps = gio::AppInfo::all();
    let shown = |app: &&gio::AppInfo| name == app.display_name() || name == app.name();
    // A second window of the same app has more behind its name.
    let begins = |app: &&gio::AppInfo| name.starts_with(app.display_name().as_str());
    let longest = |app: &&gio::AppInfo| app.display_name().len();
    let app = apps
        .iter()
        .find(shown)
        .or_else(|| apps.iter().filter(begins).max_by_key(longest));
    app.and_then(|app| app.icon())
        .map_or(Picture::Own(Icon::Window), Picture::App)
}

fn suggestions(mode: Mode, active: Option<&str>) -> [(Icon, &'static str); ROWS] {
    match mode {
        Mode::Guide => [
            (Icon::Screen, "Explain what I am looking at"),
            (Icon::Guide, "Show me where the settings of this app are"),
            (Icon::Pencil, "Walk me through this form"),
        ],
        _ => [
            (Icon::Screen, "Explain what I am looking at"),
            match active {
                Some("Brave Origin" | "Brave" | "brave-origin" | "brave-browser") => {
                    (Icon::Window, "Open YouTube in the current Brave browser")
                }
                Some(_) => (Icon::Window, "Open Blender"),
                None => (Icon::Folder, "Open my Downloads folder"),
            },
            (
                Icon::Pencil,
                "Write a reply to this message, but do not send it",
            ),
        ],
    }
}

impl Bar {
    fn new() -> Bar {
        let bar = Bar {
            view: row(6),
            mark: Mark::new(24),
            step: label("", "doing"),
            time: label("", "quiet"),
            watch: gtk::Button::new(),
            arrows: [icon(Icon::Up, 14), icon(Icon::Down, 14)],
            stop: gtk::Button::new(),
            stop_words: row(6),
        };
        bar.view.style_context().add_class("bar");
        cut_to_fit(&bar.step);
        bar.time.style_context().add_class("time");
        let arrows = row(0);
        for arrow in &bar.arrows {
            arrow.set_no_show_all(true);
            arrows.add(arrow);
        }
        bar.watch.add(&arrows);
        bar.watch.style_context().add_class("flat");
        bar.show_watching(false);
        let face = row(6);
        face.add(&icon(Icon::Stop, 14));
        bar.stop_words.add(&label("Stop", "name"));
        for _ in 0..2 {
            bar.stop_words.add(&key_cap("Esc"));
        }
        face.add(&bar.stop_words);
        bar.stop.add(&face);
        bar.stop.style_context().add_class("stop");
        name_it(&bar.stop, "Stop, or press Esc twice");
        bar.view.add(&bar.mark.area);
        bar.view.add(&bar.step);
        bar.view.add(&bar.time);
        bar.view.add(&bar.watch);
        bar.view.add(&bar.stop);
        bar
    }

    /// Alone it is small: what can be done without is left out.
    fn set_alone(&self, alone: bool) {
        self.time.set_visible(!alone);
        self.stop_words.set_visible(!alone);
    }

    fn show_watching(&self, on: bool) {
        self.arrows[0].set_visible(!on);
        self.arrows[1].set_visible(on);
        name_it(
            &self.watch,
            if on {
                "Hide the steps"
            } else {
                "Show the steps"
            },
        );
    }
}

impl Header {
    fn new() -> Header {
        let header = Header {
            view: row(8),
            mark: Mark::new(22),
            status: label("", "status"),
            new_chat: gtk::Button::new(),
        };
        header.view.style_context().add_class("header");
        header.status.set_hexpand(true);
        let face = row(6);
        face.add(&icon(Icon::Pencil, 14));
        face.add(&label("New chat", "name"));
        header.new_chat.add(&face);
        header.new_chat.style_context().add_class("flat");
        name_it(&header.new_chat, "New chat (Ctrl+N)");
        header.view.add(&header.mark.area);
        header.view.add(&header.status);
        header.view.add(&header.new_chat);
        header
    }
}

impl Footer {
    fn new() -> Footer {
        let footer = Footer {
            view: row(6),
            who_sees: label("", "quiet"),
            back: gtk::Button::new(),
            back_text: label("Hide", "quiet"),
        };
        footer.view.style_context().add_class("footer");
        cut_to_fit(&footer.who_sees);
        let face = row(6);
        face.add(&key_cap("Esc"));
        face.add(&footer.back_text);
        footer.back.add(&face);
        footer.back.style_context().add_class("flat");
        footer.view.add(&icon(Icon::Shield, 13));
        footer.view.add(&footer.who_sees);
        footer.view.add(&footer.back);
        footer
    }
}

// Accept only the six-digit palette values, never arbitrary CSS from a theme.
fn omarchy_style() -> String {
    let mut style = include_str!("style.css").to_owned();
    let path = glib::home_dir().join(".local/state/omarchy/current/theme/colors.toml");
    let Ok(colors) = std::fs::read_to_string(path) else {
        return style;
    };
    let palette = |name: &str| {
        colors.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            let value = value.trim().trim_matches('"');
            (key.trim() == name
                && value.len() == 7
                && value.starts_with('#')
                && value[1..].bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(value)
        })
    };
    for (old, key) in [
        ("#14161B", "background"),
        ("#1E2128", "lighter_background"),
        ("#2A2E37", "selection"),
        ("#F2F3F5", "foreground"),
        ("#A3A9B5", "dark_foreground"),
        ("#FF7246", "accent"),
        ("#5E9BFF", "accent"),
        ("#383D49", "selection"),
        ("#FF8A63", "blue"),
        ("#8A909D", "dark_foreground"),
        ("#C9CDD6", "foreground"),
    ] {
        if let Some(color) = palette(key) {
            style = style.replace(old, color);
        }
    }
    style
}

impl Ui {
    pub fn build(worker: Handle, settings: Settings) -> Rc<Ui> {
        let css = gtk::CssProvider::new();
        css.load_from_data(omarchy_style().as_bytes())
            .expect("our own style sheet");
        if let Some(screen) = gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_USER,
            );
        }
        if let Some(gtk) = gtk::Settings::default() {
            gtk.set_gtk_label_select_on_focus(false);
        }
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Freefall");
        window.style_context().add_class("freefall");
        window.init_layer_shell();
        window.set_namespace(PANEL_NAMESPACE);
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Bottom, true);
        window.set_layer_shell_margin(Edge::Bottom, place::FROM_BOTTOM);
        window.set_resizable(false);
        overlay::see_through(&window);

        let ui = Rc::new(Ui {
            worker,
            position: place::Position::new(settings.place),
            settings: RefCell::new(settings),
            caller: RefCell::default(),
            question: RefCell::default(),
            tab: RefCell::default(),
            tab_is_down: Cell::default(),
            waiting: Cell::default(),
            open_apps: RefCell::default(),
            only_app: RefCell::default(),
            current_window: Cell::new(true),
            preview: RefCell::default(),
            conversation: RefCell::default(),
            codex: RefCell::default(),
            overlay: Overlay::new(),
            pointing: Cell::default(),
            window,
            card: column(0),
            bar: Bar::new(),
            header: Header::new(),
            welcome: column(2),
            thread: Thread::new(),
            menu: Menu::new(),
            asks: Card::new(),
            composer: Composer::new(),
            mode: Chip::new("How it works"),
            sight: Chip::new("What it may see"),
            model: Chip::new("Model"),
            footer: Footer::new(),
            collapsed: Cell::new(false),
            watching: Cell::default(),
            began: Cell::default(),
            quitting: Cell::default(),
            over: Cell::new(true),
        });
        ui.arrange();
        ui.connect();
        ui.name_chips();
        ui.greet();
        ui.lay_out();
        UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));
        ui
    }

    fn arrange(self: &Rc<Self>) {
        for row in [&self.footer.view, &self.bar.view] {
            let grip = self.grip();
            row.add(&grip);
            row.reorder_child(&grip, 0);
        }
        let weak = Rc::downgrade(self);
        self.window.connect_size_allocate(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                ui.position.apply(&ui.window);
            }
        });
        self.card.style_context().add_class("card");
        self.welcome.style_context().add_class("welcome");
        for chip in [&self.mode, &self.sight, &self.model] {
            self.composer.chips.add(&chip.button);
        }
        // Everything that comes and goes is above the box to write in, which
        // therefore stays where it is.
        for part in self.parts() {
            self.card.add(&part);
        }
        self.window.add(&self.card);
        self.card.show_all();
    }

    fn parts(&self) -> [gtk::Widget; 8] {
        [
            self.header.view.clone().upcast(),
            self.welcome.clone().upcast(),
            self.thread.view.clone().upcast(),
            self.menu.view.clone().upcast(),
            self.asks.view.clone().upcast(),
            self.bar.view.clone().upcast(),
            self.composer.view.clone().upcast(),
            self.footer.view.clone().upcast(),
        ]
    }

    /// Shows the parts that belong to what is going on.
    fn lay_out(&self) {
        let small = self.collapsed.get();
        let asking = self.is_asking();
        let list = self.menu.open().is_some();
        let talked = !self.thread.is_empty();
        let writing = !small && !asking;
        let shown = [
            writing && talked,
            writing && !list && !talked,
            !asking && !list && talked && (!small || self.watching.get()),
            writing && list,
            asking,
            small && !asking,
            writing,
            writing,
        ];
        for (part, show) in self.parts().iter().zip(shown) {
            part.set_visible(show);
        }
        let only_bar = small && !asking && !self.watching.get();
        let style = self.card.style_context();
        if only_bar {
            style.add_class("pill");
        } else {
            style.remove_class("pill");
        }
        self.bar.set_alone(only_bar);
        self.card
            .set_size_request(if only_bar { BAR_WIDTH } else { WIDTH }, -1);
        self.composer.set_placeholder(if talked {
            "Reply, or ask for something else"
        } else if std::path::Path::new("/usr/share/omarchy").is_dir() {
            "Type a task or hold F9 to dictate"
        } else {
            "Ask for anything on this computer"
        });
        self.footer
            .back_text
            .set_text(if list { "Back" } else { "Hide" });
        self.window.resize(1, 1);
    }

    fn is_asking(&self) -> bool {
        self.waiting.get().is_some() || self.question.borrow().is_some()
    }

    /// The first thing to see: ideas, or what was asked before.
    fn greet(self: &Rc<Self>) {
        self.welcome.foreach(|old| self.welcome.remove(old));
        let hello = row(10);
        hello.style_context().add_class("hello");
        hello.add(&Mark::new(26).area);
        hello.add(&label("What should I do?", "title"));
        self.welcome.add(&hello);
        let recent = self.composer.recent(ROWS).into_iter();
        let recent = recent.map(|text| (Icon::Clock, text));
        let preview = self.preview.borrow();
        let active = self
            .current_window
            .get()
            .then(|| preview.as_ref().map_or("", |w| w.app.as_str()));
        let ideas = suggestions(self.settings.borrow().mode, active).into_iter();
        let ideas = ideas.map(|(icon, text)| (icon, text.to_string()));
        for (which, text) in recent.chain(ideas).take(ROWS) {
            let line = row(10);
            line.add(&icon(which, 15));
            let words = label(&text.replace('\n', " "), "name");
            cut_to_fit(&words);
            line.add(&words);
            let idea = gtk::Button::new();
            idea.add(&line);
            idea.style_context().add_class("item");
            let composer = self.composer.clone();
            idea.connect_clicked(move |_| {
                composer.set_text(&text);
                composer.focus();
            });
            self.welcome.add(&idea);
        }
        let seen = self.welcome.is_visible();
        self.welcome.show_all();
        self.welcome.set_visible(seen);
    }

    fn start_new_chat(self: &Rc<Self>) {
        self.pointing.set(false);
        self.conversation.borrow_mut().clear();
        self.thread.clear();
        if !self.worker.busy() {
            self.forget_waiting();
            self.close_menu();
            self.overlay.clear();
        }
        self.greet();
        self.lay_out();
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
        let press = |button: &gtk::Button, f: fn(&Rc<Ui>)| {
            let f = on(f);
            button.connect_clicked(move |_| f());
        };
        press(&self.composer.send, |ui| ui.ask_for(ui.composer.text()));
        press(&self.bar.stop, |ui| ui.stop());
        press(&self.bar.watch, |ui| ui.watch(!ui.watching.get()));
        press(&self.header.new_chat, |ui| {
            ui.start_new_chat();
            ui.composer.focus();
        });
        press(&self.footer.back, Ui::back);
        press(&self.mode.button, |ui| ui.pick(Which::Mode));
        press(&self.sight.button, |ui| ui.pick(Which::Sight));
        press(&self.model.button, |ui| ui.pick(Which::Model));
        let ui = Rc::downgrade(self);
        self.window.connect_key_press_event(move |_, event| {
            let Some(ui) = ui.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let held = event.state() & gtk::accelerator_get_default_mod_mask();
            match event.keyval() {
                gdk::keys::constants::Escape => ui.back(),
                gdk::keys::constants::Tab if held.is_empty() && ui.is_asking() => {
                    // A key held down repeats. One press answers one question.
                    if !ui.tab_is_down.replace(true) {
                        ui.asks.say_yes();
                    }
                }
                gdk::keys::constants::n
                    if held == gdk::ModifierType::CONTROL_MASK && !ui.worker.busy() =>
                {
                    ui.start_new_chat();
                    ui.composer.focus();
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        let ui = Rc::downgrade(self);
        self.window.connect_key_release_event(move |_, event| {
            if let Some(ui) = ui.upgrade()
                && event.keyval() == gdk::keys::constants::Tab
            {
                ui.tab_is_down.set(false);
            }
            glib::Propagation::Proceed
        });
        let ui = Rc::downgrade(self);
        self.window.connect_focus_out_event(move |_, _| {
            if let Some(ui) = ui.upgrade() {
                ui.tab_is_down.set(false);
            }
            glib::Propagation::Proceed
        });
        self.worker.presses().listen(|| on_ui(|ui| ui.hold_tab()));
        self.window
            .connect_delete_event(|_, _| glib::Propagation::Stop);
    }

    /// One step back: out of a list, out of a question, or away.
    fn back(self: &Rc<Self>) {
        if self.menu.open().is_some() {
            self.close_menu();
        } else if self.waiting.get().is_some() {
            self.forget_waiting();
            self.composer.focus();
        } else {
            self.hide();
        }
    }

    fn pick(self: &Rc<Self>, which: Which) {
        if self.menu.open() == Some(which) {
            return self.close_menu();
        }
        match which {
            Which::Mode => {}
            Which::Sight => self.worker.send(Request::ListApps),
            Which::Model => self.find_codex_models(),
        }
        self.menu.set_open(Some(which));
        self.mark_chips();
        self.fill_menu();
        self.lay_out();
    }

    fn close_menu(&self) {
        if self.menu.open().is_some() {
            self.menu.set_open(None);
            self.mark_chips();
            self.lay_out();
            self.composer.focus();
        }
    }

    fn mark_chips(&self) {
        let open = self.menu.open();
        self.mode.set_open(open == Some(Which::Mode));
        self.sight.set_open(open == Some(Which::Sight));
        self.model.set_open(open == Some(Which::Model));
    }

    fn fill_menu(self: &Rc<Self>) {
        let sections = match self.menu.open() {
            Some(Which::Mode) => self.modes(),
            Some(Which::Sight) => self.sights(),
            Some(Which::Model) => self.models(),
            None => return,
        };
        self.menu.fill(sections);
    }

    /// What a press on an entry does: `f`, and the list closes.
    fn choice(self: &Rc<Self>, f: impl Fn(&Rc<Ui>) + 'static) -> Box<dyn Fn()> {
        let ui = Rc::downgrade(self);
        Box::new(move || {
            if let Some(ui) = ui.upgrade() {
                f(&ui);
                ui.name_chips();
                ui.close_menu();
            }
        })
    }

    fn modes(self: &Rc<Self>) -> Vec<Section> {
        let now = self.settings.borrow().mode;
        let item = |(mode, name, about): (Mode, &str, &str)| Item {
            picture: Some(Picture::Own(mode_icon(mode))),
            name: name.into(),
            about: about.into(),
            chosen: mode == now,
            choose: self.choice(move |ui| {
                ui.settings.borrow_mut().mode = mode;
                ui.choices_changed();
                ui.greet();
            }),
        };
        vec![Section {
            heading: "How it works",
            items: MODES.map(item).into(),
            ..Default::default()
        }]
    }

    fn sights(self: &Rc<Self>) -> Vec<Section> {
        let only = self.only_app.borrow().clone();
        let open = self.open_apps.borrow();
        let item = |app: Option<&OpenApp>, about: &str| {
            let chosen = !self.current_window.get()
                && app.map(|a| a.process) == only.as_ref().map(|a| a.process);
            let app = app.cloned();
            Item {
                picture: Some(match &app {
                    Some(app) => app_picture(&app.name),
                    None => Picture::Own(Icon::Screen),
                }),
                name: app
                    .as_ref()
                    .map_or("Whole screen".into(), |a| a.name.clone()),
                about: about.into(),
                chosen,
                choose: self.choice(move |ui| {
                    ui.current_window.set(false);
                    *ui.only_app.borrow_mut() = app.clone();
                }),
            }
        };
        let mut apps: Vec<Item> = open.iter().map(|app| item(Some(app), "")).collect();
        let gone = only
            .as_ref()
            .filter(|only| !open.iter().any(|app| app.process == only.process));
        apps.extend(gone.map(|app| item(Some(app), "Not open any more")));
        let note = apps.is_empty().then(|| "No app is open".into());
        vec![
            Section {
                heading: "What it may see and use",
                items: vec![
                    Item {
                        picture: Some(Picture::Own(Icon::Screen)),
                        name: "Active window".into(),
                        about: "Use the focused window or open a named app".into(),
                        chosen: self.current_window.get(),
                        choose: self.choice(|ui| {
                            ui.current_window.set(true);
                            ui.only_app.borrow_mut().take();
                        }),
                    },
                    item(None, "Every app on it"),
                ],
                ..Default::default()
            },
            Section {
                heading: "Only one app",
                items: apps,
                note,
                ..Default::default()
            },
        ]
    }

    fn models(self: &Rc<Self>) -> Vec<Section> {
        let (settings, codex) = (self.settings.borrow(), self.codex.borrow());
        let providers = settings::providers(&codex, &settings.model);
        let section = |provider: settings::Provider| {
            let ui = Rc::downgrade(self);
            let set_fast = move |on| {
                if let Some(ui) = ui.upgrade() {
                    ui.settings.borrow_mut().codex_fast = Some(on);
                    ui.choices_changed();
                    ui.name_chips();
                }
            };
            let fast = settings.fast(&codex).filter(|_| provider.has_fast);
            let item = |choice: settings::Choice| Item {
                picture: None,
                chosen: choice.spec == settings.model,
                name: choice.name,
                about: choice.about,
                choose: self.choice(move |ui| {
                    ui.settings.borrow_mut().model = choice.spec.clone();
                    ui.choices_changed();
                }),
            };
            Section {
                heading: provider.name,
                fast: fast.map(|on| Fast {
                    on,
                    changed: Box::new(set_fast),
                }),
                items: provider.choices.into_iter().map(item).collect(),
                note: provider.note,
            }
        };
        providers.into_iter().map(section).collect()
    }

    /// Asks Codex once which models there are, and again when that failed.
    fn find_codex_models(self: &Rc<Self>) {
        if matches!(*self.codex.borrow(), CodexList::Asked | CodexList::Found(_)) {
            return;
        }
        *self.codex.borrow_mut() = CodexList::Asked;
        std::thread::spawn(|| {
            let found = brain::codex_models();
            on_ui(move |ui| {
                *ui.codex.borrow_mut() = match found {
                    Ok(found) => CodexList::Found(found),
                    Err(why) => CodexList::Failed(why),
                };
                ui.name_chips();
                // Only now is it known whether the model has a fast mode.
                if !ui.worker.busy() {
                    ui.warm_brain();
                }
                if ui.menu.open() == Some(Which::Model) {
                    ui.fill_menu();
                }
            });
        });
    }

    fn apps_found(self: &Rc<Self>, open: Vec<OpenApp>, current: Option<Window>) {
        *self.preview.borrow_mut() = current;
        self.name_chips();
        if self.thread.is_empty() {
            self.greet();
        }
        *self.open_apps.borrow_mut() = open;
        if self.menu.open() == Some(Which::Sight) {
            self.fill_menu();
        }
    }

    /// Writes on the chips what is chosen, and under them who gets to see it.
    fn name_chips(&self) {
        let settings = self.settings.borrow();
        let mode = MODES.iter().find(|(mode, _, _)| *mode == settings.mode);
        let (_, name, about) = mode.unwrap_or(&MODES[0]);
        self.mode.set(&Picture::Own(mode_icon(settings.mode)), name);
        self.mode.button.set_tooltip_text(Some(about));
        let only = self.only_app.borrow();
        match &*only {
            Some(app) => self.sight.set(&app_picture(&app.name), &app.name),
            None if self.current_window.get() => {
                let preview = self.preview.borrow();
                let name = preview
                    .as_ref()
                    .map_or_else(|| "Active window".into(), |w| format!("Active · {}", w.app));
                self.sight.set(&Picture::Own(Icon::Window), &name)
            }
            None => self.sight.set(&Picture::Own(Icon::Screen), "Whole screen"),
        }
        let model = settings.model_label(&self.codex.borrow());
        self.model.set(&Picture::Own(Icon::Model), &model);
        let sees = match (settings::recipient(&settings.model), &*only) {
            (None, _) => "Nothing leaves this computer".into(),
            (Some(who), Some(app)) => {
                let who = words::capitalized(&who);
                format!("{who} sees {} while Freefall works", app.name)
            }
            (Some(who), None) if self.current_window.get() => {
                format!(
                    "{} sees the active window while Freefall works",
                    words::capitalized(&who)
                )
            }
            (Some(who), None) => {
                let who = words::capitalized(&who);
                format!("{who} sees your screen while Freefall works")
            }
        };
        self.footer.who_sees.set_text(&sees);
        self.footer.who_sees.set_tooltip_text(Some(&sees));
    }

    fn choices_changed(self: &Rc<Self>) {
        self.save();
        self.warm();
    }

    fn save(&self) {
        if let Err(e) = self.settings.borrow().save() {
            self.thread.trouble(&e);
        }
    }

    /// Starts the brain early, so the first task need not wait for it.
    pub fn warm(self: &Rc<Self>) {
        self.warm_brain();
        if self.settings.borrow().must_agree(CODEX).is_none() {
            self.find_codex_models();
        }
    }

    fn warm_brain(&self) {
        let settings = self.settings.borrow();
        if settings.must_agree(&settings.model).is_none() {
            self.worker.send(Request::Warm {
                model: settings.model.clone(),
                fast: settings.fast_for(&settings.model, &self.codex.borrow()),
            });
        }
    }

    fn set_status(&self, text: &str) {
        let text = words::capitalized(text);
        self.bar.step.set_text(&text);
        self.bar.step.set_tooltip_text(Some(&text));
    }

    /// Shows or hides the steps above the bar while it works.
    fn watch(&self, on: bool) {
        self.watching.set(on);
        self.bar.show_watching(on);
        self.thread.watch(on);
        self.lay_out();
    }

    pub fn show(self: &Rc<Self>) {
        if !self.worker.busy() {
            self.preview.borrow_mut().take();
            self.name_chips();
            if self.thread.is_empty() {
                self.greet();
            }
        }
        self.set_collapsed(self.worker.busy());
        self.appear();
        if !self.worker.busy() {
            self.worker.send(Request::ListApps);
            self.composer.focus();
        }
        self.find_codex_models();
    }

    fn appear(&self) {
        if !self.window.is_visible() {
            let style = self.card.style_context();
            style.remove_class("appear");
            self.position.prepare(&self.window);
            self.window.show();
            style.add_class("appear");
        }
    }

    pub fn hide(self: &Rc<Self>) {
        // While it works, the bar with Stop stays.
        if !self.worker.busy() {
            self.forget_waiting();
            self.close_menu();
            self.window.hide();
            self.pointing.set(false);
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
        self.close_menu();
        self.collapsed.set(small);
        self.window.set_keyboard_mode(if small {
            KeyboardMode::None
        } else {
            KeyboardMode::OnDemand
        });
        self.lay_out();
    }

    fn stop(&self) {
        self.worker.stop();
        self.overlay.end_task();
        if self.worker.busy() {
            self.set_status("Stopping");
        } else {
            self.forget_waiting();
        }
    }

    /// Drops a task the user has not agreed to yet. Its caller gets to know.
    fn forget_waiting(&self) {
        if self.waiting.take().is_some() {
            self.close_question();
        }
    }

    /// The terminal that asked is gone, and with it what it asked for.
    pub fn hung_up(&self, caller: u64) {
        let running = self.caller.borrow().as_ref().map(|c| c.caller);
        if self.waiting.get() == Some(Some(caller)) || running == Some(caller) {
            self.stop();
        }
    }

    fn ask_for(self: &Rc<Self>, text: String) {
        if text.is_empty() || self.worker.busy() {
            return;
        }
        let settings = self.settings.borrow();
        let wanted = Wanted {
            text,
            mode: settings.mode,
            model: settings.model.clone(),
            only_app: if self.current_window.get() {
                Some(OnlyApp::Current(
                    self.preview.borrow().as_ref().map(|w| (w.id, w.process)),
                ))
            } else {
                self.only_app.borrow().clone().map(OnlyApp::Picked)
            },
        };
        drop(settings);
        self.submit(wanted, None);
    }

    /// Asks what must be asked first, then starts.
    fn submit(self: &Rc<Self>, wanted: Wanted, caller: Option<Answer>) {
        let asker = caller.as_ref().map(|c| c.caller);
        let company = self.settings.borrow().must_agree(&wanted.model);
        if let Some(company) = company {
            let (what, seen) = match &wanted.only_app {
                Some(app) => (
                    app.name().to_string(),
                    format!("pictures and text of {}", app.name()),
                ),
                None => (
                    "your screen".into(),
                    "pictures of your screen and the text of the app you are using".into(),
                ),
            };
            let title = format!("Show {what} to {company}?");
            let text = format!(
                "While it works, Freefall sends {seen} to {company}, along with your \
                 conversation. Freefall asks this only once."
            );
            return self.ask_first(asker, title, text, "Agree", move |ui| {
                ui.settings.borrow_mut().agreed.push(company);
                ui.save();
                ui.submit(wanted, caller);
            });
        }
        if wanted.mode == Mode::Drive && !self.settings.borrow().drive_allowed {
            let title = "Let Freefall use your mouse and keyboard?".into();
            let text = "Drive mode moves your real mouse and types on your keyboard. \
                        Touch either one, or press Esc twice, to take over. \
                        Freefall asks this only once."
                .into();
            return self.ask_first(asker, title, text, "Allow", move |ui| {
                ui.settings.borrow_mut().drive_allowed = true;
                ui.save();
                ui.submit(wanted, caller);
            });
        }
        self.start(wanted, caller);
    }

    fn ask_first(
        self: &Rc<Self>,
        caller: Option<u64>,
        title: String,
        text: String,
        yes: &'static str,
        go_on: impl FnOnce(&Rc<Ui>) + 'static,
    ) {
        self.set_collapsed(false);
        self.appear();
        self.waiting.set(Some(caller));
        self.show_question(Question {
            title,
            text,
            no: self.answer("Not now", |ui| ui.composer.focus()),
            yes: self.answer(yes, go_on),
            besides: None,
        });
    }

    fn answer(self: &Rc<Self>, name: &'static str, act: impl FnOnce(&Rc<Ui>) + 'static) -> Choice {
        let ui = Rc::downgrade(self);
        Choice {
            name,
            act: Box::new(move || {
                if let Some(ui) = ui.upgrade() {
                    act(&ui);
                }
            }),
        }
    }

    fn show_question(self: &Rc<Self>, question: Question) {
        let ui = Rc::downgrade(self);
        self.asks.show(question, &self.grip(), move || {
            if let Some(ui) = ui.upgrade() {
                ui.close_question();
            }
        });
        self.lay_out();
    }

    fn close_question(&self) {
        self.waiting.set(None);
        self.question.take();
        self.tab.take();
        self.asks.clear();
        self.lay_out();
    }

    fn start(self: &Rc<Self>, wanted: Wanted, caller: Option<Answer>) {
        let again = wanted.clone();
        let window_scoped = wanted.only_app.is_some();
        let task = Task {
            resume_pointer: self.pointing.replace(false),
            text: wanted.text.clone(),
            conversation: self.conversation.borrow().past().to_vec(),
            fast: self
                .settings
                .borrow()
                .fast_for(&wanted.model, &self.codex.borrow()),
            model: wanted.model,
            mode: wanted.mode,
            only_app: wanted.only_app,
            confirm_risky: self.settings.borrow().confirm_risky,
            drive_consent: wanted.mode == Mode::Drive && self.settings.borrow().drive_allowed,
        };
        self.close_question();
        if !self.worker.run_after(task, HAND_OVER) {
            if let Some(caller) = caller {
                caller.send(Reply::Done {
                    ok: false,
                    text: "Freefall is already working on something".into(),
                });
            }
            return;
        }
        if self.composer.text() == wanted.text {
            self.composer.set_text("");
        }
        *self.caller.borrow_mut() = caller;
        let opens_chat = self.conversation.borrow().is_empty();
        self.composer.remember(&wanted.text, opens_chat);
        self.conversation.borrow_mut().begin(&wanted.text);
        let ui = Rc::downgrade(self);
        self.thread.begin(&wanted.text, move || {
            if let Some(ui) = ui.upgrade().filter(|ui| !ui.worker.busy()) {
                ui.submit(again.clone(), None);
            }
        });
        self.over.set(false);
        self.bar.mark.set(Look::Working);
        self.set_status("Getting ready");
        self.show_time();
        self.watching.set(false);
        self.bar.show_watching(false);
        self.set_collapsed(true);
        self.appear();
        self.overlay
            .begin(self.position.dock(&self.window), window_scoped);
    }

    fn show_time(self: &Rc<Self>) {
        let began = Instant::now();
        self.began.set(Some(began));
        let ui = Rc::downgrade(self);
        let tick = move || {
            let Some(ui) = ui.upgrade().filter(|ui| ui.began.get() == Some(began)) else {
                return glib::ControlFlow::Break;
            };
            ui.bar.time.set_text(&clock(began.elapsed()));
            glib::ControlFlow::Continue
        };
        tick();
        glib::timeout_add_local(Duration::from_millis(500), tick);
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
                    only_app: Some(app.map_or(OnlyApp::Current(None), OnlyApp::Named)),
                };
                drop(settings);
                self.submit(wanted, Some(answer));
                return;
            }
        }
        let text = String::new();
        answer.send(Reply::Done { ok: true, text });
    }

    pub fn event(self: &Rc<Self>, event: Event) {
        match event {
            Event::Update(update) => self.update(update),
            Event::Apps(open, current) => self.apps_found(open, current),
            Event::Idle => {
                self.overlay.end_task();
                self.worker.done();
                self.worker.send(Request::ListApps);
                self.position
                    .restore(&self.window, self.settings.borrow().place);
                self.began.set(None);
                self.close_question();
                *self.caller.borrow_mut() = None;
                self.overlay.clear_after(INK_STAYS);
                if self.window.is_visible() {
                    self.set_collapsed(false);
                    self.composer.focus();
                }
            }
        }
    }

    fn update(self: &Rc<Self>, update: Update) {
        match update {
            // The brain says "Listening" once a task is over.
            Update::Status(_) if !self.worker.busy() || self.over.get() => {}
            Update::Status(text) => {
                self.set_status(&text);
                self.tell_caller(text);
            }
            Update::Say(text) => {
                self.conversation.borrow_mut().said(&text);
                self.thread.say(&text);
                self.set_status(&text);
                self.tell_caller(text);
            }
            Update::Note(text) => {
                self.conversation.borrow_mut().noted(&text);
                self.thread.step(&text, false);
                self.tell_caller(text);
            }
            Update::Step {
                line,
                target,
                result,
            } => {
                let step = words::describe(&line, target.as_deref());
                self.pointing.set(
                    self.overlay.persistent()
                        && line.starts_with("move ")
                        && matches!(&result, Ok(via) if via == "overlay"),
                );
                if line.starts_with("type ") || line.starts_with("press ") {
                    self.overlay.hide_agent();
                }
                let text = match &result {
                    Ok(_) => step,
                    Err(e) => format!("{step}: {}", words::explain(e)),
                };
                self.conversation.borrow_mut().did(&text);
                self.thread
                    .step(&words::capitalized(&text), result.is_err());
                self.set_status(&text);
                self.tell_caller(format!(
                    "{line} -> {}",
                    result.unwrap_or_else(|e| format!("failed: {e}"))
                ));
            }
            Update::Ask {
                id,
                purpose,
                question,
                seconds,
                last_step,
            } => self.ask_user(id, purpose.as_deref(), &question, seconds, last_step),
            Update::AskOver { id } => {
                if self.question.borrow().as_deref() == Some(&id) {
                    self.close_question();
                }
            }
            Update::Ink(ink) => {
                self.overlay.ink(ink);
            }
            Update::InTheWay { x, y } => self.position.step_aside(&self.window, (x, y)),
            Update::Agent { x, y, until } => {
                if self.worker.busy() && !self.over.get() {
                    self.overlay.agent(x, y, until);
                }
            }
            Update::Error(text) => {
                if words::stopped_by_user(&text) {
                    self.thread.say(&text);
                } else {
                    self.thread.trouble(&text);
                }
                self.tell_caller(text);
            }
            Update::Finished { ok, summary } => {
                self.overlay.end_task();
                if !ok {
                    self.pointing.set(false);
                }
                self.over.set(true);
                self.close_question();
                self.conversation.borrow_mut().end(ok, &summary);
                let stopped = words::stopped_by_user(&summary);
                let (how, look, status) = match ok {
                    true if summary.trim_end().ends_with('?') => {
                        (End::Done, Look::Asking, "Your turn")
                    }
                    true => (End::Done, Look::Ok, "Done"),
                    false if stopped => (End::Stopped, Look::Ready, "Stopped"),
                    false => (End::Failed, Look::Failed, "Not done"),
                };
                self.header.mark.set(look);
                self.header.status.set_text(status);
                self.bar.mark.set(look);
                self.set_status(status);
                self.thread.end(how, &summary);
                if let Some(caller) = self.caller.take() {
                    caller.send(Reply::Done { ok, text: summary });
                }
            }
        }
    }

    fn ask_user(
        self: &Rc<Self>,
        id: String,
        purpose: Option<&str>,
        step: &str,
        seconds: f64,
        last_step: bool,
    ) {
        self.tell_caller(format!(
            "Waiting for you to allow: {}",
            question::in_a_line(purpose, step)
        ));
        *self.question.borrow_mut() = Some(id.clone());
        let reply = |name: &'static str, reply: Permission| {
            let id = id.clone();
            self.answer(name, move |ui| {
                ui.worker.send(Request::Answer { id, reply });
            })
        };
        let (title, text) = question::wording(purpose, step, last_step);
        self.show_question(Question {
            title,
            text,
            no: reply("No", Permission::No),
            yes: reply("Allow", Permission::Once),
            besides: (!last_step).then(|| reply("Ask only at the end", Permission::UntilLastStep)),
        });
        let seconds = seconds.clamp(0.0, 600.0);
        let limit = Duration::from_secs_f64(seconds);
        let end = Instant::now() + limit;
        let asked = id.clone();
        let tab = TabKey::listen(limit, move || {
            let asked = asked.clone();
            on_ui(move |ui| ui.tab_pressed(asked));
        });
        self.asks.offer_tab(tab.is_some());
        *self.tab.borrow_mut() = tab;
        let ui = Rc::downgrade(self);
        let tick = move || {
            let Some(ui) = ui.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if ui.question.borrow().as_deref() != Some(&id) {
                return glib::ControlFlow::Break;
            }
            let left = end.saturating_duration_since(Instant::now());
            ui.asks.set_left(left.as_secs_f64(), seconds);
            ui.hold_tab();
            glib::ControlFlow::Continue
        };
        tick();
        glib::timeout_add_local(Duration::from_millis(100), tick);
    }

    fn hold_tab(&self) {
        let mut slot = self.tab.borrow_mut();
        let Some(tab) = &*slot else {
            return;
        };
        let presses = self.worker.presses();
        // The keyboard reports Tab before Hyprland has acted on it, so Tab
        // itself is no reason to let go.
        let typing = presses.other_within(TYPING) || (!tab.is_held() && presses.tab_within(TYPING));
        let ready = !typing && self.asks.takes_yes();
        if !ready {
            tab.let_go();
        } else if !tab.hold() {
            slot.take();
            self.asks.offer_tab(false);
        }
        self.asks.set_tab_ready(ready);
    }

    /// Hyprland says so. It is a yes when the user's own keyboard agrees, and
    /// when it was not a part of something they were typing.
    fn tab_pressed(self: &Rc<Self>, asked: String) {
        if let Some(tab) = &*self.tab.borrow() {
            tab.was_pressed();
        }
        let ui = Rc::downgrade(self);
        glib::timeout_add_local_once(CATCH_UP, move || {
            let Some(ui) = ui.upgrade() else {
                return;
            };
            if ui.question.borrow().as_deref() != Some(&asked) {
                return;
            }
            let presses = ui.worker.presses();
            if presses.tab_within(SAME_PRESS) && !presses.other_within(TYPING) {
                ui.asks.say_yes();
            } else if let Some(tab) = &*ui.tab.borrow() {
                tab.pass_on();
            }
        });
    }
}
