//! `freefall doctor`: what works on this computer and what to do about the rest.

use std::process::Command;
use std::time::Duration;

use freefall_core::abort::Abort;
use freefall_core::desktop::Desktop;
use serde_json::Value;

use crate::brain;
use crate::linux::access::Access;
use crate::linux::desktop::Linux;
use crate::linux::hypr::Hypr;
use crate::linux::monitor::{Monitor, Presses};
use crate::linux::wayland::Wayland;

struct Check {
    name: &'static str,
    /// Err: what is wrong and how to put it right.
    result: Result<String, String>,
    needed: bool,
}

fn yes(ok: bool, good: &str, bad: &str) -> Result<String, String> {
    if ok { Ok(good.into()) } else { Err(bad.into()) }
}

fn desktop() -> Vec<Check> {
    let hypr = Hypr::connect();
    let lua = hypr.and_then(|h| {
        yes(
            h.uses_lua(),
            "0.56 or newer, Lua",
            "needs 0.56 or newer with a Lua configuration",
        )
    });
    let wayland = Wayland::connect();
    let (windows, drive) = match &wayland {
        Ok(w) => (
            yes(
                w.can_capture_windows(),
                "ok",
                "this compositor cannot picture single windows",
            ),
            yes(
                w.can_drive(),
                "ok",
                "this compositor has no virtual mouse or keyboard, so Drive mode is off",
            ),
        ),
        Err(e) => (Err(e.clone()), Err(e.clone())),
    };
    let hides = std::env::var_os("NO_AT_BRIDGE").is_some_and(|v| v == "1");
    let names = yes(
        !hides,
        "ok",
        "NO_AT_BRIDGE=1 is set: GTK 3 apps started with it hide their buttons from Freefall",
    );
    let input = yes(
        Monitor::watch(Abort::default(), Presses::default()).works(),
        "ok",
        "add yourself to the \"input\" group and log in again: sudo usermod -aG input $USER",
    );
    vec![
        Check {
            name: "Hyprland",
            result: lua,
            needed: true,
        },
        Check {
            name: "Pictures of the screen",
            result: wayland.map(|_| "ok".into()),
            needed: true,
        },
        Check {
            name: "Pictures of one app",
            result: windows,
            needed: false,
        },
        Check {
            name: "Mouse and keyboard for Drive",
            result: drive,
            needed: false,
        },
        Check {
            name: "Reading buttons and fields",
            result: Access::connect(Abort::default()).map(|_| "ok".into()),
            needed: false,
        },
        Check {
            name: "Buttons of GTK 3 apps",
            result: names,
            needed: false,
        },
        Check {
            name: "Esc twice to stop",
            result: input,
            needed: true,
        },
    ]
}

/// Open apps that share no buttons at all, with what helps.
fn silent_apps() -> Check {
    let name = "Open apps";
    let Ok(mut desktop) = Linux::connect(Abort::default()) else {
        return Check {
            name,
            result: Err("cannot look at them".into()),
            needed: false,
        };
    };
    // Qt apps start sharing only now that somebody asks.
    std::thread::sleep(Duration::from_millis(1500));
    let mut silent: Vec<String> = Vec::new();
    for window in desktop.windows() {
        let shares = desktop.elements(&window).is_ok_and(|all| !all.is_empty());
        if !shares && !silent.contains(&window.app) {
            silent.push(window.app);
        }
    }
    let advice = "hide their buttons, so Background mode can only use their keyboard shortcuts. \
                  Firefox: start it again while Freefall runs. Chrome, VS Code and other Electron apps: \
                  start them with --force-renderer-accessibility. Terminals are fine as they are.";
    let result = if silent.is_empty() {
        Ok("ok".into())
    } else {
        Err(format!("{} {advice}", silent.join(", ")))
    };
    Check {
        name,
        result,
        needed: false,
    }
}

fn accounts() -> Vec<Check> {
    let report = brain::program().and_then(|program| {
        let out = Command::new(program)
            .args(["doctor", "--json"])
            .output()
            .map_err(|e| format!("cannot run it: {e}"))?;
        serde_json::from_slice::<Value>(&out.stdout).map_err(|_| {
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("no answer")
                .to_string()
        })
    });
    let report = match report {
        Ok(report) => report,
        Err(e) => {
            return vec![Check {
                name: "Brain",
                result: Err(e),
                needed: true,
            }];
        }
    };
    let mut checks = vec![Check {
        name: "Brain",
        result: Ok(report["version"].as_str().unwrap_or("installed").into()),
        needed: true,
    }];
    for account in report["accounts"].as_array().into_iter().flatten() {
        let text = |key: &str| account[key].as_str().unwrap_or_default().to_string();
        let name = if account["name"] == "codex" {
            "Codex sign-in"
        } else {
            "Claude Code sign-in"
        };
        let result = if account["ok"] == true {
            Ok(text("status"))
        } else {
            Err(format!("{} {}", text("status"), text("hint")))
        };
        checks.push(Check {
            name,
            result,
            needed: false,
        });
    }
    checks
}

/// True when Freefall can work.
pub fn run() -> bool {
    let checks: Vec<Check> = desktop()
        .into_iter()
        .chain([silent_apps()])
        .chain(accounts())
        .collect();
    for check in &checks {
        match &check.result {
            Ok(text) => println!("  ok    {}: {text}", check.name),
            Err(text) if check.needed => println!("  NO    {}: {}", check.name, text.trim()),
            Err(text) => println!("  --    {}: {}", check.name, text.trim()),
        }
    }
    checks.iter().all(|c| !c.needed || c.result.is_ok())
}
