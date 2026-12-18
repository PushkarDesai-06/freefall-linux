//! The command lines of `computer.commands`.
//!
//! Models write these loosely. The brain turns every accepted line into one
//! strict spelling before it sends it, so this parser refuses anything else.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    pub fn name(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
        }
    }

    fn parse(word: &str) -> Option<Button> {
        [Button::Left, Button::Right, Button::Middle]
            .into_iter()
            .find(|b| b.name() == word)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Point { x: i64, y: i64, label: String },
    Circle { x: i64, y: i64, r: i64 },
    Arrow { x1: i64, y1: i64, x2: i64, y2: i64 },
    Highlight { x: i64, y: i64, w: i64, h: i64 },
}

/// Where a workspace line goes: a numbered workspace, or one with no windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAt {
    Number(i64),
    Empty,
}

impl WorkspaceAt {
    fn parse(word: &str) -> Result<WorkspaceAt, String> {
        match word {
            "empty" => Ok(WorkspaceAt::Empty),
            n => match n.parse() {
                Ok(n @ 1..=MAX_WORKSPACE) => Ok(WorkspaceAt::Number(n)),
                _ => Err(format!("workspace takes 1-{MAX_WORKSPACE} or empty")),
            },
        }
    }
}

impl std::fmt::Display for WorkspaceAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkspaceAt::Number(n) => write!(f, "{n}"),
            WorkspaceAt::Empty => f.write_str("empty"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Move {
        x: i64,
        y: i64,
    },
    Click {
        x: i64,
        y: i64,
        button: Button,
        count: u32,
    },
    Drag {
        x1: i64,
        y1: i64,
        x2: i64,
        y2: i64,
    },
    Scroll {
        x: i64,
        y: i64,
        dx: i64,
        dy: i64,
    },
    Type {
        text: String,
    },
    Press {
        keys: Vec<String>,
    },
    Hold {
        key: String,
    },
    Release {
        key: String,
    },
    HoldMouse {
        button: Button,
    },
    ReleaseMouse {
        button: Button,
    },
    ReleaseAll,
    Wait {
        ms: u64,
    },
    Open {
        name: String,
    },
    /// Show another workspace.
    ShowWorkspace {
        at: WorkspaceAt,
    },
    /// Put the window worked in on another workspace.
    MoveToWorkspace {
        at: WorkspaceAt,
    },
    PressElement {
        n: u32,
    },
    TypeElement {
        n: u32,
        text: String,
    },
    FocusElement {
        n: u32,
    },
    PointElement {
        n: u32,
        label: String,
    },
    Show(Shape),
    Clear,
    Say {
        text: String,
    },
    Done {
        text: String,
    },
    Note {
        text: String,
    },
    /// `task ...` and `inspect ...`: the brain already did the work.
    BrainOnly,
}

pub const MAX_TYPE_CHARS: usize = 2_000;
pub const MAX_OPEN_CHARS: usize = 200;
pub const MAX_WAIT_MS: u64 = 10_000;
pub const MAX_WORKSPACE: i64 = 100;

impl Line {
    /// Lines that change something outside Freefall. Guide mode refuses these.
    pub fn acts(&self) -> bool {
        !matches!(
            self,
            Line::Wait { .. }
                | Line::PointElement { .. }
                | Line::Show(_)
                | Line::Clear
                | Line::Say { .. }
                | Line::Done { .. }
                | Line::Note { .. }
                | Line::BrainOnly
        )
    }

    pub fn element(&self) -> Option<u32> {
        match self {
            Line::PressElement { n }
            | Line::TypeElement { n, .. }
            | Line::FocusElement { n }
            | Line::PointElement { n, .. } => Some(*n),
            _ => None,
        }
    }
}

/// Reads one double-quoted string and returns it with whatever follows.
fn unquote(s: &str) -> Result<(String, &str), String> {
    let body = s.strip_prefix('"').ok_or("expected a quoted string")?;
    let mut out = String::new();
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &body[i + 1..])),
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(c @ ('"' | '\\')) => out.push(c),
                _ => return Err("bad escape".into()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated string".into())
}

fn only_text(s: &str, max: usize) -> Result<String, String> {
    let (text, rest) = unquote(s)?;
    if !rest.is_empty() {
        return Err("text after the closing quote".into());
    }
    if text.chars().count() > max {
        return Err("text too long".into());
    }
    Ok(text)
}

fn optional_label(s: &str) -> Result<String, String> {
    if s.is_empty() {
        Ok(String::new())
    } else {
        only_text(s, 200)
    }
}

fn numbers<const N: usize>(rest: &str) -> Result<[i64; N], String> {
    let parsed: Vec<i64> = rest
        .split(' ')
        .map(|t| t.parse().map_err(|_| format!("not a number: {t}")))
        .collect::<Result<_, _>>()?;
    parsed
        .try_into()
        .map_err(|_| format!("expected {N} numbers"))
}

fn element(rest: &str) -> Result<(u32, &str), String> {
    let (id, tail) = rest.split_once(' ').unwrap_or((rest, ""));
    match id.strip_prefix('#').and_then(|d| d.parse().ok()) {
        Some(n @ 1..=100_000) => Ok((n, tail)),
        _ => Err("bad element id".into()),
    }
}

fn bare_element(rest: &str) -> Result<u32, String> {
    match element(rest)? {
        (n, "") => Ok(n),
        _ => Err("too many arguments".into()),
    }
}

pub fn parse(line: &str) -> Result<Line, String> {
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    let on_element = rest.starts_with('#');
    let long = MAX_TYPE_CHARS * 4;
    Ok(match verb {
        "move" => {
            let [x, y] = numbers(rest)?;
            Line::Move { x, y }
        }
        "double" => {
            let [x, y] = numbers(rest)?;
            Line::Click {
                x,
                y,
                button: Button::Left,
                count: 2,
            }
        }
        "click" => {
            let words: Vec<&str> = rest.split(' ').collect();
            let (count, words) = match words.as_slice() {
                [head @ .., "x2"] => (2, head),
                [head @ .., "x3"] => (3, head),
                all => (1, all),
            };
            let [x, y, button] = words else {
                return Err("click needs X Y BUTTON".into());
            };
            let [x, y] = numbers(&format!("{x} {y}"))?;
            Line::Click {
                x,
                y,
                button: Button::parse(button).ok_or("unknown mouse button")?,
                count,
            }
        }
        "drag" => {
            let [x1, y1, x2, y2] = numbers(rest)?;
            Line::Drag { x1, y1, x2, y2 }
        }
        "scroll" => {
            let [x, y, dx, dy] = numbers(rest)?;
            Line::Scroll { x, y, dx, dy }
        }
        "type" if on_element => {
            let (n, text) = element(rest)?;
            Line::TypeElement {
                n,
                text: only_text(text, MAX_TYPE_CHARS)?,
            }
        }
        "type" => Line::Type {
            text: only_text(rest, MAX_TYPE_CHARS)?,
        },
        "press" if on_element => Line::PressElement {
            n: bare_element(rest)?,
        },
        "press" => {
            let keys: Vec<String> = rest.split('+').map(str::to_string).collect();
            if let Some(bad) = keys.iter().find(|k| !is_key(k)) {
                return Err(format!("unknown key {bad:?}"));
            }
            Line::Press { keys }
        }
        "focus" => Line::FocusElement {
            n: bare_element(rest)?,
        },
        "hold" | "release" => {
            let hold = verb == "hold";
            if let Some(name) = rest.strip_prefix("mouse ") {
                let button = Button::parse(name).ok_or("unknown mouse button")?;
                return Ok(if hold {
                    Line::HoldMouse { button }
                } else {
                    Line::ReleaseMouse { button }
                });
            }
            match rest {
                "all" if !hold => Line::ReleaseAll,
                key if !is_key(key) => return Err(format!("unknown key {key:?}")),
                "ctrl" | "shift" | "alt" | "super" if hold => Line::Hold { key: rest.into() },
                _ if hold => return Err("only ctrl, shift, alt and super can be held".into()),
                key => Line::Release { key: key.into() },
            }
        }
        "wait" => match rest.parse() {
            Ok(ms @ 0..=MAX_WAIT_MS) => Line::Wait { ms },
            _ => return Err("wait out of range".into()),
        },
        "open" => {
            let name = only_text(rest, MAX_OPEN_CHARS)?;
            if name.trim().is_empty() || name.chars().any(char::is_control) {
                return Err("open needs a name".into());
            }
            Line::Open { name }
        }
        "workspace" => Line::ShowWorkspace {
            at: WorkspaceAt::parse(rest)?,
        },
        "movetoworkspace" => Line::MoveToWorkspace {
            at: WorkspaceAt::parse(rest)?,
        },
        "point" if on_element => {
            let (n, label) = element(rest)?;
            Line::PointElement {
                n,
                label: optional_label(label)?,
            }
        }
        "point" => {
            let mut parts = rest.splitn(3, ' ');
            let (x, y) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let [x, y] = numbers(&format!("{x} {y}"))?;
            Line::Show(Shape::Point {
                x,
                y,
                label: optional_label(parts.next().unwrap_or(""))?,
            })
        }
        "circle" => {
            let [x, y, r] = numbers(rest)?;
            Line::Show(Shape::Circle { x, y, r })
        }
        "arrow" => {
            let [x1, y1, x2, y2] = numbers(rest)?;
            Line::Show(Shape::Arrow { x1, y1, x2, y2 })
        }
        "highlight" => {
            let [x, y, w, h] = numbers(rest)?;
            Line::Show(Shape::Highlight { x, y, w, h })
        }
        "clear" if rest.is_empty() => Line::Clear,
        "say" => Line::Say {
            text: only_text(rest, long)?,
        },
        "done" => Line::Done {
            text: only_text(rest, long)?,
        },
        "note" => Line::Note {
            text: only_text(rest, long)?,
        },
        "task" | "inspect" => Line::BrainOnly,
        _ => return Err(format!("unknown command {verb:?}")),
    })
}

pub const MODIFIERS: [&str; 4] = ["ctrl", "alt", "shift", "super"];
const NAMED_KEYS: [&str; 29] = [
    "return",
    "tab",
    "space",
    "backspace",
    "delete",
    "escape",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "left",
    "right",
    "up",
    "down",
    "menu",
    "print",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// The key names the brain sends (`brain/src/freefall/keys.py`).
pub fn is_key(name: &str) -> bool {
    if name.len() == 1 {
        return name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "=-[]';\\,/.`".contains(c));
    }
    !name.is_empty() && (MODIFIERS.contains(&name) || NAMED_KEYS.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_command() {
        let button = Button::Right;
        for (text, line) in [
            ("move 640 360", Line::Move { x: 640, y: 360 }),
            (
                "click 640 360 right x2",
                Line::Click {
                    x: 640,
                    y: 360,
                    button,
                    count: 2,
                },
            ),
            (
                "double 1 2",
                Line::Click {
                    x: 1,
                    y: 2,
                    button: Button::Left,
                    count: 2,
                },
            ),
            (
                "drag 1 2 3 4",
                Line::Drag {
                    x1: 1,
                    y1: 2,
                    x2: 3,
                    y2: 4,
                },
            ),
            (
                "scroll 1 2 0 -360",
                Line::Scroll {
                    x: 1,
                    y: 2,
                    dx: 0,
                    dy: -360,
                },
            ),
            (
                r#"type "hello \"you\"\n\\""#,
                Line::Type {
                    text: "hello \"you\"\n\\".into(),
                },
            ),
            (
                "press ctrl+shift+t",
                Line::Press {
                    keys: vec!["ctrl".into(), "shift".into(), "t".into()],
                },
            ),
            ("press #3", Line::PressElement { n: 3 }),
            (
                r#"type #2 "Jev""#,
                Line::TypeElement {
                    n: 2,
                    text: "Jev".into(),
                },
            ),
            ("focus #9", Line::FocusElement { n: 9 }),
            (
                "hold shift",
                Line::Hold {
                    key: "shift".into(),
                },
            ),
            ("hold mouse right", Line::HoldMouse { button }),
            ("release mouse right", Line::ReleaseMouse { button }),
            ("release all", Line::ReleaseAll),
            ("wait 250", Line::Wait { ms: 250 }),
            (
                r#"open "Text Editor""#,
                Line::Open {
                    name: "Text Editor".into(),
                },
            ),
            (
                r#"point 5 6 "Here it is""#,
                Line::Show(Shape::Point {
                    x: 5,
                    y: 6,
                    label: "Here it is".into(),
                }),
            ),
            (
                "point #4",
                Line::PointElement {
                    n: 4,
                    label: String::new(),
                },
            ),
            (
                "circle 5 6 7",
                Line::Show(Shape::Circle { x: 5, y: 6, r: 7 }),
            ),
            ("clear", Line::Clear),
            (
                "workspace 3",
                Line::ShowWorkspace {
                    at: WorkspaceAt::Number(3),
                },
            ),
            (
                "movetoworkspace empty",
                Line::MoveToWorkspace {
                    at: WorkspaceAt::Empty,
                },
            ),
            (r#"say "hi""#, Line::Say { text: "hi".into() }),
            (r#"task add "x""#, Line::BrainOnly),
        ] {
            assert_eq!(parse(text), Ok(line), "{text}");
        }
    }

    #[test]
    fn refuses_anything_not_in_the_strict_spelling() {
        for bad in [
            "",
            "click",
            "click 1 2",
            "click 1 2 sideways",
            "click 1 2 left x9",
            "type hello",
            r#"type "a" b"#,
            r#"type "a"#,
            "press",
            "press a++b",
            "press cmd+q",
            "focus 3",
            "press #0",
            "press #3 x",
            "wait 99999",
            "rm -rf /",
            "move 1 2 3",
            "hold all",
            "release mouse",
            r#"open """#,
            "clear all",
            "point 5",
            "workspace",
            "workspace 0",
            "workspace 101",
            "workspace -1",
            "workspace special:music",
            "workspace 3 4",
            "movetoworkspace",
            "movetoworkspace next",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&format!("type \"{}\"", "a".repeat(MAX_TYPE_CHARS + 1))).is_err());
    }

    #[test]
    fn guide_mode_never_gets_an_acting_line() {
        for line in [
            "click 1 2 left",
            "press a",
            r#"open "x""#,
            "release all",
            r#"type "x""#,
            "move 1 2",
            "press #1",
            "workspace 2",
            "movetoworkspace empty",
        ] {
            assert!(parse(line).unwrap().acts(), "{line}");
        }
        for line in [
            "point 1 2",
            "point #1",
            "clear",
            "circle 1 2 3",
            r#"say "x""#,
            "wait 5",
            "inspect 1 2 3 4",
        ] {
            assert!(!parse(line).unwrap().acts(), "{line}");
        }
    }
}
