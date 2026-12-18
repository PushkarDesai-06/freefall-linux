//! Command lines and error codes in plain words, for the window.

use crate::lines::{self, Button, Line, Shape, WorkspaceAt};

/// How a task ends that the user stopped, which is no failure.
pub const STOPPED: &str = "Stopped";
pub const TAKEN_OVER: &str = "Stopped because you took over";
/// How the brain begins when the user said no to a step.
const REFUSED: &str = "Stopped: you did not allow";

pub fn stopped_by_user(summary: &str) -> bool {
    [STOPPED, TAKEN_OVER].contains(&summary) || summary.starts_with(REFUSED)
}

pub fn in_one_line(text: &str) -> String {
    text.replace('\n', " ⏎ ")
}

pub fn short(text: &str) -> String {
    let one_line = in_one_line(text);
    if one_line.chars().count() <= 60 {
        one_line
    } else {
        one_line.chars().take(59).collect::<String>() + "…"
    }
}

fn key_name(key: &str) -> String {
    let named = match key {
        "return" => "Enter",
        "pageup" => "Page Up",
        "pagedown" => "Page Down",
        _ => "",
    };
    if !named.is_empty() {
        return named.into();
    }
    capitalized(key)
}

/// The brain puts what a line is aimed at behind it: `press #3 (button "Send")`.
pub fn split_note(summary: &str) -> (&str, &str) {
    let cuts = summary
        .match_indices(" (")
        .map(|(i, _)| (&summary[..i], &summary[i + 2..]));
    cuts.into_iter()
        .find(|(line, _)| lines::parse(line).is_ok())
        .unwrap_or((summary, ""))
}

pub fn quoted(note: &str) -> Option<&str> {
    let (_, rest) = note.split_once('"')?;
    rest.rsplit_once('"')
        .map(|(inside, _)| inside)
        .filter(|s| !s.is_empty())
}

/// "send it to Bob." as a headline: "Send it to Bob?"
pub fn as_question(text: &str) -> String {
    let text = text.trim().trim_end_matches(['.', '?']);
    format!("{}?", capitalized(text))
}

pub fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

const MODIFIERS: [&str; 4] = ["ctrl", "shift", "alt", "super"];

/// What the brain says is held: `press delete (held: ctrl, shift)`.
pub fn held_in(note: &str) -> Vec<String> {
    let last = note.rsplit('(').next().unwrap_or_default();
    let held = last
        .strip_prefix("held: ")
        .and_then(|h| h.strip_suffix(')'));
    let keys: Vec<&str> = held.map_or(Vec::new(), |held| held.split(", ").collect());
    // An app can call its button anything.
    if keys.iter().any(|k| !MODIFIERS.contains(k)) {
        return Vec::new();
    }
    keys.into_iter().map(str::to_string).collect()
}

/// A key or a click can do something else while other keys are down.
pub fn while_holding(step: String, held: &[String]) -> String {
    if held.is_empty() {
        return step;
    }
    format!("{step} while holding {}", combination(held))
}

/// The keys that press a button, unless it is the usual way. Ctrl+Enter may
/// well do something else than Enter, or than Ctrl+Space.
pub fn pressed_with(step: String, keys: &[String], held: &[String]) -> String {
    let mut all = held.to_vec();
    all.extend(keys.iter().filter(|k| !held.contains(k)).cloned());
    match all.as_slice() {
        [key] if matches!(key.as_str(), "return" | "space") => step,
        _ => format!("{step} with {}", combination(&all)),
    }
}

fn combination(keys: &[String]) -> String {
    let keys: Vec<String> = keys.iter().map(|k| key_name(k)).collect();
    keys.join("+")
}

/// "Send it to Bob." after "Freefall wants to": "send it to Bob".
pub fn inside_a_sentence(text: &str) -> String {
    let text = text.trim().trim_end_matches('.');
    let mut letters = text.chars();
    match (letters.next(), letters.next()) {
        (Some(first), Some(second)) if second.is_lowercase() => {
            first.to_lowercase().chain(text.chars().skip(1)).collect()
        }
        _ => text.into(),
    }
}

/// For a question: everything in full, and where Enter is pressed. What the
/// user says yes to must not be cut off.
pub fn describe_fully(line: &str, target: Option<&str>) -> String {
    let whole = say(line, target, in_one_line);
    let Ok(Line::Type { text } | Line::TypeElement { text, .. }) = lines::parse(line) else {
        return whole;
    };
    let enters = text.matches('\n').count();
    match enters {
        0 => whole,
        1 => format!("{whole}, pressing Enter once"),
        n => format!("{whole}, pressing Enter {n} times"),
    }
}

/// "press ctrl+s" -> "press Ctrl+S". Text that is not a command stays as it is.
/// `target` names the button or field the line is aimed at.
pub fn describe(line: &str, target: Option<&str>) -> String {
    say(line, target, short)
}

fn say(line: &str, target: Option<&str>, quote: fn(&str) -> String) -> String {
    match lines::parse(line) {
        Ok(Line::Move { .. }) => "move the pointer".into(),
        Ok(Line::Click {
            button: Button::Right,
            ..
        }) => "right click".into(),
        Ok(Line::Click {
            button: Button::Middle,
            ..
        }) => "middle click".into(),
        Ok(Line::Click { count: 1, .. }) => {
            target.map_or("click".into(), |t| format!("click “{}”", quote(t)))
        }
        Ok(Line::Click { count: 2, .. }) => "double click".into(),
        Ok(Line::Click { .. }) => "triple click".into(),
        Ok(Line::Drag { .. }) => "drag".into(),
        Ok(Line::Scroll { dy, .. }) if dy > 0 => "scroll down".into(),
        Ok(Line::Scroll { dy, .. }) if dy < 0 => "scroll up".into(),
        Ok(Line::Scroll { .. }) => "scroll sideways".into(),
        Ok(Line::Type { text } | Line::TypeElement { text, .. }) => {
            format!("type “{}”", quote(&text))
        }
        Ok(Line::Press { keys }) => format!("press {}", combination(&keys)),
        Ok(Line::Hold { key }) => format!("hold {}", key_name(&key)),
        Ok(Line::Release { key }) => format!("let go of {}", key_name(&key)),
        Ok(Line::HoldMouse { .. }) => "hold the mouse button".into(),
        Ok(Line::ReleaseMouse { .. }) => "let go of the mouse button".into(),
        Ok(Line::ReleaseAll) => "let go of everything".into(),
        Ok(Line::Wait { .. }) => "wait".into(),
        Ok(Line::Open { name }) => format!("open {name}"),
        Ok(Line::ShowWorkspace {
            at: WorkspaceAt::Empty,
        }) => "show an empty workspace".into(),
        Ok(Line::ShowWorkspace { at }) => format!("show workspace {at}"),
        Ok(Line::MoveToWorkspace {
            at: WorkspaceAt::Empty,
        }) => "give the window a workspace of its own".into(),
        Ok(Line::MoveToWorkspace { at }) => format!("move the window to workspace {at}"),
        Ok(Line::PressElement { .. }) => format!(
            "press {}",
            target.map_or("a button".into(), |t| format!("“{}”", quote(t)))
        ),
        Ok(Line::FocusElement { .. }) => format!(
            "select {}",
            target.map_or("a field".into(), |t| format!("“{}”", quote(t)))
        ),
        Ok(Line::PointElement { .. } | Line::Show(Shape::Point { .. })) => "point".into(),
        Ok(Line::Show(_)) => "draw".into(),
        _ => line.into(),
    }
}

/// Why a step did not run. The model sees the code; the user sees this.
pub fn explain(error: &str) -> String {
    let (code, detail) = error
        .split_once(':')
        .map_or((error, ""), |(c, d)| (c, d.trim()));
    let plain = match code {
        "stale_target" => "the window changed first",
        "no_element_here" => "nothing there can be pressed",
        "no_elements_in_app" => "this app hides its buttons; see `freefall doctor`",
        "element_disabled" => "it is greyed out",
        "needs_drive" => "only Drive mode can do that",
        "open_not_found" => "nothing by that name",
        "off_target_app" | "off_target_window" | "off_target_element" => {
            "outside the app you picked"
        }
        "blocked_shortcut" => "that shortcut belongs to the desktop",
        "own_window" => "this panel was in the way",
        "not_editable" => "it does not take that text",
        "interrupted" => "stopped",
        "not_confirmed" => "you said no",
        "mode_unavailable" => "not in this mode",
        "no_frame_mapping" => "the picture was too old",
        _ => {
            return if detail.is_empty() {
                code.into()
            } else {
                detail.into()
            };
        }
    };
    plain.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_purpose_goes_on_from_wants_to() {
        assert_eq!(inside_a_sentence("Send it to Bob."), "send it to Bob");
        assert_eq!(inside_a_sentence("RSVP yes"), "RSVP yes");
        assert_eq!(as_question("send it to Bob."), "Send it to Bob?");
    }

    #[test]
    fn separates_the_line_from_what_it_is_aimed_at() {
        let (line, note) = split_note("press #3 (button \"Send (now)\")");
        assert_eq!((line, quoted(note)), ("press #3", Some("Send (now)")));
        assert_eq!(split_note("click 1 2 left"), ("click 1 2 left", ""));
        assert_eq!(split_note("type \"a (b)\""), ("type \"a (b)\"", ""));
        assert_eq!(quoted("button"), None);
    }

    #[test]
    fn says_steps_in_plain_words() {
        let describe = |line: &str| super::describe(line, None);
        assert_eq!(describe("press ctrl+shift+t"), "press Ctrl+Shift+T");
        assert_eq!(describe("press #3"), "press a button");
        assert_eq!(super::describe("press #3", Some("Send")), "press “Send”");
        assert_eq!(describe("click 5 6 left x2"), "double click");
        assert_eq!(describe("type \"a\\nb\""), "type “a ⏎ b”");
        assert_eq!(
            describe("press #3 (button \"Send\")"),
            "press #3 (button \"Send\")"
        );
        assert_eq!(
            describe(&format!("type \"{}\"", "x".repeat(99)))
                .chars()
                .count(),
            67
        );
        let long = "Delete ".repeat(20);
        assert!(describe_fully("press #3", Some(&long)).contains(&long));
        let held = held_in("button \"Send\") (held: ctrl, shift)");
        let step = while_holding("press Enter".into(), &held);
        assert_eq!(step, "press Enter while holding Ctrl+Shift");
        for name in ["Send", "Delete items held: 3", "Delete (held: shift)"] {
            assert_eq!(held_in(&format!("button \"{name}\")")), [""; 0]);
        }
        assert_eq!(held_in("held: shift)"), ["shift"]);
        assert!(stopped_by_user("Stopped: you did not allow the next step"));
        assert!(!stopped_by_user("Stopped because the brain is gone"));
        assert_eq!(explain("needs_drive"), "only Drive mode can do that");
        assert_eq!(explain("input_failed: no pointer"), "no pointer");
    }
}
