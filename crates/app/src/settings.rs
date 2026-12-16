//! What the user chose, kept in `~/.config/freefall/app.json`.

use std::path::PathBuf;

use freefall_core::protocol::Mode;
use serde::{Deserialize, Serialize};

use crate::brain;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// What the brain is started with, e.g. `codex:` or `claude-code:sonnet`.
    pub model: String,
    pub mode: Mode,
    /// Ask before a click on something like "Delete" or "Send".
    pub confirm_risky: bool,
    /// The user said that Drive mode may use the mouse and keyboard.
    #[serde(alias = "drive_always")]
    pub drive_allowed: bool,
    /// Companies the user agreed to send pictures of the screen to.
    pub agreed: Vec<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            model: MODELS[0].0.into(),
            mode: Mode::Background,
            confirm_risky: true,
            drive_allowed: false,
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

/// Who receives pictures of the screen, going by the name of the model.
/// None: they stay on this computer.
fn company(spec: &str) -> Option<String> {
    let vendor = vendor(spec);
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

fn vendor(spec: &str) -> String {
    let vendor = spec.split(':').next().unwrap_or_default();
    vendor.trim().to_lowercase()
}

/// Who really receives them: a vendor's address can be set to another server.
pub fn recipient(spec: &str) -> Option<String> {
    if let Some(port) = brain::own_port() {
        return Some(format!("the brain you started on port {port}, with {spec}"));
    }
    let company = company(spec)?;
    // These run their own programs, which have no address to set here.
    if matches!(vendor(spec).as_str(), "claude-code" | "codex" | "chatgpt") {
        return Some(company);
    }
    Some(name_recipient(
        company,
        &vendor(spec),
        brain::recipient(spec),
    ))
}

fn name_recipient(company: String, vendor: &str, found: Option<(String, bool)>) -> String {
    let local = company.starts_with("the ");
    match found {
        Some((_, true)) if !local => company,
        Some((url, _)) => format!("the {vendor} server at {url}"),
        None => format!("the {vendor} server you set up"),
    }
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
        recipient(model).filter(|name| !self.agreed.contains(name))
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
        assert_eq!(company("Claude:x").as_deref(), Some("Anthropic"));
        assert_eq!(asks(&s, "fake:demo"), None);
    }

    #[test]
    fn another_address_is_another_recipient() {
        let name = |spec: &str, url: &str, usual: bool| {
            name_recipient(company(spec).unwrap(), spec, Some((url.into(), usual)))
        };
        assert_eq!(name("openai", "https://api.openai.com/v1", true), "OpenAI");
        let other = name("openai", "https://example.com/v1", false);
        assert_eq!(other, "the openai server at https://example.com/v1");
        let local = name("ollama", "http://localhost:11434/v1", true);
        assert_eq!(local, "the ollama server at http://localhost:11434/v1");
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
