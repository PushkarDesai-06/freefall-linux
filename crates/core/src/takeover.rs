//! What the user's own keyboard and mouse mean while the agent works.

pub const ESCAPE_WINDOW_S: f64 = 1.0;
const MOVES_TO_TAKE_OVER: usize = 3;
const MOVE_WINDOW_S: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEvent {
    Escape,
    Key,
    Button,
    Scroll,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignore,
    TakeOver,
    StopEverything,
}

#[derive(Debug, Default)]
pub struct Watcher {
    last_escape: Option<f64>,
    moves: Vec<f64>,
}

impl Watcher {
    /// `driving`: the agent is using the real pointer and keyboard, so any
    /// user input takes them back. In Background mode the user keeps working
    /// and only Esc twice means anything.
    pub fn observe(&mut self, event: UserEvent, t: f64, driving: bool) -> Decision {
        if event == UserEvent::Escape {
            if self
                .last_escape
                .is_some_and(|last| (0.0..=ESCAPE_WINDOW_S).contains(&(t - last)))
            {
                self.last_escape = None;
                return Decision::StopEverything;
            }
            self.last_escape = Some(t);
        } else if event == UserEvent::Key {
            self.last_escape = None;
        }
        if !driving {
            return Decision::Ignore;
        }
        if event != UserEvent::Move {
            return Decision::TakeOver;
        }
        // One bump of the desk is not a takeover.
        self.moves.retain(|m| t - m <= MOVE_WINDOW_S);
        self.moves.push(t);
        if self.moves.len() >= MOVES_TO_TAKE_OVER {
            Decision::TakeOver
        } else {
            Decision::Ignore
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::*;

    #[test]
    fn escape_twice_within_a_second_stops_everything() {
        let mut w = Watcher::default();
        assert_eq!(w.observe(UserEvent::Escape, 0.0, false), Ignore);
        assert_eq!(w.observe(UserEvent::Escape, 1.5, false), Ignore);
        assert_eq!(w.observe(UserEvent::Escape, 2.2, false), StopEverything);
        assert_eq!(w.observe(UserEvent::Escape, 2.3, false), Ignore);
        assert_eq!(w.observe(UserEvent::Key, 2.4, false), Ignore);
        assert_eq!(
            w.observe(UserEvent::Escape, 2.5, false),
            Ignore,
            "another key in between"
        );
    }

    #[test]
    fn user_input_takes_over_only_while_driving() {
        let mut w = Watcher::default();
        assert_eq!(w.observe(UserEvent::Button, 0.0, false), Ignore);
        assert_eq!(w.observe(UserEvent::Button, 0.0, true), TakeOver);
        assert_eq!(w.observe(UserEvent::Move, 1.0, true), Ignore);
        assert_eq!(w.observe(UserEvent::Move, 1.1, true), Ignore);
        assert_eq!(w.observe(UserEvent::Move, 1.2, true), TakeOver);
        assert_eq!(w.observe(UserEvent::Escape, 9.0, true), TakeOver);
    }
}
