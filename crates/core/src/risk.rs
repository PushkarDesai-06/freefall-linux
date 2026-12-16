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

/// Where one of those words is harmless.
const ORDINARY: [&str; 3] = ["order by", "sort order", "post code"];

/// Rows, cells and links often hold whole sentences about sending or paying.
/// Only how those begin says what they do.
const WORDS_OF_A_SENTENCE: usize = 6;

pub fn is_risky(element: &Element) -> bool {
    let short = matches!(
        element.role,
        "button" | "menuitem" | "checkbox" | "radio" | "combobox" | "tab"
    );
    let words = if short {
        usize::MAX
    } else {
        WORDS_OF_A_SENTENCE
    };
    says_risky(&element.name, words) || says_risky(&element.description, words)
}

fn says_risky(name: &str, at_most: usize) -> bool {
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
    text.split(' ').any(|w| RISKY.contains(&w))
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
