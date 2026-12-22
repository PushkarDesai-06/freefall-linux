//! What the user chose, kept in `~/.config/freefall/app.json`.

use std::path::PathBuf;

use freefall_core::protocol::Mode;
use serde::{Deserialize, Serialize};

use crate::brain::{self, CodexModels};

/// The middle of the panel's bottom edge, in parts of the display.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Where the user dragged the panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// What the brain is started with, e.g. `codex:` or `claude-code:sonnet`.
    pub model: String,
    pub mode: Mode,
    /// Ask before a click on something like "Delete" or "Send".
    pub confirm_risky: bool,
    /// The user said that Drive mode may use the mouse and keyboard.
    #[serde(alias = "drive_always")]
    pub drive_allowed: bool,
    /// Codex fast mode. None: as in the user's Codex settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_fast: Option<bool>,
    /// Companies the user agreed to send pictures of the screen to.
    pub agreed: Vec<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            place: None,
            model: CLAUDE[0].0.into(),
            mode: Mode::Background,
            confirm_risky: true,
            drive_allowed: false,
            codex_fast: None,
            agreed: Vec::new(),
        }
    }
}

/// The choice that leaves the model to the user's Codex settings.
pub const CODEX: &str = "codex:";

const CLAUDE: [(&str, &str, &str); 3] = [
    ("claude-code:sonnet", "Sonnet", "Good for most tasks"),
    ("claude-code:opus", "Opus", "More careful, and slower"),
    ("claude-code:haiku", "Haiku", "Quick, for simple tasks"),
];
const DEMO: &str = "fake:demo";

pub const MODES: [(Mode, &str, &str); 4] = [
    (
        Mode::Background,
        "Background",
        "Separate Freefall pointer. You keep your mouse.",
    ),
    (
        Mode::Drive,
        "Drive",
        "Shares your mouse and keyboard. Touch either to take over.",
    ),
    (Mode::Guide, "Guide", "Points and explains, never acts"),
    (Mode::DryRun, "Dry run", "Plans the steps, does nothing"),
];

/// What is known about the Codex models so far.
#[derive(Debug, Default)]
pub enum CodexList {
    #[default]
    NotAsked,
    Asked,
    Found(CodexModels),
    Failed(String),
}

impl CodexList {
    fn found(&self) -> Option<&CodexModels> {
        match self {
            CodexList::Found(found) => Some(found),
            _ => None,
        }
    }
}

/// One entry of the model menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub spec: String,
    pub name: String,
    pub about: String,
}

/// One part of the model menu.
#[derive(Debug, PartialEq)]
pub struct Provider {
    pub name: &'static str,
    pub choices: Vec<Choice>,
    pub has_fast: bool,
    pub note: Option<String>,
}

pub fn providers(codex: &CodexList, chosen: &str) -> Vec<Provider> {
    let choice = |spec: &str, name: &str, about: &str| Choice {
        spec: spec.into(),
        name: name.into(),
        about: about.trim_end_matches('.').into(),
    };
    let part = |name, choices| Provider {
        name,
        choices,
        has_fast: false,
        note: None,
    };
    let claude = CLAUDE.map(|(spec, name, about)| choice(spec, name, about));
    let mut all = vec![
        part("Claude Code", claude.into()),
        Provider {
            has_fast: true,
            note: match codex {
                CodexList::Asked => Some("Looking for more models".into()),
                CodexList::Failed(why) => Some(format!("Cannot list the models: {why}")),
                _ => None,
            },
            ..part("Codex", codex_choices(codex.found(), choice))
        },
        part("Without AI", vec![choice(DEMO, "Demo", "Only for Dry run")]),
    ];
    let listed = |p: &Provider| p.choices.iter().any(|c| c.spec == chosen);
    if !all.iter().any(listed) {
        match chosen.strip_prefix(CODEX) {
            Some(name) => all[1].choices.push(choice(chosen, name, "")),
            None => all.push(part("Your own", vec![choice(chosen, chosen, "")])),
        }
    }
    all
}

fn codex_choices(
    found: Option<&CodexModels>,
    choice: impl Fn(&str, &str, &str) -> Choice,
) -> Vec<Choice> {
    let models = found.map_or(&[][..], |f| &f.models);
    let own = found.and_then(|f| f.default.as_ref()).map(|id| {
        let listed = models.iter().find(|m| m.id == *id);
        listed.map_or(id, |m| &m.name)
    });
    let default = match own {
        Some(name) => format!("{name}, as in your Codex settings"),
        None => "As in your Codex settings".into(),
    };
    let each = models.iter();
    std::iter::once(choice(CODEX, "Default", &default))
        .chain(each.map(|m| choice(&format!("{CODEX}{}", m.id), &m.name, &m.about)))
        .collect()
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

    /// Is fast mode on for Codex? None while that is not known, or when no
    /// model has it.
    pub fn fast(&self, codex: &CodexList) -> Option<bool> {
        let found = codex.found()?;
        let any = found.models.iter().any(|m| m.fast);
        any.then(|| self.codex_fast.unwrap_or(found.fast))
    }

    /// The fast mode to ask for with `model`: on only when it is known to have
    /// one. None leaves it to the user's Codex settings.
    pub fn fast_for(&self, model: &str, codex: &CodexList) -> Option<bool> {
        match (self.codex_fast?, codex.found()) {
            (true, None) => None,
            (on, _) => Some(on && has_fast(model, codex)),
        }
    }

    /// The chosen model in a few words.
    pub fn model_label(&self, codex: &CodexList) -> String {
        let name = providers(codex, &self.model).into_iter().find_map(|p| {
            let choice = p.choices.into_iter().find(|c| c.spec == self.model)?;
            Some(match p.name {
                "Claude Code" => format!("Claude {}", choice.name),
                "Codex" if choice.spec == CODEX => "Codex default".into(),
                _ => choice.name,
            })
        });
        let name = name.unwrap_or_else(|| self.model.clone());
        if self.runs_fast(codex) {
            format!("{name}, fast")
        } else {
            name
        }
    }

    fn runs_fast(&self, codex: &CodexList) -> bool {
        has_fast(&self.model, codex) && self.fast(codex) == Some(true)
    }

    /// The company still to be agreed to before anything is sent.
    pub fn must_agree(&self, model: &str) -> Option<String> {
        recipient(model).filter(|name| !self.agreed.contains(name))
    }
}

fn has_fast(model: &str, codex: &CodexList) -> bool {
    let (Some(id), Some(found)) = (model.strip_prefix(CODEX), codex.found()) else {
        return false;
    };
    let id = Some(id).filter(|id| !id.is_empty());
    let id = id.or(found.default.as_deref());
    found.models.iter().any(|m| m.fast && Some(&*m.id) == id)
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

    fn codex_list() -> CodexList {
        let json = r#"{"default": "b-2", "fast": true, "models": [
            {"id": "a-1", "name": "A 1", "about": "The first.", "fast": true},
            {"id": "b-2", "name": "B 2", "about": "", "fast": true},
            {"id": "c-3", "name": "C 3", "about": "", "fast": false}]}"#;
        CodexList::Found(serde_json::from_str(json).unwrap())
    }

    fn with_model(model: &str) -> Settings {
        Settings {
            model: model.into(),
            ..Default::default()
        }
    }

    #[test]
    fn models_are_grouped_by_provider() {
        let shown = |codex: &CodexList, chosen: &str| -> Vec<String> {
            let names = |p: Provider| {
                let names: Vec<String> = p.choices.into_iter().map(|c| c.name).collect();
                format!("{}: {}", p.name, names.join(", "))
            };
            providers(codex, chosen).into_iter().map(names).collect()
        };
        let claude = "Claude Code: Sonnet, Opus, Haiku";
        let demo = "Without AI: Demo";
        let all = shown(&codex_list(), "codex:a-1");
        assert_eq!(all, [claude, "Codex: Default, A 1, B 2, C 3", demo]);
        // A choice never disappears, whatever Codex says or before it did.
        let early = shown(&CodexList::Asked, "codex:a-1");
        assert_eq!(early, [claude, "Codex: Default, a-1", demo]);
        let own = shown(&CodexList::NotAsked, "ollama:x");
        assert_eq!(own, [claude, "Codex: Default", demo, "Your own: ollama:x"]);
        let codex = &providers(&codex_list(), "codex:")[1];
        assert_eq!(codex.choices[0].about, "B 2, as in your Codex settings");
        assert_eq!(codex.choices[1].about, "The first");
    }

    #[test]
    fn fast_mode_follows_codex_until_it_is_chosen() {
        let list = codex_list();
        let mut s = with_model("codex:");
        assert_eq!(s.fast(&CodexList::Asked), None);
        assert_eq!(s.fast(&list), Some(true));
        assert_eq!(s.model_label(&list), "Codex default, fast");
        s.codex_fast = Some(false);
        assert_eq!(s.fast(&list), Some(false));
        assert_eq!(s.model_label(&list), "Codex default");
        assert_eq!(with_model("codex:a-1").model_label(&list), "A 1, fast");
        assert_eq!(with_model("codex:c-3").model_label(&list), "C 3");
        s.codex_fast = Some(true);
        assert_eq!(s.fast_for("codex:a-1", &list), Some(true));
        assert_eq!(s.fast_for("codex:c-3", &list), Some(false));
        assert_eq!(s.fast_for("codex:c-3", &CodexList::Asked), None);
        assert_eq!(
            with_model("claude-code:opus").model_label(&list),
            "Claude Opus"
        );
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
