//! The one flag that stops input. Every backend checks it between events, so
//! Esc twice works in the middle of a long drag or a page of typing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The brain is gone, so nobody is in charge of what is still running.
    BrainLost,
    /// The user touched the mouse or keyboard while Drive mode was acting.
    UserInput,
    /// Esc twice, or the Stop button.
    Escape,
}

#[derive(Debug, Clone, Default)]
pub struct Abort(Arc<AtomicU8>);

pub const INTERRUPTED: &str = "interrupted";

impl Abort {
    pub fn trip(&self, reason: StopReason) {
        let value = match reason {
            StopReason::BrainLost => 1,
            StopReason::UserInput => 2,
            StopReason::Escape => 3,
        };
        self.0.fetch_max(value, Ordering::SeqCst);
    }

    pub fn reason(&self) -> Option<StopReason> {
        match self.0.load(Ordering::SeqCst) {
            0 => None,
            1 => Some(StopReason::BrainLost),
            2 => Some(StopReason::UserInput),
            _ => Some(StopReason::Escape),
        }
    }

    pub fn clear(&self) {
        self.0.store(0, Ordering::SeqCst);
    }

    pub fn check(&self) -> Result<(), String> {
        if self.reason().is_some() {
            Err(INTERRUPTED.into())
        } else {
            Ok(())
        }
    }

    pub fn sleep(&self, total: Duration) -> Result<(), String> {
        let end = Instant::now() + total;
        loop {
            self.check()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(8)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_outranks_user_input_and_ends_a_sleep() {
        let a = Abort::default();
        assert!(a.sleep(Duration::from_millis(2)).is_ok());
        a.trip(StopReason::Escape);
        a.trip(StopReason::UserInput);
        assert_eq!(a.reason(), Some(StopReason::Escape));
        let started = Instant::now();
        assert_eq!(a.sleep(Duration::from_secs(5)), Err(INTERRUPTED.into()));
        assert!(started.elapsed() < Duration::from_secs(1));
        a.clear();
        assert!(a.check().is_ok());
    }
}
