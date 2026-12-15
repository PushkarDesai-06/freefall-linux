//! A last look at what a click is about to press.
//!
//! The brain asks before risky steps, but for a plain pixel click it only
//! knows the coordinates. The app can read the button's name, so it asks too
//! when the name says something that cannot be taken back.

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

/// Names where one of those words is harmless.
const ORDINARY: [&str; 3] = ["order by", "sort order", "post code"];

pub fn is_risky(name: &str) -> bool {
    let name = name.to_lowercase();
    if ORDINARY.iter().any(|o| name.contains(o)) {
        return false;
    }
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
        .any(|w| RISKY.contains(&w))
}

#[cfg(test)]
mod tests {
    use super::*;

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
