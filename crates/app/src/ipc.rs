//! `freefall toggle`, `freefall ask ...` and the rest talk to the running app
//! over a socket only this user can open: one JSON line in, JSON lines back.

use std::fs::{File, TryLockError};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use freefall_core::protocol::Mode;
use serde::{Deserialize, Serialize};

/// For the app to answer.
pub const PATIENCE: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum Call {
    Show,
    Toggle,
    Stop,
    Quit,
    New,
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

#[derive(Debug, PartialEq)]
pub enum Delivery {
    Done,
    NotRunning,
    /// It took the call but has not handled it.
    NoAnswer,
}

/// Sends a call that is answered with a plain "done", and waits for that. An
/// app that hangs up without it is just closing.
pub fn deliver(call: &Call, patience: Duration) -> Delivery {
    let send = || {
        let mut stream = UnixStream::connect(socket_path().ok()?).ok()?;
        stream.set_read_timeout(Some(patience)).ok()?;
        stream.set_write_timeout(Some(patience)).ok()?;
        let line = serde_json::to_string(call).ok()? + "\n";
        stream.write_all(line.as_bytes()).ok()?;
        Some(stream)
    };
    let Some(mut stream) = send() else {
        return Delivery::NotRunning;
    };
    let mut rest = Vec::new();
    match stream.read_to_end(&mut rest) {
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Delivery::NoAnswer
        }
        _ if rest.is_empty() => Delivery::NotRunning,
        _ => Delivery::Done,
    }
}

/// Where the answer to one call goes. The caller waits until it is dropped.
pub struct Answer {
    pub caller: u64,
    replies: Sender<Reply>,
}

impl Answer {
    pub fn send(&self, reply: Reply) {
        self.replies.send(reply).ok();
    }
}

fn folder() -> Result<PathBuf, String> {
    let path = socket_path()?;
    let dir = path.parent().expect("a folder").to_path_buf();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// The right to be the running app, for as long as the file is open.
/// None while another one has it.
pub fn only_one() -> Result<Option<File>, String> {
    let path = folder()?.join("app.lock");
    let failed = |e: std::io::Error| format!("cannot lock {}: {e}", path.display());
    let file = File::create(&path).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(failed(e)),
    }
}

/// `handle` runs on this listener's threads. `gone` runs with the caller's
/// number once it hangs up, also after a complete answer. Call this only with
/// the lock of `only_one`.
pub fn listen(
    handle: impl Fn(Call, Answer) + Send + Sync + 'static,
    gone: impl Fn(u64) + Send + Sync + 'static,
) -> Result<(), String> {
    folder()?;
    let path = socket_path()?;
    let failed = |e: std::io::Error| format!("cannot listen on {}: {e}", path.display());
    std::fs::remove_file(&path).ok();
    let listener = UnixListener::bind(&path).map_err(failed)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(failed)?;
    let shared = std::sync::Arc::new((handle, gone));
    let callers = AtomicU64::new(1);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let shared = shared.clone();
            let caller = callers.fetch_add(1, Ordering::Relaxed);
            std::thread::spawn(move || {
                let Ok(writing) = stream.try_clone() else {
                    return;
                };
                let mut reading = BufReader::new(stream);
                let mut line = String::new();
                if reading.read_line(&mut line).is_err() {
                    return;
                }
                let Ok(call) = serde_json::from_str(&line) else {
                    return;
                };
                let (replies, rx) = channel();
                std::thread::spawn(move || relay(writing, rx));
                (shared.0)(call, Answer { caller, replies });
                let mut rest = [0; 64];
                while matches!(reading.read(&mut rest), Ok(n) if n > 0) {}
                (shared.1)(caller);
            });
        }
    });
    Ok(())
}

fn relay(mut stream: UnixStream, replies: Receiver<Reply>) {
    for reply in replies {
        let Ok(mut line) = serde_json::to_string(&reply) else {
            continue;
        };
        line.push('\n');
        if stream.write_all(line.as_bytes()).is_err() {
            break;
        }
    }
    // The other half is still being read, so closing takes a shutdown.
    stream.shutdown(Shutdown::Both).ok();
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
