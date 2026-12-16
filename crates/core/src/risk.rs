//! A last look at what a click is about to press.
//!
//! The brain asks before risky steps, but for a plain pixel click it only
//! knows the coordinates. The app can read the button's name, so it asks too
//! when the name says something that cannot be taken back.

use crate::desktop::Element;

const RISKY: [&str; 25] = [
    "send",
    "delete",
    "remove",
    "erase",
    "trash",
    "discard",
    "wipe",
    "uninstall",
    "pay",
    "buy",
    "purchase",
    "order",
    "checkout",
    "subscribe",
    "donate",
    "transfer",
    "withdraw",
    "submit",
    "post",
    "publish",
    "authorize",
    "approve",
    "shutdown",
    "reboot",
    "overwrite",
];

const RISKY_PAIRS: [&str; 2] = ["shut down", "power off"];

/// What these do depends on what was asked before: "OK" may well delete.
const VAGUE: [&str; 30] = [
    "ok",
    "okay",
    "yes",
    "confirm",
    "continue",
    "proceed",
    "accept",
    "agree",
    "allow",
    "apply",
    "done",
    "finish",
    "complete",
    "go",
    "sure",
    "empty",
    "clear",
    "reset",
    "format",
    "permanently",
    "wire",
    "tweet",
    "share",
    "sign",
    "book",
    "reserve",
    "install",
    "invite",
    "password",
    "replace",
];

/// Where one of those words is harmless.
const ORDINARY: [&str; 3] = ["order by", "sort order", "post code"];

/// Rows, cells and links often hold whole sentences about sending or paying.
/// Only how those begin says what they do.
const WORDS_OF_A_SENTENCE: usize = 6;

pub fn is_risky(element: &Element) -> bool {
    says_any(element, &RISKY)
}

/// Is it clear from its name that pressing this cannot do harm?
pub fn is_harmless(element: &Element) -> bool {
    if element.secret {
        return false;
    }
    let named = [&element.name, &element.description]
        .iter()
        .any(|text| text.chars().any(char::is_alphanumeric));
    element.role == "field" || named && !is_risky(element) && !says_any(element, &VAGUE)
}

fn says_any(element: &Element, those: &[&str]) -> bool {
    let short = matches!(
        element.role,
        "button" | "menuitem" | "checkbox" | "radio" | "combobox" | "tab"
    );
    let words = if short {
        usize::MAX
    } else {
        WORDS_OF_A_SENTENCE
    };
    says(&element.name, words, those) || says(&element.description, words, those)
}

fn says(name: &str, at_most: usize, those: &[&str]) -> bool {
    let words: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(at_most)
        .map(str::to_lowercase)
        .collect();
    let mut text = format!(" {} ", words.join(" "));
    for ordinary in ORDINARY {
        text = text.replace(&format!(" {ordinary} "), " ");
    }
    text.split(' ').any(|w| those.contains(&w))
        || RISKY_PAIRS.iter().any(|p| text.contains(&format!(" {p} ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_risky(name: &str) -> bool {
        super::is_risky(&button(name, ""))
    }

    fn button(name: &str, description: &str) -> Element {
        Element {
            role: "button",
            name: name.into(),
            description: description.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_whole_label_and_its_hint_count() {
        assert!(is_risky("Delete sort order"));
        assert!(is_risky("Yes, I am sure that I want to delete this"));
        assert!(is_risky("Shut Down"));
        assert!(super::is_risky(&button("", "Send message")));
        let row = Element {
            role: "row",
            ..button("Ann: are we on for lunch, or shall I send a pizza", "")
        };
        assert!(!super::is_risky(&row));
    }

    #[test]
    fn harmless_only_when_the_name_says_so() {
        for name in ["Compose", "Reply", "Cancel", "Inbox (3)", "7"] {
            assert!(is_harmless(&button(name, "")), "{name}");
        }
        for name in ["", "➤", "OK", "Yes, continue", "Send", "Empty folder"] {
            assert!(!is_harmless(&button(name, "")), "{name}");
        }
        assert!(!is_harmless(&button("Next", "Pay now")));
        let field = Element {
            role: "field",
            ..Default::default()
        };
        assert!(is_harmless(&field));
        assert!(!is_harmless(&Element {
            secret: true,
            ..field
        }));
    }

    #[test]
    fn names_that_cannot_be_taken_back() {
        for name in [
            "Send",
            "Send message (Ctrl+Enter)",
            "Delete",
            "Pay $12.00",
            "Buy now",
            "Place order",
            "Move to trash",
        ] {
            assert!(is_risky(name), "{name}");
        }
        for name in [
            "Save",
            "Cancel",
            "Search",
            "Sender",
            "Sign in",
            "Order by date",
            "Compose",
            "",
            "Next",
        ] {
            assert!(!is_risky(name), "{name}");
        }
    }
}
