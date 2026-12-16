//! What the user chose, kept in `~/.config/freefall/app.json`.

use std::path::PathBuf;

use freefall_core::protocol::Mode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// What the brain is started with, e.g. `codex:` or `claude-code:sonnet`.
    pub model: String,
    pub mode: Mode,
    /// Ask before a click on something like "Delete" or "Send".
    pub confirm_risky: bool,
    /// The user said Drive mode need not ask once per launch.
    pub drive_always: bool,
    /// Companies the user agreed to send pictures of the screen to.
    pub agreed: Vec<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            model: MODELS[0].0.into(),
            mode: Mode::Background,
            confirm_risky: true,
            drive_always: false,
            agreed: Vec::new(),
        }
    }
}

pub const MODELS: [(&str, &str); 5] = [
    ("claude-code:sonnet", "Claude Sonnet"),
    ("claude-code:opus", "Claude Opus"),
    ("claude-code:haiku", "Claude Haiku"),
    ("codex:", "Codex"),
    ("fake:demo", "Demo (no AI)"),
];

pub const MODES: [(Mode, &str, &str); 4] = [
    (
        Mode::Background,
        "Background",
        "Works in your apps while you keep the mouse",
    ),
    (
        Mode::Drive,
        "Drive",
        "Uses your mouse and keyboard; touch either to take over",
    ),
    (Mode::Guide, "Guide", "Points and explains, never acts"),
    (Mode::DryRun, "Dry run", "Plans the steps, does nothing"),
];

pub fn model_name(spec: &str) -> &str {
    MODELS
        .iter()
        .find(|(s, _)| *s == spec)
        .map_or(spec, |(_, name)| name)
}

/// Who receives pictures of the screen. None: they stay on this computer.
pub fn company(spec: &str) -> Option<String> {
    let vendor = spec.split(':').next().unwrap_or_default();
    let vendor = vendor.trim().to_lowercase();
    let name = match vendor.as_str() {
        "fake" => return None,
        "claude-code" | "anthropic" | "claude" => "Anthropic",
        "codex" | "chatgpt" | "openai" | "openai-responses" => "OpenAI",
        "gemini" | "google" => "Google",
        "openrouter" => "OpenRouter",
        _ => return Some(format!("the {vendor} server you set up")),
    };
    Some(name.into())
}

fn folder(variable: &str, fallback: &str) -> PathBuf {
    let base = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    base.unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback)
    })
    .join("freefall")
}

pub fn data_dir() -> PathBuf {
    folder("XDG_DATA_HOME", ".local/share")
}

pub fn state_dir() -> PathBuf {
    folder("XDG_STATE_HOME", ".local/state")
}

impl Settings {
    fn path() -> PathBuf {
        folder("XDG_CONFIG_HOME", ".config").join("app.json")
    }

    /// The defaults when there is no file, or one that cannot be read.
    pub fn load() -> Settings {
        let text = std::fs::read_to_string(Settings::path()).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Settings::path();
        let failed = |e: std::io::Error| format!("cannot save {}: {e}", path.display());
        std::fs::create_dir_all(path.parent().expect("a folder")).map_err(failed)?;
        let part = path.with_extension("json.part");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&part, text + "\n").map_err(failed)?;
        std::fs::rename(&part, &path).map_err(failed)
    }

    /// The company still to be agreed to before anything is sent.
    pub fn must_agree(&self, model: &str) -> Option<String> {
        company(model).filter(|c| !self.agreed.contains(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_company_is_agreed_to_once() {
        let mut s = Settings::default();
        let asks = |s: &Settings, model: &str| s.must_agree(model);
        assert_eq!(asks(&s, "codex:").as_deref(), Some("OpenAI"));
        s.agreed.push("OpenAI".into());
        assert_eq!(asks(&s, "chatgpt:"), None);
        assert_eq!(asks(&s, "claude-code:opus").as_deref(), Some("Anthropic"));
        assert_eq!(asks(&s, "Claude:x").as_deref(), Some("Anthropic"));
        assert_eq!(asks(&s, "fake:demo"), None);
        s.agreed.extend(asks(&s, "ollama:x"));
        assert_eq!(asks(&s, "ollama:y"), None);
        assert!(asks(&s, "vllm:x").is_some());
    }

    #[test]
    fn a_partial_file_keeps_the_other_defaults() {
        let s: Settings = serde_json::from_str(r#"{"mode": "dry-run", "later": 1}"#).unwrap();
        assert_eq!(
            s,
            Settings {
                mode: Mode::DryRun,
                ..Default::default()
            }
        );
    }
}
