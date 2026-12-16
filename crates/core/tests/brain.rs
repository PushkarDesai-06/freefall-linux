//! The app's session against the real Python brain with its scripted model.
//! Needs `brain/.venv` (see the README); without it the test says so and passes.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use freefall_core::abort::{Abort, StopReason};
use freefall_core::desktop::{Process, Rect, WindowId};
use freefall_core::fakes::{FakeDesktop, element, window};
use freefall_core::privacy::Scope;
use freefall_core::protocol::Mode;
use freefall_core::session::{Config, Session, Update};
use freefall_core::transport::WsTransport;

const TOKEN: &str = "test-token";
const SOON: Duration = Duration::from_secs(5);

const SCRIPT: &str = "click 640 360\ntype \"hello\"\ndone \"all done\"\n";

struct Brain {
    child: Child,
    port: u16,
}

impl Drop for Brain {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

fn brain() -> Option<Brain> {
    let exe =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../brain/.venv/bin/freefall-brain");
    if !exe.is_file() {
        eprintln!("skipped: {} is not installed", exe.display());
        return None;
    }
    let script = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("script.txt");
    std::fs::write(&script, SCRIPT).unwrap();
    let mut child = Command::new(exe)
        .env("FREEFALL_FAKE_SCRIPT_FILE", script)
        .args([
            "serve",
            "--provider",
            "fake:test",
            "--port",
            "0",
            "--exit-with-app",
        ])
        .env("FREEFALL_BRAIN_TOKEN", TOKEN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
    Some(Brain {
        child,
        port: ready["port"].as_u64().unwrap() as u16,
    })
}

fn connect(brain: &Brain, mode: Mode) -> (Session<WsTransport, FakeDesktop>, FakeDesktop, Abort) {
    let desktop = FakeDesktop::default();
    {
        let mut s = desktop.state.borrow_mut();
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 1280.0,
            h: 800.0,
        };
        s.windows = vec![window(1, 10, "Notes", rect)];
        s.active = Some(WindowId(1));
        s.elements = vec![element(
            "go",
            "button",
            "Go",
            Rect {
                x: 560.0,
                y: 300.0,
                w: 160.0,
                h: 120.0,
            },
        )];
    }
    let abort = desktop.abort.clone();
    let transport = WsTransport::connect(brain.port, TOKEN, SOON).unwrap();
    let scope = Scope::App {
        process: Process {
            pid: 10,
            started: 1,
        },
        name: "Notes".into(),
    };
    let cfg = Config {
        client: "freefall-linux/test".into(),
        mode,
        scope,
        drive_consent: false,
        confirmations: true,
    };
    (
        Session::open(cfg, transport, desktop.clone(), abort.clone(), SOON).unwrap(),
        desktop,
        abort,
    )
}

fn until_finished(s: &mut Session<WsTransport, FakeDesktop>) -> Vec<Update> {
    let end = Instant::now() + Duration::from_secs(40);
    let mut seen = vec![];
    while s.running() {
        assert!(Instant::now() < end, "still running: {seen:?}");
        s.step(Duration::from_millis(10)).unwrap();
        seen.extend(s.take_updates());
    }
    seen
}

#[test]
fn a_scripted_task_runs_end_to_end() {
    let Some(brain) = brain() else { return };
    assert!(
        WsTransport::connect(brain.port, "wrong", SOON).is_ok_and(|mut t| {
            use freefall_core::transport::{Incoming, Transport};
            matches!(t.recv(SOON), Ok(Some(Incoming::Closed(why))) if why == "not authorized")
        })
    );

    let (mut s, desktop, abort) = connect(&brain, Mode::Background);
    s.ask("show me").unwrap();
    let seen = until_finished(&mut s);
    let steps = seen
        .iter()
        .filter(|u| matches!(u, Update::Step { .. }))
        .count();
    assert!(steps > 0, "{seen:?}");
    assert!(
        desktop
            .state
            .borrow()
            .log
            .iter()
            .any(|l| l.contains("Notes")),
        "{:?}",
        desktop.state.borrow().log
    );

    s.ask("scroll down 2").unwrap();
    let seen = until_finished(&mut s);
    assert!(
        matches!(
            seen.last(),
            Some(Update::Finished { ok: true, .. }) | Some(Update::Status(_))
        ),
        "{seen:?}"
    );
    assert!(
        desktop
            .state
            .borrow()
            .log
            .last()
            .unwrap()
            .starts_with("keys pagedown")
    );

    for _ in 0..3 {
        s.ask("show me").unwrap();
        s.step(Duration::from_millis(5)).unwrap();
        abort.trip(StopReason::Escape);
        let seen = until_finished(&mut s);
        assert!(
            seen.contains(&Update::Finished {
                ok: false,
                summary: "Stopped".into()
            }),
            "{seen:?}"
        );
    }
    s.ask("scroll up").unwrap();
    until_finished(&mut s);
    assert!(
        desktop
            .state
            .borrow()
            .log
            .last()
            .unwrap()
            .starts_with("keys pageup")
    );
}
