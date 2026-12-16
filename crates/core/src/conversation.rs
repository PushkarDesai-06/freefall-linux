//! What was asked and answered since the user last started a new chat.

use crate::protocol::Exchange;
use crate::words;

const EXCHANGES: usize = 8;
const STEPS: usize = 12;
const CHARS: usize = 800;

#[derive(Default)]
pub struct Conversation {
    past: Vec<Exchange>,
    now: Option<Running>,
}

struct Running {
    user: String,
    steps: Vec<String>,
    said: Vec<String>,
}

fn cut(text: &str) -> String {
    text.chars().take(CHARS).collect()
}

impl Conversation {
    pub fn past(&self) -> &[Exchange] {
        &self.past
    }

    pub fn is_empty(&self) -> bool {
        self.past.is_empty() && self.now.is_none()
    }

    pub fn clear(&mut self) {
        *self = Conversation::default();
    }

    pub fn begin(&mut self, user: &str) {
        self.now = Some(Running {
            user: user.into(),
            steps: Vec::new(),
            said: Vec::new(),
        });
    }

    pub fn did(&mut self, step: &str) {
        if let Some(now) = &mut self.now {
            now.steps.push(words::short(step));
        }
    }

    pub fn said(&mut self, text: &str) {
        if let Some(now) = &mut self.now {
            now.said.push(text.into());
        }
    }

    pub fn end(&mut self, ok: bool, summary: &str) {
        let Some(mut now) = self.now.take() else {
            return;
        };
        // The answer often comes twice: once said, once as the summary.
        if !now.said.iter().any(|said| said == summary) {
            now.said.push(summary.into());
        }
        let steps = &now.steps[now.steps.len().saturating_sub(STEPS)..];
        self.past.push(Exchange {
            user: cut(&now.user),
            did: cut(&steps.join(", ")),
            answer: cut(now.said.join(" ").trim()),
            ok,
        });
        let old = self.past.len().saturating_sub(EXCHANGES);
        self.past.drain(..old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exchange_keeps_what_was_asked_done_and_answered() {
        let mut c = Conversation::default();
        c.begin("add Ada");
        assert!(c.past().is_empty() && !c.is_empty());
        c.did("click “Add”");
        c.did("type “Ada”");
        c.said("Added Ada.");
        c.end(true, "Added Ada.");
        c.begin("and Bob");
        c.end(false, "Stopped");
        let ada = Exchange {
            user: "add Ada".into(),
            did: "click “Add”, type “Ada”".into(),
            answer: "Added Ada.".into(),
            ok: true,
        };
        assert_eq!(c.past()[0], ada);
        assert_eq!(
            (c.past()[1].answer.as_str(), c.past()[1].ok),
            ("Stopped", false)
        );
    }

    #[test]
    fn only_so_much_is_kept() {
        let mut c = Conversation::default();
        for i in 0..20 {
            c.begin(&format!("{i} {}", "x".repeat(5000)));
            (0..100).for_each(|n| c.did(&format!("step {n}")));
            c.end(true, "ok");
        }
        assert_eq!(c.past().len(), EXCHANGES);
        assert!(c.past()[0].user.starts_with("12 "));
        assert_eq!(c.past()[0].user.chars().count(), CHARS);
        assert!(c.past()[0].did.starts_with("step 88,"));
    }

    #[test]
    fn a_new_chat_forgets_the_running_request_too() {
        let mut c = Conversation::default();
        c.begin("x");
        c.clear();
        c.did("click");
        c.end(true, "done");
        assert!(c.is_empty());
    }
}
