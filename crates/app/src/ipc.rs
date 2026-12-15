//! `freefall toggle`, `freefall ask ...` and the rest talk to the running app
//! over a socket only this user can open: one JSON line in, JSON lines back.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use freefall_core::protocol::Mode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum Call {
    Show,
    Toggle,
    Stop,
    Quit,
    Ask {
        text: String,
        mode: Option<Mode>,
        app: Option<String>,
        model: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reply {
    Line { text: String },
    Done { ok: bool, text: String },
}

pub fn socket_path() -> Result<PathBuf, String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    Ok(PathBuf::from(dir).join("freefall/app.sock"))
}

/// Sends `call` to the running app. None when no app is running.
pub fn call(call: &Call) -> Option<impl Iterator<Item = Reply> + use<>> {
    let mut stream = UnixStream::connect(socket_path().ok()?).ok()?;
    let mut line = serde_json::to_string(call).ok()?;
    line.push('\n');
    stream.write_all(line.as_bytes()).ok()?;
    let lines = BufReader::new(stream).lines().map_while(Result::ok);
    Some(lines.filter_map(|l| serde_json::from_str(&l).ok()))
}

pub type Answer = std::sync::mpsc::Sender<Reply>;

/// `handle` runs on this listener's threads. Whatever it keeps of the sender
/// decides how long the caller waits. `gone` runs when a caller hangs up
/// before its answer was complete.
pub fn listen(
    handle: impl Fn(Call, Answer) + Send + Sync + 'static,
    gone: impl Fn() + Send + Sync + 'static,
) -> Result<(), String> {
    let path = socket_path()?;
    let failed = |e: std::io::Error| format!("cannot listen on {}: {e}", path.display());
    let dir = path.parent().expect("a folder");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(failed)?;
    std::fs::remove_file(&path).ok();
    let listener = UnixListener::bind(&path).map_err(failed)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(failed)?;
    let shared = std::sync::Arc::new((handle, gone));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut line = String::new();
                let Ok(reading) = stream.try_clone() else {
                    return;
                };
                if BufReader::new(reading).read_line(&mut line).is_err() {
                    return;
                }
                let Ok(call) = serde_json::from_str(&line) else {
                    return;
                };
                let (tx, rx) = channel();
                (shared.0)(call, tx);
                if !relay(stream, rx) {
                    (shared.1)();
                }
            });
        }
    });
    Ok(())
}

fn relay(mut stream: UnixStream, replies: Receiver<Reply>) -> bool {
    for reply in replies {
        let Ok(mut line) = serde_json::to_string(&reply) else {
            continue;
        };
        line.push('\n');
        if stream.write_all(line.as_bytes()).is_err() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_survive_the_socket() {
        let ask = Call::Ask {
            text: "a\nb".into(),
            mode: Some(Mode::DryRun),
            app: None,
            model: None,
        };
        let line = serde_json::to_string(&ask).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Call>(&line).unwrap(), ask);
        assert_eq!(
            serde_json::from_str::<Call>(r#"{"do":"stop"}"#).unwrap(),
            Call::Stop
        );
    }
}
