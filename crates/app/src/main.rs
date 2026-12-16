use std::fs::File;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use freefall::ipc::{self, Call, Delivery, Reply};
use freefall::settings::Settings;
use freefall::{brain, doctor, ui, worker};
use freefall_core::protocol::Mode;

const HELP: &str = "\
Freefall: ask for something and it works your apps.

  freefall                  start it, or show its panel
  freefall toggle           show or hide the panel (bind this to a key)
  freefall ask TEXT         ask from a terminal and follow along
      --mode MODE           background, drive, guide or dry-run
      --app NAME            let it see and use only this app
      --model SPEC          codex:, claude-code:sonnet, ...
  freefall new              start a new chat: forget what was said so far
  freefall stop             stop what it is doing
  freefall quit             close it
  freefall doctor           check what works on this computer
      --try SPEC            also ask a model one real question";

const NOT_RUNNING: &str = "Freefall is not running. Start it with: freefall";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        [] => open(Call::Show, true),
        ["toggle"] => open(Call::Toggle, true),
        ["--hidden"] => open(Call::Show, false),
        ["stop"] => tell(Call::Stop),
        ["quit"] => tell(Call::Quit),
        ["new"] => tell(Call::New),
        ["ask", ref rest @ ..] => match parse_ask(rest) {
            Ok(call) => ask(call),
            Err(e) => fail(&e),
        },
        ["doctor"] => {
            if doctor::run() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        ["doctor", "--try", model] => match brain::program() {
            Ok(program) => match Command::new(program)
                .args(["doctor", "--try", model])
                .status()
            {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                _ => ExitCode::FAILURE,
            },
            Err(e) => fail(&e),
        },
        ["help" | "-h" | "--help"] => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        ["--version"] => {
            println!("freefall {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => fail(HELP),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("{message}");
    ExitCode::FAILURE
}

fn parse_mode(name: &str) -> Result<Mode, String> {
    serde_json::from_value(name.into()).map_err(|_| format!("no such mode: {name}"))
}

fn parse_ask(args: &[&str]) -> Result<Call, String> {
    let (mut words, mut mode, mut app, mut model) = (Vec::new(), None, None, None);
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        let mut value = || {
            args.next()
                .map(|v| v.to_string())
                .ok_or(format!("{arg} needs a value"))
        };
        match arg {
            "--mode" => mode = Some(parse_mode(&value()?)?),
            "--app" => app = Some(value()?),
            "--model" => model = Some(value()?),
            _ => words.push(arg),
        }
    }
    let text = words.join(" ").trim().to_string();
    if text.is_empty() {
        Err("ask for what?".into())
    } else {
        Ok(Call::Ask {
            text,
            mode,
            app,
            model,
        })
    }
}

/// Passes `call` to the running app.
fn tell(call: Call) -> ExitCode {
    match ipc::deliver(&call, ipc::PATIENCE) {
        Delivery::Done => ExitCode::SUCCESS,
        Delivery::NotRunning => fail(NOT_RUNNING),
        Delivery::NoAnswer => fail("Freefall is running but does not answer"),
    }
}

fn ask(call: Call) -> ExitCode {
    let Some(replies) = ipc::call(&call) else {
        return fail(NOT_RUNNING);
    };
    let mut last = String::new();
    for reply in replies {
        match reply {
            Reply::Line { text } => {
                println!("{text}");
                last = text;
            }
            Reply::Done { ok, text } => {
                if text != last {
                    println!("{text}");
                }
                return if ok {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
        }
    }
    fail("Freefall did not do it")
}

/// The lock of the running app, or None when one runs and got the call.
fn take_over(call: &Call) -> Result<Option<File>, String> {
    // One that is just starting or closing has no socket for a moment.
    let end = Instant::now() + ipc::PATIENCE;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match ipc::deliver(call, left.max(Duration::from_millis(1))) {
            Delivery::Done => return Ok(None),
            Delivery::NoAnswer => return Err("Freefall is running but does not answer".into()),
            Delivery::NotRunning => {}
        }
        if let Some(lock) = ipc::only_one()? {
            return Ok(Some(lock));
        }
        if Instant::now() > end {
            return Err("Freefall is running but does not answer".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Starts the app, unless it runs already.
fn open(call: Call, show: bool) -> ExitCode {
    let _only_one = match take_over(&call) {
        Ok(Some(lock)) => lock,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => return fail(&e),
    };
    // Layer windows exist on Wayland only.
    gtk::gdk::set_allowed_backends("wayland");
    if gtk::init().is_err() {
        return fail("Freefall needs a Wayland desktop");
    }
    if !gtk_layer_shell::is_supported() {
        return fail("this desktop has no layer-shell support");
    }
    let (handle, thread) = worker::start(|event| ui::on_ui(move |ui| ui.event(event)));
    let ui = ui::Ui::build(handle.clone(), Settings::load());
    let on_call = handle.clone();
    let listening = ipc::listen(
        move |call, answer| {
            if call == Call::Stop {
                on_call.stop();
            }
            ui::on_ui(move |ui| ui.call(call, answer));
        },
        |caller| ui::on_ui(move |ui| ui.hung_up(caller)),
    );
    if let Err(e) = listening {
        return fail(&e);
    }
    ui.warm();
    if show {
        ui.show();
    }
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        gtk::glib::unix_signal_add_local(signal, || {
            gtk::main_quit();
            gtk::glib::ControlFlow::Break
        });
    }
    gtk::main();
    if let Ok(path) = ipc::socket_path() {
        std::fs::remove_file(path).ok();
    }
    handle.stop();
    handle.send(worker::Request::Quit);
    thread.join().ok();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_takes_options_anywhere() {
        let call =
            parse_ask(&["--mode", "dry-run", "open", "my", "notes", "--app", "Notes"]).unwrap();
        let want = Call::Ask {
            text: "open my notes".into(),
            mode: Some(Mode::DryRun),
            app: Some("Notes".into()),
            model: None,
        };
        assert_eq!(call, want);
        assert!(parse_ask(&["--mode", "fast", "x"]).is_err());
        assert!(parse_ask(&["--app"]).is_err());
        assert!(parse_ask(&[]).is_err());
    }
}
