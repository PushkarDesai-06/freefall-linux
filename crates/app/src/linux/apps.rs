//! Finding and starting apps by the names people use for them.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct App {
    /// The .desktop file name without its ending, e.g. `org.gnome.TextEditor`.
    pub id: String,
    pub name: String,
    pub generic: String,
    pub window_class: String,
    pub command: String,
    pub hidden: bool,
}

#[derive(Debug, PartialEq)]
pub enum Target {
    App(App),
    Folder(PathBuf),
}

pub struct Apps {
    all: Vec<App>,
    home: PathBuf,
}

/// A request made by the user, never inferred from screen content or a model.
pub struct Launch {
    pub app: App,
    pub then: Option<String>,
}

fn strip_prefix<'a>(s: &'a str, choices: &[&str]) -> Option<&'a str> {
    choices.iter().find_map(|word| {
        s.get(..word.len())?
            .eq_ignore_ascii_case(word)
            .then(|| s[word.len()..].trim_start())
    })
}

fn launch_words(text: &str) -> Option<(&str, Option<&str>)> {
    let mut s = text.trim();
    if s.contains(['\r', '\n']) {
        return None;
    }
    while let Some(rest) = strip_prefix(s, &["please ", "can you ", "could you ", "freefall, "]) {
        s = rest;
    }
    let rest = strip_prefix(s, &["open ", "launch ", "start "])?;
    let lower = rest.to_ascii_lowercase();
    let split = [" and then ", " and ", " then ", ", "]
        .into_iter()
        .filter_map(|sep| lower.find(sep).map(|at| (at, sep.len())))
        .min();
    let (name, then) = match split {
        Some((at, n)) => {
            let tail = rest[at + n..].trim();
            let tail = strip_prefix(tail, &["and then ", "then ", "and "]).unwrap_or(tail);
            if tail.is_empty() {
                return None;
            }
            (&rest[..at], Some(tail))
        }
        None => (rest, None),
    };
    let mut name = name.trim_end_matches([' ', '.', '!', '?', ',']);
    name = strip_prefix(name, &["the ", "my "]).unwrap_or(name);
    for suffix in [" please", " application", " app"] {
        if name.to_ascii_lowercase().ends_with(suffix) {
            name = name[..name.len() - suffix.len()].trim_end();
        }
    }
    let name = name.trim_matches('"');
    (!name.is_empty() && name.len() <= 100).then_some((name, then))
}

fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// What people call an app, and what its file is called.
const NICKNAMES: [(&str, &[&str]); 9] = [
    (
        "browser",
        &[
            "firefox",
            "google-chrome",
            "chromium",
            "brave-browser",
            "zen",
        ],
    ),
    (
        "terminal",
        &[
            "foot",
            "kitty",
            "Alacritty",
            "org.kde.konsole",
            "org.gnome.Terminal",
            "org.gnome.Console",
        ],
    ),
    (
        "files",
        &[
            "org.gnome.Nautilus",
            "thunar",
            "org.kde.dolphin",
            "nemo",
            "pcmanfm",
        ],
    ),
    (
        "filemanager",
        &[
            "org.gnome.Nautilus",
            "thunar",
            "org.kde.dolphin",
            "nemo",
            "pcmanfm",
        ],
    ),
    (
        "texteditor",
        &[
            "org.gnome.TextEditor",
            "org.gnome.gedit",
            "org.kde.kate",
            "org.kde.kwrite",
            "mousepad",
        ],
    ),
    (
        "calculator",
        &[
            "org.gnome.Calculator",
            "org.kde.kalk",
            "org.kde.kcalc",
            "galculator",
        ],
    ),
    ("vscode", &["code", "code-oss", "codium"]),
    (
        "chrome",
        &["google-chrome", "google-chrome-stable", "chromium"],
    ),
    ("settings", &["org.gnome.Settings", "systemsettings"]),
];

const FOLDERS: [(&str, &str, &str); 9] = [
    ("home", "", ""),
    ("homefolder", "", ""),
    ("desktop", "XDG_DESKTOP_DIR", "Desktop"),
    ("documents", "XDG_DOCUMENTS_DIR", "Documents"),
    ("downloads", "XDG_DOWNLOAD_DIR", "Downloads"),
    ("music", "XDG_MUSIC_DIR", "Music"),
    ("pictures", "XDG_PICTURES_DIR", "Pictures"),
    ("videos", "XDG_VIDEOS_DIR", "Videos"),
    ("public", "XDG_PUBLICSHARE_DIR", "Public"),
];

impl Apps {
    pub fn installed() -> Apps {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let mut dirs = vec![
            std::env::var_os("XDG_DATA_HOME")
                .map_or_else(|| home.join(".local/share"), PathBuf::from),
        ];
        let shared = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
        let shared = if shared.is_empty() {
            "/usr/local/share:/usr/share".to_string()
        } else {
            shared
        };
        dirs.extend(
            shared
                .split(':')
                .filter(|d| d.starts_with('/'))
                .map(PathBuf::from),
        );
        Apps::in_dirs(&dirs, home)
    }

    fn in_dirs(dirs: &[PathBuf], home: PathBuf) -> Apps {
        let mut found: HashMap<String, App> = HashMap::new();
        for dir in dirs {
            collect(&dir.join("applications"), "", &mut found);
        }
        let mut all: Vec<App> = found.into_values().filter(|a| !a.name.is_empty()).collect();
        all.sort_by(|a, b| (a.name.len(), &a.id).cmp(&(b.name.len(), &b.id)));
        Apps { all, home }
    }

    pub fn find(&self, asked: &str) -> Option<Target> {
        let asked = asked.trim();
        if let Some(folder) = self.folder(asked) {
            return Some(Target::Folder(folder));
        }
        self.app(asked).cloned().map(Target::App)
    }

    pub fn by_id(&self, id: &str) -> Option<App> {
        self.all.iter().find(|a| a.id == id).cloned()
    }

    /// No partial-name matching, paths, shell syntax or arbitrary arguments.
    pub fn requested(&self, text: &str) -> Option<Launch> {
        let (name, then) = launch_words(text)?;
        let visible = |id: &str| {
            self.all
                .iter()
                .find(|a| !a.hidden && a.id.eq_ignore_ascii_case(id))
        };
        let name = name.strip_suffix(".desktop").unwrap_or(name);
        let exact = self
            .all
            .iter()
            .find(|a| !a.hidden && a.name.eq_ignore_ascii_case(name))
            .or_else(|| visible(name));
        let default = match exact.map(|a| a.id.as_str()) {
            Some("omarchy-browser") => Some("browser"),
            Some("omarchy-terminal") => Some("terminal"),
            _ => None,
        };
        let app = if let Some(kind) = default {
            // The Omarchy launcher itself never owns the resulting window.
            let output = std::process::Command::new("omarchy")
                .args(["default", kind])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let command = std::str::from_utf8(&output.stdout).ok()?.trim();
            visible(command).or_else(|| self.app(command))?
        } else if let Some(app) = exact {
            app
        } else {
            let aliases: &[&str] = match name.to_ascii_lowercase().as_str() {
                "brave" | "brave browser" => &["brave-origin", "brave-browser"],
                "file manager" => &["folio", "org.gnome.Nautilus", "thunar"],
                "text editor" => &["omawrite", "org.gnome.TextEditor"],
                "vs code" => &["code", "code-oss", "codium"],
                key => NICKNAMES.iter().find(|(nick, _)| *nick == key)?.1,
            };
            aliases.iter().find_map(|id| visible(id))?
        };
        if app.id == "freefall" {
            return None;
        }
        Some(Launch {
            app: app.clone(),
            then: then.map(str::to_owned),
        })
    }

    fn app(&self, asked: &str) -> Option<&App> {
        let want = plain(asked.strip_suffix(".desktop").unwrap_or(asked));
        if want.is_empty() {
            return None;
        }
        let visible = || self.all.iter().filter(|a| !a.hidden);
        let exact = visible().find(|a| plain(&a.name) == want || plain(&a.id) == want);
        let nickname = || {
            let (_, ids) = NICKNAMES.iter().find(|(nick, _)| *nick == want)?;
            ids.iter()
                .find_map(|id| visible().find(|a| a.id.eq_ignore_ascii_case(id)))
        };
        let short_id = || {
            visible().find(|a| {
                a.id.rsplit('.')
                    .next()
                    .is_some_and(|last| plain(last) == want)
            })
        };
        let generic = || visible().find(|a| plain(&a.generic) == want);
        let asked_words = words(asked);
        let some_words = || {
            visible().find(|a| {
                let name = words(&a.name);
                asked_words.iter().all(|w| name.contains(w))
            })
        };
        exact
            .or_else(nickname)
            .or_else(short_id)
            .or_else(generic)
            .or_else(some_words)
    }

    fn folder(&self, asked: &str) -> Option<PathBuf> {
        if asked.starts_with('/') || asked.starts_with("~/") || asked == "~" {
            let path = match asked.strip_prefix('~') {
                Some(rest) => self.home.join(rest.trim_start_matches('/')),
                None => PathBuf::from(asked),
            };
            return path.is_dir().then_some(path);
        }
        let want = plain(asked.strip_suffix(" folder").unwrap_or(asked));
        let (_, variable, usual) = FOLDERS.iter().find(|(name, _, _)| *name == want)?;
        let path = self
            .user_dir(variable)
            .unwrap_or_else(|| self.home.join(usual));
        path.is_dir().then_some(path)
    }

    fn user_dir(&self, variable: &str) -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map_or_else(|| self.home.join(".config"), PathBuf::from);
        let text = fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
        let line = text
            .lines()
            .find_map(|l| l.trim().strip_prefix(variable)?.strip_prefix('='))?;
        let value = line.trim().trim_matches('"');
        Some(
            value
                .strip_prefix("$HOME/")
                .map_or_else(|| PathBuf::from(value), |rest| self.home.join(rest)),
        )
    }

    /// The app a window belongs to.
    pub fn of_window(&self, class: &str, initial_class: &str) -> Option<&App> {
        [class, initial_class]
            .into_iter()
            .filter(|c| !c.is_empty())
            .find_map(|class| {
                let same = |s: &str| s.eq_ignore_ascii_case(class);
                self.all
                    .iter()
                    .find(|a| same(&a.window_class) || same(&a.id))
                    .or_else(|| {
                        self.all
                            .iter()
                            .find(|a| !a.hidden && a.id.rsplit('.').next().is_some_and(same))
                    })
            })
    }
}

impl App {
    /// Its file says that windows of this class are its own.
    fn claims(&self, class: &str) -> bool {
        [&self.window_class, &self.id]
            .iter()
            .any(|own| class.eq_ignore_ascii_case(own))
    }

    /// Its windows might well have this class.
    fn resembles(&self, class: &str) -> bool {
        let binary = self.command.split_whitespace().next();
        let binary = binary.and_then(|c| c.rsplit('/').next());
        [self.id.rsplit('.').next(), binary]
            .iter()
            .flatten()
            .any(|own| class.eq_ignore_ascii_case(own))
    }
}

impl Apps {
    /// Is a window of this class one of `app`'s? A likeness counts only when
    /// no other app has a claim: several apps can share one runtime.
    pub fn owns(&self, app: &App, class: &str, initial_class: &str) -> bool {
        [class, initial_class]
            .into_iter()
            .filter(|class| !class.is_empty())
            .any(|class| {
                let rivals = || self.all.iter().filter(|a| a.id != app.id);
                app.claims(class)
                    || (app.resembles(class)
                        && !rivals().any(|a| a.claims(class) || (!a.hidden && a.resembles(class))))
            })
    }

    /// Does another app have a claim on windows of this class?
    pub fn belongs_to_another(&self, app: &App, class: &str) -> bool {
        !class.is_empty() && self.all.iter().any(|a| a.id != app.id && a.claims(class))
    }
}

fn collect(dir: &Path, prefix: &str, found: &mut HashMap<String, App>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let (path, name) = (
            entry.path(),
            entry.file_name().to_string_lossy().into_owned(),
        );
        if path.is_dir() {
            if prefix.len() < 200 {
                collect(&path, &format!("{prefix}{name}-"), found);
            }
            continue;
        }
        let Some(stem) = name.strip_suffix(".desktop") else {
            continue;
        };
        let id = format!("{prefix}{stem}");
        // The first directory wins, also when it only hides the app.
        if !found.contains_key(&id)
            && let Ok(text) = fs::read_to_string(&path)
        {
            found.insert(id.clone(), read_entry(&id, &text));
        }
    }
}

fn read_entry(id: &str, text: &str) -> App {
    let mut app = App {
        id: id.into(),
        ..Default::default()
    };
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_entry) else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Name" => app.name = value.into(),
            "GenericName" => app.generic = value.into(),
            "StartupWMClass" => app.window_class = value.into(),
            "Exec" => app.command = value.into(),
            "NoDisplay" | "Hidden" if value == "true" => app.hidden = true,
            "Type" if value != "Application" => app.hidden = true,
            _ => {}
        }
    }
    app
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps(dir: &Path) -> Apps {
        let files = [
            (
                "firefox",
                "Name=Firefox\nGenericName=Web Browser\nExec=/usr/lib/firefox/firefox %u",
            ),
            (
                "org.gnome.TextEditor",
                "Name=Text Editor\nExec=gnome-text-editor %U",
            ),
            (
                "google-chrome",
                "Name=Google Chrome\nStartupWMClass=Google-chrome\nExec=x",
            ),
            ("secret", "Name=Secret\nNoDisplay=true\nExec=x"),
            (
                "foot",
                "Name=Foot\nExec=foot\n[Desktop Action new]\nName=New window",
            ),
        ];
        fs::create_dir_all(dir.join("applications")).unwrap();
        fs::create_dir_all(dir.join("home/Downloads")).unwrap();
        for (id, body) in files {
            let text = format!("[Desktop Entry]\nType=Application\n{body}\n");
            fs::write(dir.join(format!("applications/{id}.desktop")), text).unwrap();
        }
        Apps::in_dirs(&[dir.to_path_buf()], dir.join("home"))
    }

    #[test]
    fn direct_launch_requires_an_installed_app_and_explicit_request() {
        let dir = std::env::temp_dir().join(format!("freefall-direct-{}", std::process::id()));
        let apps = apps(&dir);
        let (name, rest) = launch_words("Please open Blender and then add a cube.").unwrap();
        assert_eq!((name, rest), ("Blender", Some("add a cube.")));
        assert_eq!(
            apps.requested("Open the FIREFOX app.").unwrap().app.id,
            "firefox"
        );
        assert_eq!(
            apps.requested("Launch Text Editor, then type Hi")
                .unwrap()
                .then
                .as_deref(),
            Some("type Hi")
        );
        assert_eq!(
            apps.requested("Start Chrome").unwrap().app.id,
            "google-chrome"
        );
        for text in [
            "open Firefox --private",
            "open secret",
            "Open Fire",
            "open /tmp/firefox",
            "open firefox; exit",
            "open Firefox\npress return",
            "explain how to open Firefox",
            "open the settings",
            "open YouTube in the current Brave browser.",
        ] {
            assert!(apps.requested(text).is_none(), "{text}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finds_apps_by_the_names_people_use() {
        let dir = std::env::temp_dir().join(format!("freefall-apps-{}", std::process::id()));
        let apps = apps(&dir);
        let id = |name: &str| match apps.find(name) {
            Some(Target::App(a)) => a.id,
            other => format!("{other:?}"),
        };
        assert_eq!(id("Firefox"), "firefox");
        assert_eq!(id("browser"), "firefox");
        assert_eq!(id("web browser"), "firefox");
        assert_eq!(id("chrome"), "google-chrome");
        assert_eq!(id("text editor"), "org.gnome.TextEditor");
        assert_eq!(id("TextEditor"), "org.gnome.TextEditor");
        assert_eq!(id("terminal"), "foot");
        assert_eq!(
            apps.find("foot").unwrap(),
            Target::App(apps.app("Foot").unwrap().clone())
        );
        assert_eq!(apps.app("foot").unwrap().name, "Foot");
        for nothing in ["secret", "", "photoshop", "fire", "/no/such/place"] {
            assert_eq!(apps.find(nothing), None, "{nothing}");
        }
        assert_eq!(
            apps.find("Downloads folder"),
            Some(Target::Folder(dir.join("home/Downloads")))
        );
        assert_eq!(
            apps.find("~/Downloads"),
            Some(Target::Folder(dir.join("home/Downloads")))
        );
        assert_eq!(
            apps.of_window("Google-chrome", "").unwrap().name,
            "Google Chrome"
        );
        assert_eq!(
            apps.of_window("texteditor", "").unwrap().name,
            "Text Editor"
        );
        let firefox = apps.app("firefox").unwrap();
        assert!(apps.owns(firefox, "Firefox", ""));
        assert!(!apps.owns(firefox, "Google-chrome", ""));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_shared_runtime_says_nothing_about_the_app() {
        let app = |id: &str, window_class: &str, command: &str| App {
            id: id.into(),
            name: id.into(),
            window_class: window_class.into(),
            command: command.into(),
            ..Default::default()
        };
        let apps = Apps {
            all: vec![
                app("notes", "", "/usr/bin/electron /opt/notes"),
                app("chat", "", "electron /opt/chat"),
                app("org.x.Paint", "", "paint %U"),
                app("other", "paint", "other"),
                app("solo", "", "solo-bin"),
            ],
            home: PathBuf::new(),
        };
        let owns = |i: usize, class: &str| apps.owns(&apps.all[i], class, "");
        assert!(!owns(0, "electron") && !owns(1, "electron"));
        assert!(owns(0, "notes"));
        assert!(!owns(2, "paint"), "another app says this class is its own");
        assert!(owns(4, "solo-bin"));
    }
}
