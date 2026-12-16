//! Command lines and error codes in plain words, for the window.

use crate::lines::{self, Button, Line, Shape};

pub fn short(text: &str) -> String {
    let one_line = text.replace('\n', " ⏎ ");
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
    let mut chars = key.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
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

/// For a question: text to be typed in full, and where Enter is pressed. What
/// the user says yes to must not be cut off.
pub fn describe_fully(line: &str, target: Option<&str>) -> String {
    let Ok(Line::Type { text } | Line::TypeElement { text, .. }) = lines::parse(line) else {
        return describe(line, target);
    };
    let enters = text.matches('\n').count();
    let whole = format!("type “{}”", text.replace('\n', " ⏎ "));
    match enters {
        0 => whole,
        1 => format!("{whole}, pressing Enter once"),
        n => format!("{whole}, pressing Enter {n} times"),
    }
}

/// "press ctrl+s" -> "press Ctrl+S". Text that is not a command stays as it is.
/// `target` names the button or field the line is aimed at.
pub fn describe(line: &str, target: Option<&str>) -> String {
    let combo = |keys: &[String]| {
        keys.iter()
            .map(|k| key_name(k))
            .collect::<Vec<_>>()
            .join("+")
    };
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
            target.map_or("click".into(), |t| format!("click “{}”", short(t)))
        }
        Ok(Line::Click { count: 2, .. }) => "double click".into(),
        Ok(Line::Click { .. }) => "triple click".into(),
        Ok(Line::Drag { .. }) => "drag".into(),
        Ok(Line::Scroll { dy, .. }) if dy > 0 => "scroll down".into(),
        Ok(Line::Scroll { dy, .. }) if dy < 0 => "scroll up".into(),
        Ok(Line::Scroll { .. }) => "scroll sideways".into(),
        Ok(Line::Type { text } | Line::TypeElement { text, .. }) => {
            format!("type “{}”", short(&text))
        }
        Ok(Line::Press { keys }) => format!("press {}", combo(&keys)),
        Ok(Line::Hold { key }) => format!("hold {}", key_name(&key)),
        Ok(Line::Release { key }) => format!("let go of {}", key_name(&key)),
        Ok(Line::HoldMouse { .. }) => "hold the mouse button".into(),
        Ok(Line::ReleaseMouse { .. }) => "let go of the mouse button".into(),
        Ok(Line::ReleaseAll) => "let go of everything".into(),
        Ok(Line::Wait { .. }) => "wait".into(),
        Ok(Line::Open { name }) => format!("open {name}"),
        Ok(Line::PressElement { .. }) => format!(
            "press {}",
            target.map_or("a button".into(), |t| format!("“{}”", short(t)))
        ),
        Ok(Line::FocusElement { .. }) => format!(
            "select {}",
            target.map_or("a field".into(), |t| format!("“{}”", short(t)))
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
        "own_window" => "that is Freefall's own window",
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
        assert_eq!(explain("needs_drive"), "only Drive mode can do that");
        assert_eq!(explain("input_failed: no pointer"), "no pointer");
    }
}
