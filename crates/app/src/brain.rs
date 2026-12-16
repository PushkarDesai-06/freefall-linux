//! The Python brain as a child process. It stops when this end of its stdin
//! closes, so it never outlives the app.

use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use freefall_core::abort::{Abort, INTERRUPTED, StopReason};
use freefall_core::transport::WsTransport;
use serde::Deserialize;
use serde_json::Value;

use crate::settings;

const START_LIMIT: Duration = Duration::from_secs(30);

#[derive(Debug, Deserialize)]
pub struct CodexModels {
    /// What `codex:` stands for.
    pub default: Option<String>,
    /// Fast mode is on in the user's Codex settings.
    pub fast: bool,
    pub models: Vec<CodexModel>,
}

#[derive(Debug, Deserialize)]
pub struct CodexModel {
    pub id: String,
    pub name: String,
    pub about: String,
    /// It has a fast mode.
    pub fast: bool,
}

pub struct Brain {
    pub model: String,
    /// None: as in the user's Codex settings.
    pub fast: Option<bool>,
    /// None for a brain the user started (`FREEFALL_BRAIN_PORT`).
    child: Option<Child>,
    port: u16,
    token: String,
    /// Set when it is meant to stop.
    dismissed: Arc<AtomicBool>,
}

/// A brain the user started, to work on the brain itself.
pub fn own_port() -> Option<u16> {
    std::env::var("FREEFALL_BRAIN_PORT").ok()?.parse().ok()
}

/// Where pictures go with this model: the address, and whether it is the
/// company's own.
pub fn recipient(model: &str) -> Option<(String, bool)> {
    let asked = Command::new(program().ok()?)
        .args(["recipient", "--provider", model])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let answer: Value = serde_json::from_slice(&asked.stdout).ok()?;
    Some((answer["url"].as_str()?.into(), answer["usual"].as_bool()?))
}

/// The Codex models this account can use, or why there are none. Takes a few
/// seconds.
pub fn codex_models() -> Result<CodexModels, String> {
    let asked = Command::new(program()?)
        .arg("models")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run the brain: {e}"))?;
    serde_json::from_slice(&asked.stdout).map_err(|_| {
        let said = String::from_utf8_lossy(&asked.stderr);
        said.lines().last().unwrap_or("no answer").to_string()
    })
}

/// `$FREEFALL_BRAIN`, the installed one, or the one of this checkout.
pub fn program() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("FREEFALL_BRAIN") {
        return Ok(path.into());
    }
    let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../brain/.venv");
    let homes = [settings::data_dir().join("brain"), checkout];
    let found = homes
        .iter()
        .map(|home| home.join("bin/freefall-brain"))
        .find(|p| p.is_file());
    found.ok_or_else(|| "the Freefall brain is not installed; run ./install.sh".into())
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    let read = File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    read.map_err(|e| format!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn log_path() -> PathBuf {
    settings::state_dir().join("brain.log")
}

fn last_log_line() -> String {
    let text = std::fs::read_to_string(log_path()).unwrap_or_default();
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| format!(": {}", l.trim()))
        .unwrap_or_default()
}

impl Brain {
    pub fn start(model: &str, fast: Option<bool>, abort: &Abort) -> Result<Brain, String> {
        if let Some(port) = own_port() {
            let token = std::env::var("FREEFALL_BRAIN_TOKEN").unwrap_or_default();
            return Ok(Brain {
                model: model.into(),
                fast,
                child: None,
                port,
                token,
                dismissed: Arc::default(),
            });
        }
        let token = random_token()?;
        std::fs::create_dir_all(settings::state_dir()).ok();
        let log = File::create(log_path()).map_or_else(|_| Stdio::null(), Stdio::from);
        let mut command = Command::new(program()?);
        if let Some(fast) = fast {
            command.env("FREEFALL_CODEX_FAST", if fast { "on" } else { "off" });
        }
        let child = command
            .args([
                "serve",
                "--provider",
                model,
                "--port",
                "0",
                "--exit-with-app",
                // Other checkers would send pictures to a company the user
                // never agreed to.
                "--decider",
                "local",
            ])
            .env("FREEFALL_BRAIN_TOKEN", &token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .map_err(|e| format!("cannot start the brain: {e}"))?;
        let mut brain = Brain {
            model: model.into(),
            fast,
            child: Some(child),
            port: 0,
            token,
            dismissed: Arc::default(),
        };
        brain.port = brain.ready(abort)?;
        Ok(brain)
    }

    fn ready(&mut self, abort: &Abort) -> Result<u16, String> {
        let stdout = self
            .child
            .as_mut()
            .and_then(|c| c.stdout.take())
            .ok_or("the brain has no output")?;
        let (tx, rx) = channel();
        let (abort_all, dismissed) = (abort.clone(), self.dismissed.clone());
        // Keeps reading, so the brain can never block on a full pipe. The end
        // of it is the end of the brain, also in the middle of a long step.
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                tx.send(line).ok();
            }
            if !dismissed.load(Ordering::SeqCst) {
                abort_all.trip(StopReason::BrainLost);
            }
        });
        let end = Instant::now() + START_LIMIT;
        while Instant::now() < end {
            if abort.reason().is_some_and(|r| r != StopReason::BrainLost) {
                return Err(INTERRUPTED.into());
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => {
                    let ready = serde_json::from_str::<Value>(&line)
                        .ok()
                        .filter(|v| v["ready"] == true);
                    if let Some(port) = ready
                        .and_then(|v| v["port"].as_u64())
                        .and_then(|p| u16::try_from(p).ok())
                    {
                        return Ok(port);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!(
                        "the brain stopped while starting{}",
                        last_log_line()
                    ));
                }
            }
        }
        Err("the brain took too long to start".into())
    }

    pub fn connect(&self, abort: &Abort) -> Result<WsTransport, String> {
        let transport = WsTransport::connect(self.port, &self.token, Duration::from_secs(10))?;
        if self.child.is_none() {
            // No child whose end would tell.
            let (line, left) = transport.line().map_err(|e| e.to_string())?;
            let abort = abort.clone();
            std::thread::spawn(move || {
                wait_for_hang_up(&line);
                if !left.load(Ordering::SeqCst) {
                    abort.trip(StopReason::BrainLost);
                }
            });
        }
        Ok(transport)
    }

    /// A brain the user started may work with something else than was chosen
    /// and agreed to.
    pub fn check(&self, (provider, decider): &(String, String)) -> Result<(), String> {
        if self.child.is_some() || (*provider == self.model && decider == "local") {
            return Ok(());
        }
        Err(format!(
            "the brain you started works with {provider} and checks with {decider}; \
             start it with --provider {} --decider local",
            self.model
        ))
    }

    pub fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_none_or(|c| matches!(c.try_wait(), Ok(None)))
    }
}

fn wait_for_hang_up(line: &TcpStream) {
    let mut end = libc::pollfd {
        fd: line.as_raw_fd(),
        events: libc::POLLRDHUP,
        revents: 0,
    };
    // SAFETY: one valid entry, and `line` stays open meanwhile.
    while unsafe { libc::poll(&mut end, 1, -1) } < 0 {
        if std::io::Error::last_os_error().kind() != ErrorKind::Interrupted {
            return;
        }
    }
}

impl Drop for Brain {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        self.dismissed.store(true, Ordering::SeqCst);
        drop(child.stdin.take());
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        child.kill().ok();
        child.wait().ok();
    }
}
