//! Whole requests against a scripted brain and a fake desktop.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use freefall_core::abort::{Abort, StopReason};
use freefall_core::desktop::{Handle, Process, Rect, WindowId};
use freefall_core::fakes::{FakeDesktop, State, element, window};
use freefall_core::privacy::Scope;
use freefall_core::protocol::{Exchange, Mode};
use freefall_core::session::{Config, Ink, Session, Update};
use freefall_core::transport::{MemTransport, Transport, mem_pair};
use serde_json::{Value, json};

const MS: Duration = Duration::from_millis(1);
const RECT: Rect = Rect {
    x: 100.0,
    y: 100.0,
    w: 600.0,
    h: 400.0,
};
const APP: Process = Process {
    pid: 10,
    started: 1,
};

struct Test {
    session: Session<MemTransport, FakeDesktop>,
    brain: MemTransport,
    state: Rc<RefCell<State>>,
    abort: Abort,
    seen: Vec<Update>,
    commands: u32,
    frame: u32,
}

impl Test {
    fn new(mode: Mode, scope: Scope) -> Test {
        Test::with(Config {
            client: "test".into(),
            mode,
            scope,
            drive_consent: true,
            confirmations: true,
        })
    }

    fn with(cfg: Config) -> Test {
        let desktop = FakeDesktop::default();
        let (state, abort) = (desktop.state.clone(), desktop.abort.clone());
        {
            let mut s = state.borrow_mut();
            s.windows = vec![
                window(1, 10, "Notes", RECT),
                window(
                    2,
                    20,
                    "Mail",
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 1280.0,
                        h: 800.0,
                    },
                ),
            ];
            s.active = Some(WindowId(1));
            s.elements = vec![
                element(
                    "save",
                    "button",
                    "Save",
                    Rect {
                        x: 110.0,
                        y: 110.0,
                        w: 80.0,
                        h: 30.0,
                    },
                ),
                element(
                    "send",
                    "button",
                    "Send",
                    Rect {
                        x: 210.0,
                        y: 110.0,
                        w: 80.0,
                        h: 30.0,
                    },
                ),
                element(
                    "body",
                    "field",
                    "Body",
                    Rect {
                        x: 110.0,
                        y: 200.0,
                        w: 400.0,
                        h: 200.0,
                    },
                ),
            ];
            s.shortcuts = vec![vec!["alt".into(), "tab".into()]];
            s.apps = vec![("mail".into(), WindowId(2))];
        }
        let (client, mut brain) = mem_pair();
        let hello = json!({"type": "session.created", "data": {"session": "s1", "brain": "test"}});
        brain.send_text(hello.to_string()).unwrap();
        let session =
            Session::open(cfg, client, desktop, abort.clone(), Duration::from_secs(1)).unwrap();
        Test {
            session,
            brain,
            state,
            abort,
            seen: vec![],
            commands: 0,
            frame: 0,
        }
    }

    fn started(mode: Mode, scope: Scope) -> Test {
        let mut t = Test::new(mode, scope);
        t.session.ask("do it").unwrap();
        t.emit(
            "task.updated",
            json!({"task_id": 1, "state": "active", "title": "do it"}),
        );
        t.pump();
        t
    }

    fn emit(&mut self, kind: &str, data: Value) {
        self.brain
            .send_text(json!({"type": kind, "data": data}).to_string())
            .unwrap();
    }

    fn pump(&mut self) -> Vec<(String, Value)> {
        for _ in 0..4 {
            self.session.step(MS).unwrap();
        }
        self.seen.extend(self.session.take_updates());
        self.sent()
    }

    fn sent(&mut self) -> Vec<(String, Value)> {
        let mut out = vec![];
        while let Some(message) = self.brain.next(MS) {
            let Ok(text) = message.to_text() else {
                continue;
            };
            let Ok(event) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            if event["type"] == "media.frame.meta" {
                self.frame = event["data"]["seq"].as_u64().unwrap() as u32;
            }
            out.push((
                event["type"].as_str().unwrap().to_string(),
                event["data"].clone(),
            ));
        }
        out
    }

    fn send_line(&mut self, line: &str, element: Option<(&str, u32)>) {
        self.commands += 1;
        let mut c = json!({"cmd_id": format!("c{}", self.commands), "line": line, "frame_seq": self.frame,
            "mode": self.session.cfg.mode});
        if let Some((table, n)) = element {
            c["element"] = json!({"table": table, "n": n});
        }
        self.emit("computer.commands", json!({"cmds": [c]}));
    }

    /// Run one line and return `via`, or the error code.
    fn line(&mut self, line: &str) -> Result<String, String> {
        self.line_on(line, None)
    }

    fn line_on(&mut self, line: &str, element: Option<(&str, u32)>) -> Result<String, String> {
        self.send_line(line, element);
        self.result()
            .unwrap_or_else(|| panic!("no answer to {line}"))
    }

    fn result(&mut self) -> Option<Result<String, String>> {
        let sent = self.pump();
        let (_, data) = sent
            .iter()
            .find(|(kind, _)| kind == "computer.command.results")?;
        let r = &data["results"][0];
        Some(if r["ok"] == true {
            Ok(r["observed"]["via"].as_str().unwrap().into())
        } else {
            Err(r["error"]
                .as_str()
                .unwrap()
                .split(':')
                .next()
                .unwrap()
                .into())
        })
    }

    fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().log)
    }
}

fn screen() -> Scope {
    Scope::Screen { display: 0 }
}

fn notes_only() -> Scope {
    Scope::App {
        process: APP,
        name: "Notes".into(),
    }
}

fn err(code: &str) -> Result<String, String> {
    Err(code.into())
}

#[test]
fn the_brain_gets_a_frame_before_the_request() {
    let mut t = Test::new(Mode::DryRun, screen());
    t.session.ask("do it").unwrap();
    let kinds: Vec<String> = t.sent().into_iter().map(|(k, _)| k).collect();
    assert_eq!(
        kinds,
        [
            "session.create",
            "media.frame.meta",
            "client.state",
            "input.text.append"
        ]
    );
    assert!(t.session.ask("again").is_err(), "one request at a time");
}

#[test]
fn agent_pointer_is_reported_in_both_modes_but_only_drive_moves_the_mouse() {
    for mode in [Mode::Background, Mode::Drive] {
        let mut t = Test::started(mode, notes_only());
        let backend = if mode == Mode::Drive {
            "virtual-input"
        } else {
            "overlay"
        };
        assert_eq!(t.line("move 35 37"), Ok(backend.into()));
        assert!(t.seen.iter().any(|e| matches!(e, Update::Agent { .. })));
    }
}

#[test]
fn an_off_center_click_keeps_the_requested_pixel_and_keys_do_not_point() {
    let mut t = Test::started(Mode::Background, notes_only());
    assert_eq!(t.line("press ctrl+f"), Ok("window-keys".into()));
    assert!(!t.seen.iter().any(|v| matches!(v, Update::Agent { .. })));
    assert_eq!(t.line("click 35 37 left"), Ok("ax-press".into()));
    let points: Vec<_> = t
        .seen
        .iter()
        .filter_map(|v| match v {
            Update::Agent { x, y, .. } => Some((*x, *y)),
            _ => None,
        })
        .collect();
    assert_eq!(
        points,
        [(100. + 35.5 * 600. / 1280., 100. + 37.5 * 400. / 800.)]
    );
}

#[test]
fn dry_run_and_guide_touch_nothing() {
    let mut t = Test::started(Mode::DryRun, screen());
    for line in [
        "click 150 120 left",
        "type \"x\"",
        "press ctrl+s",
        "open \"mail\"",
        "drag 1 1 5 5",
        "hold mouse left",
    ] {
        assert_eq!(t.line(line), Ok("dry-run".into()), "{line}");
    }
    assert!(t.log().is_empty());

    let mut t = Test::started(Mode::Guide, screen());
    for line in [
        "click 150 120 left",
        "type \"x\"",
        "press a",
        "open \"mail\"",
        "move 1 1",
        "release all",
    ] {
        assert_eq!(t.line(line), err("mode_unavailable"), "{line}");
    }
    assert_eq!(t.line("point 640 400 \"here\""), Ok("overlay".into()));
    assert_eq!(t.line("say \"look\""), Ok("noop".into()));
    assert!(t.log().is_empty());
    assert!(t.seen.contains(&Update::Ink(Ink::Point {
        x: 640.5,
        y: 400.5,
        label: "here".into()
    })));
    assert!(t.seen.contains(&Update::Say("look".into())));
}

#[test]
fn background_presses_elements_and_sends_keys_to_the_window_it_works_in() {
    let mut t = Test::started(Mode::Background, screen());
    assert_eq!(t.line("click 150 120 left"), Ok("ax-press".into()));
    assert_eq!(t.line("type \"hi\""), Ok("window-keys".into()));
    assert_eq!(t.line("click 900 700 left"), err("no_element_here"));
    assert_eq!(t.line("open \"mail\""), Ok("launch".into()));
    assert_eq!(t.line("press ctrl+n"), Ok("window-keys".into()));
    assert_eq!(t.line("scroll 300 300 0 700"), Ok("window-keys".into()));
    assert_eq!(
        t.log(),
        [
            "press Save in Notes",
            "type \"hi\" in Notes",
            "open mail",
            "keys ctrl+n x1 in Mail",
            "keys pagedown x2 in Notes"
        ]
    );
    assert_eq!(
        t.state.borrow().active,
        Some(WindowId(1)),
        "the user's focus did not move"
    );
    for line in [
        "click 150 120 right",
        "double 150 120",
        "drag 1 1 5 5",
        "hold shift",
        "hold mouse left",
    ] {
        assert_eq!(t.line(line), err("needs_drive"), "{line}");
    }
    assert_eq!(t.line("press super+l"), err("blocked_shortcut"));
    assert_eq!(t.line("open \"nothing\""), err("open_not_found"));
    assert!(t.log().is_empty());
}

#[test]
fn the_brain_hears_which_app_the_work_is_in() {
    let mut t = Test::started(Mode::Background, screen());
    t.send_line("open \"mail\"", None);
    let sent = t.pump();
    let state = sent
        .iter()
        .position(|(k, d)| k == "client.state" && d["frontmost_app"] == "Mail")
        .unwrap();
    let result = sent
        .iter()
        .position(|(k, _)| k == "computer.command.results")
        .unwrap();
    assert!(state < result);
}

#[test]
fn a_window_out_of_sight_is_shown_to_the_brain_on_its_own() {
    let mut t = Test::started(Mode::Background, screen());
    t.state.borrow_mut().windows[1].visible = false;
    assert_eq!(t.line("open \"mail\""), Ok("launch".into()));
    std::thread::sleep(330 * MS);
    t.pump();
    assert_eq!(t.state.borrow().captures.last().unwrap(), "windows [2]");
    assert_eq!(t.line("click 150 120 left"), Ok("ax-press".into()));
    assert_eq!(t.log()[1], "press Save in Mail");
    t.state.borrow_mut().windows[1].rect.x = 40.0;
    assert_eq!(t.line("click 150 120 left"), err("stale_target"));
}

#[test]
fn clicking_send_asks_first() {
    let mut t = Test::started(Mode::Background, screen());
    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None);
    assert!(
        matches!(&t.seen.last(), Some(Update::Ask { question, .. }) if question == "press “Send”")
    );
    assert!(t.log().is_empty());
    t.session.answer("local-c1", false).unwrap();
    assert_eq!(t.result(), Some(err("not_confirmed")));

    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None);
    t.session.answer("local-c2", true).unwrap();
    assert_eq!(t.result(), Some(Ok("ax-press".into())));
    assert_eq!(t.log(), ["press Send in Notes"]);

    t.emit(
        "confirm.request",
        json!({"confirm_id": "k", "cmd_id": "c3", "summary": "click 250 120 left", "countdown_s": 60}),
    );
    t.pump();
    t.session.answer("k", true).unwrap();
    assert_eq!(
        t.line("click 250 120 left"),
        Ok("ax-press".into()),
        "the brain already asked"
    );
}

#[test]
fn a_yes_counts_only_for_the_button_it_was_given_for() {
    let mut t = Test::started(Mode::Background, screen());
    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None);
    let send = t
        .state
        .borrow()
        .elements
        .iter()
        .position(|e| e.name == "Send");
    t.state.borrow_mut().elements[send.unwrap()].name = "Delete".into();
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), None, "asks again");
    assert!(
        matches!(t.seen.last(), Some(Update::Ask { question, .. }) if question == "press “Delete”")
    );
    assert!(t.log().is_empty());
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), Some(Ok("ax-press".into())));

    let ask = json!({"confirm_id": "k", "cmd_id": "c2", "summary": "click 250 120 left", "countdown_s": 60});
    t.emit("confirm.request", ask);
    t.pump();
    t.session.answer("k", true).unwrap();
    t.state.borrow_mut().elements[send.unwrap()].name = "Discard".into();
    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None, "the brain asked about another button");
}

#[test]
fn every_way_of_pressing_a_risky_button_asks() {
    let mut t = Test::new(Mode::Background, notes_only());
    t.state.borrow_mut().elements[0].name = "Discard".into();
    t.session.ask("do it").unwrap();
    t.session.step(MS).unwrap();
    let sent = t.sent();
    let (_, table) = sent.iter().find(|(k, _)| k == "ax.elements").unwrap();
    let id = table["table"].as_str().unwrap().to_string();
    t.send_line("press #1", Some((&id, 1)));
    assert_eq!(t.result(), None);

    let mut t = Test::started(Mode::Drive, screen());
    t.state.borrow_mut().elements[0].rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 20.0,
        h: 20.0,
    };
    t.state.borrow_mut().elements[0].name = "Discard".into();
    t.send_line("hold mouse left", None);
    assert_eq!(t.result(), None, "the pointer is on it");
}

#[test]
fn keys_stop_when_another_app_takes_the_keyboard() {
    let mut t = Test::started(Mode::Drive, screen());
    assert_eq!(t.line("hold shift"), Ok("virtual-input".into()));
    t.state.borrow_mut().focus_moves_to = Some(WindowId(2));
    t.log();
    assert_eq!(t.line("type \"secret\""), err("off_target_window"));
    assert!(t.log().is_empty());
    assert!(t.state.borrow().held.is_empty());
}

#[test]
fn a_yes_is_not_for_a_harmless_button_that_took_the_place() {
    let mut t = Test::started(Mode::Drive, screen());
    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None);
    t.state.borrow_mut().elements[1].name = "Archive".into();
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), None, "asks again");
    t.state.borrow_mut().elements.remove(1);
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), Some(err("stale_target")));
    assert!(t.log().is_empty());
}

#[test]
fn a_drag_that_goes_nowhere_is_a_click() {
    let mut t = Test::started(Mode::Drive, screen());
    t.send_line("drag 250 120 250 120", None);
    assert_eq!(t.result(), None, "asks first");
}

#[test]
fn a_window_that_opens_over_the_target_gets_no_click() {
    let mut t = Test::started(Mode::Drive, screen());
    t.state.borrow_mut().opens = Some(window(9, 90, "Dialog", RECT));
    assert_eq!(t.line("click 150 120 left"), err("stale_target"));
    assert!(t.log().iter().all(|l| !l.contains("down")));
}

#[test]
fn a_notification_is_not_part_of_the_only_app() {
    let mut t = Test::started(Mode::Drive, notes_only());
    let all = Rect {
        x: 0.0,
        y: 0.0,
        w: 1280.0,
        h: 800.0,
    };
    t.state.borrow_mut().layers = vec![all];
    assert_eq!(t.line("click 20 20 left"), Ok("virtual-input".into()));
    t.state.borrow_mut().layers.push(RECT);
    assert_eq!(t.line("click 20 20 left"), err("off_target_window"));
}

#[test]
fn held_keys_count_towards_a_shortcut() {
    let mut t = Test::started(Mode::Drive, screen());
    assert_eq!(t.line("hold alt"), Ok("virtual-input".into()));
    assert_eq!(t.line("press tab"), err("blocked_shortcut"));
    assert!(t.state.borrow().held.is_empty(), "an error lets go");
    assert_eq!(t.line("hold tab"), err("bad_command"));
    assert_eq!(t.line("hold ctrl"), Ok("virtual-input".into()));
    assert_eq!(t.line("type \"w\""), err("blocked_shortcut"));
}

#[test]
fn what_is_dragged_is_not_dropped_on_a_stranger() {
    let mut t = Test::started(Mode::Drive, notes_only());
    t.state.borrow_mut().opens = Some(window(9, 90, "Chat", RECT));
    let away = Rect {
        x: 300.0,
        y: 100.0,
        ..RECT
    };
    t.state.borrow_mut().opens.as_mut().unwrap().rect = away;
    assert_eq!(t.line("drag 20 600 1200 600"), err("off_target_window"));
    assert_eq!(t.log().last().unwrap(), "back to where it began");
}

#[test]
fn an_app_that_does_not_answer_is_asked_about() {
    let mut t = Test::started(Mode::Drive, screen());
    t.state.borrow_mut().busy_app = true;
    t.send_line("click 900 700 left", None);
    assert_eq!(t.result(), None);
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), Some(Ok("virtual-input".into())));
}

#[test]
fn nothing_is_held_while_the_user_answers() {
    let mut t = Test::started(Mode::Drive, screen());
    assert_eq!(t.line("hold ctrl"), Ok("virtual-input".into()));
    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None);
    assert!(t.state.borrow().held.is_empty());
}

#[test]
fn a_hint_that_changes_needs_a_new_yes() {
    let mut t = Test::started(Mode::Background, screen());
    let hint = |t: &Test, text: &str| {
        t.state.borrow_mut().elements[0].description = text.into();
    };
    hint(&t, "Delete the draft");
    t.send_line("click 150 120 left", None);
    assert_eq!(t.result(), None);
    assert!(
        matches!(t.seen.last(), Some(Update::Ask { question, .. }) if question == "press “Save” (Delete the draft)")
    );
    hint(&t, "Delete the account");
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), None, "asks again");
}

#[test]
fn keys_work_after_a_window_changed_its_size() {
    let mut t = Test::started(Mode::Drive, notes_only());
    t.state.borrow_mut().windows[0].rect.w -= 50.0;
    assert_eq!(t.line("press ctrl+s"), Ok("virtual-input".into()));
    assert_eq!(t.line("click 20 20 left"), err("stale_target"));
}

#[test]
fn release_all_lets_go() {
    let mut t = Test::started(Mode::Drive, screen());
    assert_eq!(t.line("hold ctrl"), Ok("virtual-input".into()));
    assert_eq!(t.line("release all"), Ok("virtual-input".into()));
    assert!(t.state.borrow().held.is_empty());
}

#[test]
fn one_app_only_never_leaves_the_app() {
    let mut t = Test::new(Mode::Background, notes_only());
    t.state.borrow_mut().active = Some(WindowId(2));
    t.session.ask("do it").unwrap();
    t.session.step(MS).unwrap();
    let sent = t.sent();
    let find = |kind: &str| sent.iter().find(|(k, _)| k == kind).unwrap().1.clone();
    assert_eq!(find("session.create")["target_app"], "Notes");
    assert_eq!(find("session.create")["capture"], "app");
    let table = find("ax.elements");
    assert_eq!(table["elements"].as_array().unwrap().len(), 3);
    assert_eq!(t.state.borrow().captures, ["windows [1]"]);

    assert_eq!(t.line("open \"mail\""), err("off_target_app"));
    assert_eq!(t.line("open \"notes\""), Ok("launch".into()));
    let id = table["table"].as_str().unwrap().to_string();
    assert_eq!(t.line_on("press #1", Some((&id, 1))), Ok("ax-press".into()));
    assert_eq!(
        t.line_on("type #3 \"yo\"", Some((&id, 3))),
        Ok("ax-insert".into())
    );
    assert_eq!(
        t.log(),
        ["press Save in Notes", "insert \"yo\" into Body in Notes"]
    );
    assert_eq!(t.line_on("press #2", Some((&id, 1))), err("bad_command"));
    t.state.borrow_mut().elements[0].name = "Delete".into();
    assert_eq!(t.line_on("press #1", Some((&id, 1))), err("stale_target"));
    t.state.borrow_mut().elements.remove(0);
    assert_eq!(t.line_on("press #1", Some((&id, 1))), err("stale_target"));
    assert!(t.log().is_empty());

    t.state.borrow_mut().gone.push(APP);
    std::thread::sleep(360 * MS);
    let sent = t.pump();
    assert!(sent.iter().any(|(k, _)| k == "computer.input.nack"));
    assert!(t.seen.contains(&Update::Error("Notes was closed".into())));
    assert!(!t.session.running());
}

#[test]
fn another_apps_name_stays_private_with_one_app_only() {
    let mut t = Test::started(Mode::Drive, notes_only());
    assert_eq!(
        t.state.borrow().active,
        Some(WindowId(1)),
        "driving one app brings it forward"
    );
    t.state.borrow_mut().active = Some(WindowId(2));
    assert_eq!(t.line("type \"secret\""), err("off_target_window"));
    assert_eq!(t.line("click 150 120 left"), Ok("virtual-input".into()));
    let top = window(3, 20, "Mail", RECT);
    t.state.borrow_mut().windows.insert(0, top);
    assert_eq!(
        t.line("click 150 120 left"),
        err("off_target_window"),
        "something covers it"
    );
    std::thread::sleep(360 * MS);
    let names: Vec<Value> = t
        .pump()
        .into_iter()
        .filter(|(k, _)| k == "client.state")
        .map(|(_, d)| d["frontmost_app"].clone())
        .collect();
    assert!(names.iter().all(Value::is_null), "{names:?}");
}

#[test]
fn moving_over_the_panel_requests_space_without_sending_input() {
    for mode in [Mode::Drive, Mode::Background] {
        let mut t = Test::started(mode, screen());
        t.state.borrow_mut().panels = vec![Rect {
            x: 100.0,
            y: 100.0,
            w: 120.0,
            h: 60.0,
        }];
        assert_eq!(t.line("move 150 120"), err("own_window"));
        assert!(t.seen.iter().any(|u| matches!(u, Update::InTheWay { .. })));
        assert!(t.log().is_empty());
        t.state.borrow_mut().panels.clear();
        assert!(t.line("move 150 120").is_ok());
    }
}

#[test]
fn drive_uses_real_input_and_keeps_off_shortcuts_and_its_own_panel() {
    let mut t = Test::started(Mode::Drive, screen());
    assert_eq!(t.line("click 150 120 left"), Ok("virtual-input".into()));
    assert_eq!(
        t.log(),
        ["move to 150 120", "left button down", "left button up"]
    );
    assert_eq!(t.line("press alt+tab"), err("blocked_shortcut"));
    assert_eq!(t.line("hold alt"), Ok("virtual-input".into()));
    assert_eq!(
        t.line("press tab"),
        err("blocked_shortcut"),
        "held keys count"
    );
    assert_eq!(t.line("hold super"), err("blocked_shortcut"));
    t.state.borrow_mut().panels = vec![Rect {
        x: 0.0,
        y: 0.0,
        w: 50.0,
        h: 50.0,
    }];
    assert_eq!(t.line("click 10 10 left"), err("own_window"));
    let asides = |t: &Test| {
        let aside = |u: &&Update| matches!(u, Update::InTheWay { x, y } if *x < 50.0 && *y < 50.0);
        t.seen.iter().filter(aside).count()
    };
    assert_eq!(asides(&t), 1, "the panel is asked to step aside");
    assert_eq!(t.line("drag 150 120 10 10"), err("own_window"));
    assert_eq!(asides(&t), 2);
    assert!(t.state.borrow().held.is_empty(), "an error lets go");
    assert_eq!(t.line("hold alt"), Ok("virtual-input".into()));
    t.emit("computer.label.updated", json!({"label": "Listening"}));
    t.pump();
    assert!(
        t.state.borrow().held.is_empty(),
        "nothing stays held after a run"
    );
}

#[test]
fn drive_needs_permission() {
    let cfg = Config {
        client: "test".into(),
        mode: Mode::Drive,
        scope: screen(),
        drive_consent: false,
        confirmations: true,
    };
    let (client, _brain) = mem_pair();
    assert!(Session::open(cfg, client, FakeDesktop::default(), Abort::default(), MS).is_err());
}

#[test]
fn taking_over_stops_in_the_middle_of_a_step() {
    let mut t = Test::started(Mode::Drive, screen());
    t.state.borrow_mut().held = vec!["shift".into()];
    t.state.borrow_mut().interrupt_next_post = Some(StopReason::UserInput);
    t.send_line("drag 150 120 400 300", None);
    let sent = t.pump();
    assert!(t.log().is_empty());
    let nack = &sent
        .iter()
        .find(|(k, _)| k == "computer.input.nack")
        .unwrap()
        .1;
    assert_eq!(
        (&nack["scope"], &nack["released"]),
        (&json!("user-input"), &json!(["shift"]))
    );
    let result = &sent
        .iter()
        .find(|(k, _)| k == "computer.command.results")
        .unwrap()
        .1;
    assert_eq!(result["results"][0]["error"], "interrupted");
    assert!(!t.session.running());
    assert_eq!(
        t.line("click 150 120 left"),
        err("interrupted"),
        "sent before the brain heard"
    );
    assert!(t.log().is_empty());

    t.emit("computer.label.updated", json!({"label": "Paused"}));
    t.session.ask("go on").unwrap();
    t.pump();
    assert_eq!(t.line("click 150 120 left"), Ok("virtual-input".into()));
}

#[test]
fn an_app_without_any_buttons_is_named_as_such() {
    let mut t = Test::started(Mode::Background, screen());
    assert_eq!(t.line("click 900 700 left"), err("no_element_here"));
    t.state.borrow_mut().elements.clear();
    assert_eq!(t.line("click 250 120 left"), err("no_elements_in_app"));
}

#[test]
fn stop_before_the_request_went_out_is_kept() {
    let mut t = Test::new(Mode::Background, screen());
    t.abort.trip(StopReason::Escape);
    assert_eq!(t.session.ask("do it"), Err("interrupted".into()));
    assert!(t.sent().iter().all(|(kind, _)| kind != "input.text.append"));
}

#[test]
fn the_brains_question_names_the_button() {
    let mut t = Test::started(Mode::Background, screen());
    let ask = json!({"confirm_id": "k", "cmd_id": "c1", "summary": "click 250 120 left", "countdown_s": 60});
    t.emit("confirm.request", ask);
    t.pump();
    assert!(
        matches!(t.seen.last(), Some(Update::Ask { question, .. }) if question == "press “Send”")
    );
}

#[test]
fn stop_ends_waits_and_questions() {
    let mut t = Test::started(Mode::Background, screen());
    t.send_line("wait 10000", None);
    assert_eq!(t.result(), None);
    t.abort.trip(StopReason::Escape);
    let sent = t.pump();
    let nack = &sent
        .iter()
        .find(|(k, _)| k == "computer.input.nack")
        .unwrap()
        .1;
    assert_eq!(
        (&nack["scope"], &nack["cmd_ids"]),
        (&json!("escape"), &json!(["c1"]))
    );
    assert!(t.seen.contains(&Update::Finished {
        ok: false,
        summary: "Stopped".into()
    }));
    let late = json!({"confirm_id": "late", "summary": "x", "countdown_s": 60});
    t.emit("confirm.request", late);
    let sent = t.pump();
    let reply = &sent.iter().find(|(k, _)| k == "confirm.reply").unwrap().1;
    assert_eq!(reply["approved"], false);
}

#[test]
fn waits_do_not_stop_the_frames() {
    let mut t = Test::started(Mode::Background, screen());
    t.send_line("wait 400", None);
    t.pump();
    let before = t.frame;
    std::thread::sleep(360 * MS);
    t.state.borrow_mut().screen = 7;
    assert_eq!(t.result(), None);
    assert!(t.frame > before);
    std::thread::sleep(160 * MS);
    assert_eq!(t.result(), Some(Ok("noop".into())));
}

#[test]
fn an_unchanged_screen_is_sent_only_as_a_heartbeat() {
    let mut t = Test::started(Mode::Background, screen());
    let before = t.frame;
    std::thread::sleep(360 * MS);
    t.pump();
    assert_eq!(t.frame, before);
    std::thread::sleep(700 * MS);
    t.pump();
    assert_eq!(t.frame, before + 1);
}

#[test]
fn the_end_of_a_task_reaches_the_user() {
    let mut t = Test::started(Mode::Background, screen());
    t.emit(
        "task.updated",
        json!({"task_id": 1, "state": "done", "title": "do it", "notes": ["saved it"]}),
    );
    t.pump();
    assert!(t.session.running(), "the brain is still busy with it");
    t.emit("computer.label.updated", json!({"label": "Listening"}));
    t.pump();
    let ends: Vec<_> = t
        .seen
        .iter()
        .filter(|u| matches!(u, Update::Finished { .. }))
        .collect();
    assert_eq!(
        ends,
        [&Update::Finished {
            ok: true,
            summary: "saved it".into()
        }]
    );

    t.session.ask("another").unwrap();
    t.emit("error", json!({"code": "bad_event", "message": "busy"}));
    t.pump();
    assert!(!t.session.running(), "a refused request is over");
    let captures = t.state.borrow().captures.len();
    std::thread::sleep(300 * MS);
    t.pump();
    assert_eq!(
        t.state.borrow().captures.len(),
        captures,
        "nothing is captured while idle"
    );
}

#[test]
fn keys_never_go_on_in_the_users_own_window() {
    let mut t = Test::started(Mode::Background, screen());
    t.state.borrow_mut().windows.remove(0);
    t.state.borrow_mut().active = Some(WindowId(2));
    assert_eq!(t.line("type \"hello\""), err("stale_target"));
    assert_eq!(t.line("press ctrl+w"), err("stale_target"));
    assert!(t.log().is_empty());
    assert_eq!(t.line("open \"mail\""), Ok("launch".into()));
    assert_eq!(t.line("type \"hello\""), Ok("window-keys".into()));
}

#[test]
fn a_dialog_of_the_same_app_on_top_gets_no_click() {
    for scope in [screen(), notes_only()] {
        let mut t = Test::started(Mode::Drive, scope);
        let dialog = window(9, 10, "Notes", RECT);
        t.state.borrow_mut().windows.insert(0, dialog);
        assert_eq!(t.line("click 150 120 left"), err("stale_target"));
        assert!(t.log().is_empty());
    }
}

#[test]
fn a_drag_is_called_off_where_it_began() {
    let mut t = Test::started(Mode::Drive, screen());
    for end in ["stop", "question"] {
        assert_eq!(t.line("hold mouse left"), Ok("virtual-input".into()));
        assert_eq!(t.line("move 900 700"), Ok("virtual-input".into()));
        match end {
            "stop" => t.session.stop(StopReason::UserInput).unwrap(),
            _ => {
                t.send_line("click 250 120 left", None);
                assert_eq!(t.result(), None);
            }
        }
        assert_eq!(t.log().last().unwrap(), "back to where it began");
        t = Test::started(Mode::Drive, screen());
    }
    assert_eq!(t.line("hold mouse left"), Ok("virtual-input".into()));
    assert_eq!(t.line("release all"), Ok("virtual-input".into()));
    assert_eq!(t.log().last().unwrap(), "left button up");
}

#[test]
fn a_numbered_button_is_named_with_its_hint() {
    let mut t = Test::new(Mode::Background, notes_only());
    t.state.borrow_mut().elements[0].name = "Continue".into();
    t.state.borrow_mut().elements[0].description = "Delete the draft".into();
    t.session.ask("do it").unwrap();
    t.session.step(MS).unwrap();
    let sent = t.sent();
    let (_, table) = sent.iter().find(|(k, _)| k == "ax.elements").unwrap();
    let id = table["table"].as_str().unwrap().to_string();
    let ask = json!({"confirm_id": "k", "cmd_id": "c1", "summary": "press #1 (button \"Continue\")",
        "countdown_s": 60, "element": {"table": id, "n": 1}});
    t.emit("confirm.request", ask);
    t.pump();
    let asked = "press “Continue” (Delete the draft)";
    assert!(matches!(t.seen.last(), Some(Update::Ask { question, .. }) if question == asked));
    t.session.answer("k", true).unwrap();
    assert_eq!(t.line_on("press #1", Some((&id, 1))), Ok("ax-press".into()));
}

#[test]
fn background_pointer_is_separate_and_invalidated_by_a_window_move() {
    let mut t = Test::new(Mode::Background, notes_only());
    t.session.ask("move to a point").unwrap();
    let initial = t.sent();
    let pointer = |events: &[(String, Value)]| {
        events
            .iter()
            .find(|(key, _)| key == "client.state")
            .unwrap()
            .1["pointer"]
            .clone()
    };
    assert_eq!(pointer(&initial), Value::Null);
    t.send_line("move 35 37", None);
    let position = pointer(&t.pump());
    assert!(position["x"].is_number() && position["y"].is_number());
    t.state.borrow_mut().windows[0].rect.x += 8.;
    std::thread::sleep(320 * MS);
    assert_eq!(pointer(&t.pump()), Value::Null);
    assert!(t.log().is_empty());
}

#[test]
fn an_unknown_pointer_is_not_the_corner() {
    let mut t = Test::new(Mode::Drive, screen());
    t.state.borrow_mut().lost_pointer = true;
    t.session.ask("click").unwrap();
    let sent = t.sent();
    let (_, state) = sent.iter().find(|(k, _)| k == "client.state").unwrap();
    assert_eq!(state["pointer"], Value::Null);
}

#[test]
fn keys_that_press_the_focused_button_ask() {
    for (mode, key) in [(Mode::Background, "space"), (Mode::Drive, "return")] {
        let mut t = Test::started(mode, screen());
        t.state.borrow_mut().focused = Some(Handle("body".into()));
        assert!(t.line(&format!("press {key}")).is_ok(), "a field");
        t.state.borrow_mut().focused = Some(Handle("save".into()));
        assert!(t.line(&format!("press {key}")).is_ok(), "harmless");
        t.state.borrow_mut().focused = Some(Handle("send".into()));
        t.log();
        t.send_line(&format!("press {key}"), None);
        assert_eq!(t.result(), None);
        assert!(
            matches!(t.seen.last(), Some(Update::Ask { question, .. }) if question == "press “Send”")
        );
        assert!(t.log().is_empty());
        t.session.answer("local-c3", true).unwrap();
        assert!(t.result().unwrap().is_ok());
    }
}

#[test]
fn out_of_sight_the_focus_is_what_the_agent_made_it() {
    let mut t = Test::started(Mode::Background, screen());
    t.state.borrow_mut().active = Some(WindowId(2));
    assert!(t.line("press return").is_ok());
    assert!(t.line("press tab").is_ok());
    t.send_line("press space", None);
    assert_eq!(t.result(), None, "Tab may have gone anywhere");
    t.session.answer("local-c3", false).unwrap();
    assert_eq!(t.result(), Some(err("not_confirmed")));
    assert!(t.line("click 300 300 left").is_ok());
    assert!(t.line("press return").is_ok(), "in the field again");
}

#[test]
fn held_keys_are_taken_up_again_after_the_question() {
    let mut t = Test::started(Mode::Drive, screen());
    assert!(t.line("hold ctrl").is_ok());
    t.log();
    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None);
    assert!(t.state.borrow().held.is_empty());
    t.session.answer("local-c2", true).unwrap();
    assert_eq!(t.result(), Some(Ok("virtual-input".into())));
    let log = t.log();
    let place = |what: &str| log.iter().position(|l| l.contains(what)).unwrap();
    assert!(place("ctrl down") < place("button down"), "{log:?}");
    assert_eq!(t.state.borrow().held, ["ctrl"]);
}

#[test]
fn the_question_names_the_keys_that_are_held() {
    let question = |t: &Test| match t.seen.last() {
        Some(Update::Ask { question, .. }) => question.clone(),
        other => panic!("{other:?}"),
    };
    let mut t = Test::started(Mode::Drive, screen());
    assert!(t.line("hold shift").is_ok());
    t.send_line("click 250 120 left", None);
    assert_eq!(t.result(), None);
    assert_eq!(question(&t), "press “Send” while holding Shift");

    for (step, asked) in [
        ("press return", "press “Send”"),
        ("press ctrl+return", "press “Send” with Ctrl+Enter"),
        ("press ctrl+space", "press “Send” with Ctrl+Space"),
    ] {
        let mut t = Test::started(Mode::Drive, screen());
        t.state.borrow_mut().focused = Some(Handle("send".into()));
        t.send_line(step, None);
        assert_eq!(t.result(), None);
        assert_eq!(question(&t), asked);
    }

    for (step, asked) in [
        ("press return", "press “Send” with Ctrl+Enter"),
        ("press space", "press “Send” with Ctrl+Space"),
    ] {
        let mut t = Test::started(Mode::Drive, screen());
        t.state.borrow_mut().focused = Some(Handle("send".into()));
        assert!(t.line("hold ctrl").is_ok());
        assert_eq!(brain_asks(&mut t, 1, step), None);
        assert_eq!(question(&t), asked, "the brain asks");

        let mut t = Test::started(Mode::Drive, screen());
        t.state.borrow_mut().focused = Some(Handle("send".into()));
        assert!(t.line("hold ctrl").is_ok());
        t.send_line(step, None);
        assert_eq!(t.result(), None);
        assert_eq!(question(&t), asked, "the app asks");
    }

    let mut t = Test::started(Mode::Drive, screen());
    assert_eq!(brain_asks(&mut t, 1, "press delete (held: shift)"), None);
    assert_eq!(question(&t), "press Delete while holding Shift");
    t.state.borrow_mut().elements[2].name = "Search the web".into();
    t.state.borrow_mut().focused = Some(Handle("body".into()));
    let step = "press return (held: ctrl)";
    assert_eq!(brain_asks(&mut t, 2, step), None, "no plain search");
}

#[test]
fn a_yes_to_a_button_is_no_yes_to_the_field_that_took_the_focus() {
    for mode in [Mode::Background, Mode::Drive] {
        let mut t = Test::started(mode, screen());
        t.state.borrow_mut().focused = Some(Handle("send".into()));
        assert_eq!(brain_asks(&mut t, 1, "press return"), None);
        t.session.answer("k1", true).unwrap();
        t.state.borrow_mut().focused = Some(Handle("body".into()));
        t.log();
        assert_eq!(t.line("press return"), err("stale_target"));
        assert!(t.log().is_empty());
    }
}

#[test]
fn asking_only_at_the_end_does_not_stretch_a_yes_to_another_button() {
    for mode in [Mode::Background, Mode::Drive] {
        let mut t = Test::started(mode, screen());
        assert_eq!(brain_asks(&mut t, 1, "click 600 120 left"), None);
        t.session.allow_all("k1").unwrap();
        t.state.borrow_mut().focused = Some(Handle("send".into()));
        assert_eq!(brain_asks(&mut t, 2, "press return"), None);
        t.session.answer("k2", true).unwrap();
        t.state.borrow_mut().focused = Some(Handle("save".into()));
        t.commands = 1;
        t.log();
        t.send_line("press return", None);
        assert_eq!(t.result(), None, "that yes was for Send");
        assert!(matches!(
            t.seen.last(),
            Some(Update::Ask {
                last_step: true,
                ..
            })
        ));
        assert!(t.log().is_empty());
    }
}

#[test]
fn another_window_with_the_same_address_gets_no_keys() {
    let mut t = Test::started(Mode::Background, screen());
    t.state.borrow_mut().windows[0] = window(1, 30, "Chat", RECT);
    assert_eq!(t.line("type \"hello\""), err("stale_target"));
    assert!(t.log().is_empty());
}

#[test]
fn background_does_not_press_under_a_dialog() {
    let mut t = Test::started(Mode::Background, notes_only());
    let other = window(8, 80, "Chat", RECT);
    t.state.borrow_mut().windows.insert(0, other);
    assert!(t.line("click 40 40 left").is_ok(), "another app in front");
    let dialog = window(9, 10, "Notes", RECT);
    t.state.borrow_mut().windows.insert(0, dialog);
    assert_eq!(t.line("click 40 40 left"), err("stale_target"));
}

fn brain_asks(t: &mut Test, n: u32, summary: &str) -> Option<bool> {
    t.pump();
    t.seen.clear();
    let ask = json!({"confirm_id": format!("k{n}"), "cmd_id": format!("c{n}"), "summary": summary, "countdown_s": 60});
    t.emit("confirm.request", ask);
    let sent = t.pump();
    let reply = sent.iter().find(|(kind, _)| kind == "confirm.reply");
    let asked = t.seen.iter().any(|u| matches!(u, Update::Ask { .. }));
    assert_ne!(reply.is_some(), asked);
    reply.map(|(_, data)| data["approved"] == true)
}

#[test]
fn the_user_is_not_asked_about_a_button_that_does_no_harm() {
    for mode in [Mode::Background, Mode::Drive] {
        let mut t = Test::started(mode, screen());
        t.state.borrow_mut().elements[0].name = "Attach".into();
        assert_eq!(brain_asks(&mut t, 1, "click 150 120 left"), Some(true));
        assert!(t.line("click 150 120 left").is_ok());
        assert_eq!(brain_asks(&mut t, 2, "click 150 120 left"), Some(true));
        t.state.borrow_mut().elements[0].name = "Delete".into();
        t.log();
        t.send_line("click 150 120 left", None);
        assert_eq!(t.result(), None, "it became something else");
        assert!(t.log().is_empty());
    }
    let mut t = Test::started(Mode::Background, screen());
    t.state.borrow_mut().elements[0].name = "OK".into();
    assert_eq!(brain_asks(&mut t, 1, "click 150 120 left"), None);
    assert_eq!(brain_asks(&mut t, 2, "click 600 120 left"), None);
}

#[test]
fn enter_on_a_button_is_asked_about_once_and_by_name() {
    let mut t = Test::started(Mode::Drive, screen());
    t.state.borrow_mut().focused = Some(Handle("send".into()));
    assert_eq!(brain_asks(&mut t, 1, "press return"), None);
    assert!(
        matches!(t.seen.last(), Some(Update::Ask { question, .. }) if question == "press “Send”")
    );
    t.session.answer("k1", true).unwrap();
    assert!(t.line("press return").is_ok());
    t.state.borrow_mut().focused = Some(Handle("body".into()));
    assert_eq!(brain_asks(&mut t, 2, "press return"), None, "may send");
}

#[test]
fn asking_only_at_the_end_still_asks_at_the_end() {
    for mode in [Mode::Background, Mode::Drive] {
        let mut t = Test::started(mode, screen());
        assert_eq!(brain_asks(&mut t, 1, "click 600 120 left"), None);
        assert!(matches!(t.seen.last(), Some(Update::Ask { last_step, .. }) if !last_step));
        t.session.allow_all("an old question").unwrap();
        assert_eq!(brain_asks(&mut t, 2, "click 600 120 left"), None);
        t.session.allow_all("k2").unwrap();
        assert_eq!(brain_asks(&mut t, 3, "click 600 120 left"), Some(true));
        for step in [
            "click 250 120 left",
            "press return",
            "press ctrl+return",
            "press shift+delete",
            r#"type "a\nb""#,
        ] {
            assert_eq!(brain_asks(&mut t, 4, step), None, "{step}");
            assert!(matches!(t.seen.last(), Some(Update::Ask { last_step, .. }) if *last_step));
        }
        t.session.allow_all("k4").unwrap();
        assert_eq!(brain_asks(&mut t, 5, "press return"), None, "each one");

        t.seen.clear();
        t.commands = 9;
        t.send_line("click 250 120 left", None);
        assert_eq!(t.result(), None, "the brain did not ask, but it is Send");
        assert!(matches!(t.seen.last(), Some(Update::Ask { last_step, .. }) if *last_step));
    }
}

#[test]
fn an_announced_step_asks_even_when_the_button_looks_harmless() {
    let mut t = Test::started(Mode::Background, screen());
    t.state.borrow_mut().elements[0].name = "Add guest".into();
    let ask = json!({"confirm_id": "k", "cmd_id": "c1", "summary": "click 150 120 left",
        "purpose": "add Ada to the guest list.", "countdown_s": 60});
    t.emit("confirm.request", ask);
    t.pump();
    let Some(Update::Ask {
        purpose,
        question,
        last_step: true,
        ..
    }) = t.seen.last()
    else {
        panic!("no question");
    };
    assert_eq!(purpose.as_deref(), Some("add Ada to the guest list."));
    assert_eq!(question, "press “Add guest”");
    t.session.answer("k", true).unwrap();
    assert!(t.line("click 150 120 left").is_ok());
}

#[test]
fn enter_in_a_search_field_does_not_ask() {
    let mut t = Test::started(Mode::Drive, screen());
    t.state.borrow_mut().focused = Some(Handle("body".into()));
    assert_eq!(brain_asks(&mut t, 1, "press return"), None);
    t.state.borrow_mut().elements[2].name = "Search the web".into();
    assert_eq!(brain_asks(&mut t, 2, "press return"), Some(true));
}

#[test]
fn a_follow_up_carries_the_conversation() {
    let mut t = Test::new(Mode::Background, screen());
    let before = Exchange {
        user: "add Ada".into(),
        did: "click “Add”".into(),
        noted: "Bob: bob@example.com".into(),
        answer: "Added Ada.".into(),
        ok: true,
    };
    t.session.go_on("and Bob", &[before]).unwrap();
    let sent = t.sent();
    let (_, said) = sent
        .iter()
        .find(|(kind, _)| kind == "input.text.append")
        .unwrap();
    assert_eq!(said["text"], "and Bob");
    assert_eq!(said["conversation"][0]["answer"], "Added Ada.");
    assert_eq!(said["conversation"][0]["noted"], "Bob: bob@example.com");
}

/// Notes and Mail share workspace 1, as tiling squeezes them side by side.
fn crowded(mode: Mode, scope: Scope) -> Test {
    Test::started(mode, scope)
}

fn workspace_of(t: &Test, id: u64) -> i64 {
    let s = t.state.borrow();
    s.windows
        .iter()
        .find(|w| w.id == WindowId(id))
        .unwrap()
        .workspace
}

#[test]
fn drive_shows_another_workspace_or_an_empty_one() {
    let mut t = crowded(Mode::Drive, screen());
    assert_eq!(t.line("workspace 3"), Ok("workspace".into()));
    assert_eq!(t.line("workspace empty"), Ok("workspace".into()));
    assert_eq!(t.log(), ["show workspace 3", "show workspace 2"]);
    assert_eq!(workspace_of(&t, 1), 1, "no window moved");
    assert_eq!(workspace_of(&t, 2), 1, "no window moved");
}

#[test]
fn only_drive_with_the_whole_screen_changes_what_the_user_sees() {
    let mut t = crowded(Mode::Background, screen());
    assert_eq!(t.line("workspace 2"), err("needs_drive"));
    let mut t = crowded(Mode::Drive, notes_only());
    assert_eq!(t.line("workspace 2"), err("off_target_app"));
    let mut t = crowded(Mode::DryRun, screen());
    assert_eq!(t.line("workspace 2"), Ok("dry-run".into()));
    assert_eq!(t.line("movetoworkspace empty"), Ok("dry-run".into()));
    let mut t = crowded(Mode::Guide, screen());
    assert_eq!(t.line("workspace 2"), err("mode_unavailable"));
    assert_eq!(t.line("movetoworkspace empty"), err("mode_unavailable"));
    assert!(t.log().is_empty());
}

#[test]
fn background_gives_the_window_a_workspace_of_its_own_behind_the_users_back() {
    let mut t = crowded(Mode::Background, screen());
    assert_eq!(t.line("movetoworkspace empty"), Ok("workspace".into()));
    assert_eq!(t.log(), ["move Notes to workspace 2 quietly"]);
    assert_eq!(workspace_of(&t, 2), 1, "Mail stays where it was");
    assert_eq!(
        t.state.borrow().shown,
        0,
        "the user's screen did not change"
    );
    std::thread::sleep(330 * MS);
    t.pump();
    assert_eq!(t.state.borrow().captures.last().unwrap(), "windows [1]");
    assert_eq!(t.line("type \"hi\""), Ok("window-keys".into()));
    assert_eq!(t.log(), ["type \"hi\" in Notes"]);

    assert_eq!(
        t.line("movetoworkspace empty"),
        Ok("workspace".into()),
        "it has one already"
    );
    assert!(t.log().is_empty());
}

#[test]
fn drive_follows_the_window_it_moves() {
    let mut t = crowded(Mode::Drive, screen());
    assert_eq!(t.line("movetoworkspace empty"), Ok("workspace".into()));
    assert_eq!(t.log(), ["move Notes to workspace 2", "show workspace 2"]);
    assert_eq!(workspace_of(&t, 2), 1);
}

#[test]
fn joining_the_users_windows_asks_first() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().windows[1].workspace = 4;
    t.send_line("movetoworkspace 4", None);
    assert_eq!(t.result(), None);
    assert!(matches!(
        t.seen.last(),
        Some(Update::Ask { question, last_step: false, .. })
            if question == "move Notes to workspace 4, where Mail already is"
    ));
    t.session.answer("local-c1", false).unwrap();
    assert_eq!(t.result(), Some(err("not_confirmed")));
    assert_eq!(workspace_of(&t, 1), 1);

    t.send_line("movetoworkspace 4", None);
    assert_eq!(t.result(), None);
    t.session.answer("local-c2", true).unwrap();
    assert_eq!(t.result(), Some(Ok("workspace".into())));
    assert_eq!(t.log(), ["move Notes to workspace 4 quietly"]);
}

#[test]
fn a_yes_to_join_one_set_of_windows_is_not_a_yes_to_join_another() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().windows[1].workspace = 4;
    t.send_line("movetoworkspace 4", None);
    assert_eq!(t.result(), None);
    let mut files = window(3, 30, "Files", RECT);
    files.workspace = 4;
    t.state.borrow_mut().windows.push(files);
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), None, "asks again");
    assert!(matches!(
        t.seen.last(),
        Some(Update::Ask { question, .. })
            if question == "move Notes to workspace 4, where Mail, Files already are"
    ));
    assert!(t.log().is_empty());
}

#[test]
fn with_confirmations_off_it_joins_without_asking() {
    let mut t = Test::with(Config {
        client: "test".into(),
        mode: Mode::Background,
        scope: screen(),
        drive_consent: true,
        confirmations: false,
    });
    t.session.ask("do it").unwrap();
    t.pump();
    t.state.borrow_mut().windows[1].workspace = 4;
    assert_eq!(t.line("movetoworkspace 4"), Ok("workspace".into()));
}

fn workspaces_said(sent: &[(String, Value)]) -> Vec<String> {
    sent.iter()
        .filter(|(k, _)| k == "client.state")
        .map(|(_, d)| d["workspaces"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn one_app_only_moves_that_app_and_hears_nothing_of_the_others() {
    let mut t = Test::new(Mode::Background, notes_only());
    t.session.ask("do it").unwrap();
    let first = workspaces_said(&t.sent());
    assert_eq!(first, ["Notes shares workspace 1 with 1 other window"]);
    t.send_line("movetoworkspace empty", None);
    let after = workspaces_said(&t.pump());
    assert_eq!(after, ["Notes has workspace 2 to itself"]);
    assert_eq!(t.log(), ["move Notes to workspace 2 quietly"]);
    assert_eq!(workspace_of(&t, 2), 1, "Mail is not this app's");
}

#[test]
fn the_whole_screen_tells_the_brain_which_apps_are_on_which_workspace() {
    let mut t = Test::new(Mode::Background, screen());
    t.state.borrow_mut().windows[1].title = "Bank statement".into();
    t.session.ask("do it").unwrap();
    assert_eq!(workspaces_said(&t.sent()), ["1 (shown): Notes, Mail"]);
}

#[test]
fn ask_only_at_the_end_still_asks_when_the_windows_there_changed() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().windows[1].workspace = 4;
    t.send_line("movetoworkspace 4", None);
    assert_eq!(t.result(), None);
    let mut files = window(3, 30, "Files", RECT);
    files.workspace = 4;
    t.state.borrow_mut().windows.push(files);
    t.session.allow_all("local-c1").unwrap();
    assert_eq!(t.result(), None, "asks again");
    assert!(t.log().is_empty());

    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), Some(Ok("workspace".into())));
    t.state.borrow_mut().windows[0].workspace = 1;
    assert_eq!(
        t.line("movetoworkspace 4"),
        Ok("workspace".into()),
        "the rest of the task does not ask"
    );
}

#[test]
fn drive_never_moves_the_window_in_front_on_a_screen_the_model_does_not_see() {
    let mut t = crowded(Mode::Drive, screen());
    let mut files = window(3, 30, "Files", RECT);
    (files.display, files.workspace) = (1, 5);
    {
        let mut s = t.state.borrow_mut();
        s.windows.push(files);
        s.active = Some(WindowId(3));
    }
    let _ = t.line("movetoworkspace empty");
    assert_eq!(workspace_of(&t, 3), 5, "Files stays on the other screen");
    assert!(!t.log().iter().any(|l| l.contains("Files")));
}

#[test]
fn drive_never_moves_a_window_on_another_screen_even_one_it_started_with() {
    let mut t = Test::new(Mode::Drive, screen());
    let mut files = window(3, 30, "Files", RECT);
    (files.display, files.workspace) = (1, 5);
    {
        let mut s = t.state.borrow_mut();
        s.windows.push(files);
        s.active = Some(WindowId(3));
    }
    t.session.ask("do it").unwrap();
    t.emit(
        "task.updated",
        json!({"task_id": 1, "state": "active", "title": "do it"}),
    );
    t.pump();
    assert_eq!(t.line("movetoworkspace 7"), err("no_window"));
    assert_eq!(workspace_of(&t, 3), 5);
    assert!(t.log().is_empty());
}

#[test]
fn a_grouped_window_alone_on_its_workspace_is_not_called_moved() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().windows[1].workspace = 4;
    t.state.borrow_mut().grouped = vec![(WindowId(1), 1)];
    assert_eq!(t.line("movetoworkspace empty"), err("grouped_window"));
    assert!(t.log().is_empty());
}

#[test]
fn a_window_in_a_group_stays_with_its_group() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().grouped = vec![(WindowId(1), 1)];
    assert_eq!(t.line("movetoworkspace empty"), err("grouped_window"));
    t.state.borrow_mut().windows[1].workspace = 4;
    assert_eq!(t.line("movetoworkspace 4"), err("grouped_window"));
    assert!(
        !t.seen.iter().any(|u| matches!(u, Update::Ask { .. })),
        "nothing to ask about"
    );
    assert!(t.log().is_empty());
}

#[test]
fn a_desktop_that_does_not_say_where_windows_are_moves_nothing() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().windows[1].workspace = 4;
    t.state.borrow_mut().layout_unknown = true;
    assert_eq!(t.line("movetoworkspace 4"), err("stale_target"));
    assert_eq!(t.line("movetoworkspace empty"), err("stale_target"));
    assert!(t.log().is_empty());
    assert_eq!(workspace_of(&t, 1), 1);
}

#[test]
fn a_yes_to_join_one_mail_window_is_not_a_yes_to_join_another() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().windows[1].workspace = 4;
    t.send_line("movetoworkspace 4", None);
    assert_eq!(t.result(), None);
    let mut other = window(4, 21, "Mail", RECT);
    other.workspace = 4;
    t.state.borrow_mut().windows[1] = other;
    t.session.answer("local-c1", true).unwrap();
    assert_eq!(t.result(), None, "asks again");
    assert!(t.log().is_empty());
}

#[test]
fn a_workspace_that_opens_on_another_screen_gives_the_window_back() {
    let mut t = crowded(Mode::Background, screen());
    t.state.borrow_mut().new_workspaces_on = Some(1);
    assert_eq!(t.line("movetoworkspace empty"), err("off_target_display"));
    assert_eq!(
        t.log(),
        [
            "move Notes to workspace 2 quietly",
            "move Notes to workspace 1 quietly"
        ]
    );
    assert_eq!(workspace_of(&t, 1), 1);
    assert_eq!(t.state.borrow().windows[0].display, 0);
}

#[test]
fn one_app_moves_the_window_it_has_left_when_the_one_worked_in_closes() {
    let mut t = crowded(Mode::Background, notes_only());
    {
        let mut s = t.state.borrow_mut();
        s.windows[0] = window(3, 10, "Notes", RECT);
        s.active = None;
    }
    assert_eq!(t.line("movetoworkspace empty"), Ok("workspace".into()));
    assert_eq!(t.log(), ["move Notes to workspace 2 quietly"]);
    assert_eq!(workspace_of(&t, 3), 2);
    assert_eq!(workspace_of(&t, 2), 1, "Mail is not this app's");
}

#[test]
fn background_never_moves_a_window_showing_on_another_screen() {
    let mut t = Test::new(Mode::Background, screen());
    let mut files = window(3, 30, "Files", RECT);
    (files.display, files.workspace) = (1, 5);
    {
        let mut s = t.state.borrow_mut();
        s.windows.push(files);
        s.active = Some(WindowId(3));
    }
    t.session.ask("do it").unwrap();
    t.emit(
        "task.updated",
        json!({"task_id": 1, "state": "active", "title": "do it"}),
    );
    t.pump();
    assert_eq!(t.line("movetoworkspace 7"), err("no_window"));
    assert_eq!(workspace_of(&t, 3), 5);
    assert!(t.log().is_empty());
}

#[test]
fn drive_shows_the_window_that_already_has_a_workspace_of_its_own() {
    let mut t = crowded(Mode::Drive, screen());
    t.state.borrow_mut().windows[1].workspace = 4;
    assert_eq!(t.line("workspace 3"), Ok("workspace".into()));
    assert_eq!(t.line("movetoworkspace empty"), Ok("workspace".into()));
    assert_eq!(t.log(), ["show workspace 3", "show workspace 1"]);
    assert_eq!(workspace_of(&t, 1), 1, "nothing moved");
}

#[test]
fn a_window_put_back_never_joins_another_program_that_took_an_old_address() {
    let mut t = crowded(Mode::Background, screen());
    {
        let mut s = t.state.borrow_mut();
        s.new_workspaces_on = Some(1);
        s.after_move = Some(window(2, 99, "Files", RECT));
    }
    assert_eq!(t.line("movetoworkspace empty"), err("off_target_display"));
    assert_eq!(t.log(), ["move Notes to workspace 2 quietly"]);
    assert_eq!(
        workspace_of(&t, 1),
        2,
        "left where it landed, not beside Files"
    );
}

#[test]
fn focused_window_scope_excludes_sibling_windows_in_one_browser_process() {
    let scope = Scope::Window {
        process: APP,
        id: WindowId(1),
        name: "Notes".into(),
    };
    let mut t = Test::new(Mode::Drive, scope.clone());
    let other = window(3, 10, "Notes", Rect { x: 725.0, ..RECT });
    assert!(!scope.allows(&other));
    t.state.borrow_mut().windows.push(other);
    t.session.ask("open a new tab").unwrap();
    assert_eq!(t.state.borrow().captures, ["windows [1]"]);
    t.sent();
    assert_eq!(t.line("press ctrl+t"), Ok("virtual-input".into()));
    t.state.borrow_mut().active = Some(WindowId(3));
    assert_eq!(t.line("press ctrl+t"), err("off_target_window"));
}

#[test]
fn losing_the_bound_window_does_not_fall_back_to_another_or_the_screen() {
    let scope = Scope::Window {
        process: APP,
        id: WindowId(99),
        name: "Notes".into(),
    };
    let mut t = Test::new(Mode::Drive, scope);
    assert!(t.session.ask("read").is_err());
    assert!(t.state.borrow().captures.is_empty());
}
