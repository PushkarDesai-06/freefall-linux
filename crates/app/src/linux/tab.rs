//! Tab as a yes while another app has the keyboard.
//!
//! Hyprland holds the key back from the app and tells Freefall instead. In a
//! form, Tab would move on to another field right before the agreed step.

use std::cell::Cell;
use std::io::{BufRead, BufReader};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::hypr::{Bind, Hypr};

const KEYCODE: u32 = 23;
/// Hyprland lets go of the key by itself this long after the question, should
/// Freefall be gone by then.
const SPARE: Duration = Duration::from_secs(1);

pub struct TabKey {
    hypr: Hypr,
    events: UnixStream,
    name: String,
    end: Instant,
    held: Cell<bool>,
}

impl TabKey {
    /// `pressed` runs on another thread. None: Tab cannot be had.
    pub fn listen(limit: Duration, pressed: impl Fn() + Send + 'static) -> Option<TabKey> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let hypr = Hypr::connect().ok()?;
        if !is_free(&hypr) {
            return None;
        }
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("freefall-tab-{}-{count}", std::process::id());
        let events = hypr.events().ok()?;
        let lines = BufReader::new(events.try_clone().ok()?).split(b'\n');
        let wanted = format!("custom>>{name}").into_bytes();
        std::thread::Builder::new()
            .name("tab-key".into())
            .spawn(move || {
                lines
                    .map_while(Result::ok)
                    .filter(|line| *line == wanted)
                    .for_each(|_| pressed());
            })
            .ok()?;
        Some(TabKey {
            hypr,
            events,
            name,
            end: Instant::now() + limit + SPARE,
            held: Cell::new(false),
        })
    }

    /// Takes the key from the apps. False: it cannot be had any more.
    pub fn hold(&self) -> bool {
        if !self.held.get() {
            let left = self.end.saturating_duration_since(Instant::now());
            if !is_free(&self.hypr) {
                return false;
            }
            self.held.set(true);
            if self.hypr.eval(&take(&self.name, left)).is_err() {
                // An answer that got lost does not mean that nothing happened.
                self.let_go();
                return false;
            }
        }
        true
    }

    pub fn let_go(&self) {
        if self.held.replace(false) {
            self.hypr.eval(&give_back(&self.name)).ok();
        }
    }

    /// Lets the app have a press that was kept from it.
    pub fn pass_on(&self) {
        if let Some(window) = self.hypr.active() {
            self.hypr
                .send_keys(window, &[(KEYCODE, String::new())])
                .ok();
        }
    }

    pub fn is_held(&self) -> bool {
        self.held.get()
    }

    /// Hyprland gives the key back by itself once it was pressed.
    pub fn was_pressed(&self) {
        self.held.set(false);
    }
}

impl Drop for TabKey {
    fn drop(&mut self) {
        self.let_go();
        self.events.shutdown(Shutdown::Both).ok();
    }
}

/// Giving the key back takes every binding of Tab alone away, so the user must
/// not have one. They may have made one since the last question.
fn is_free(hypr: &Hypr) -> bool {
    hypr.binds().is_ok_and(|binds| !binds.iter().any(is_tab))
}

fn is_tab(bind: &Bind) -> bool {
    bind.modmask == 0 && (bind.key.eq_ignore_ascii_case("tab") || bind.keycode == KEYCODE)
}

/// Goes by the key's name and never by what `hl.bind` returns: Hyprland 0.56
/// crashes when such a handle is used after its binding is gone.
fn give_back(name: &str) -> String {
    format!("if freefall_tab == \"{name}\" then freefall_tab = nil hl.unbind(\"TAB\") end")
}

fn take(name: &str, left: Duration) -> String {
    let give_back = give_back(name);
    format!(
        "freefall_tab = \"{name}\" \
         hl.bind(\"TAB\", function() {give_back} hl.dispatch(hl.dsp.event(\"{name}\")) end) \
         hl.timer(function() {give_back} end, {{timeout={}, type=\"oneshot\"}})",
        left.as_millis().max(1)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tab_alone_is_taken_by_the_user() {
        let bind = |modmask, key: &str, keycode| Bind {
            modmask,
            key: key.into(),
            keycode,
            mouse: false,
            submap: String::new(),
        };
        assert!(is_tab(&bind(0, "TAB", 0)) && is_tab(&bind(0, "tab", 0)));
        assert!(is_tab(&bind(0, "", KEYCODE)));
        assert!(!is_tab(&bind(8, "TAB", 0)), "Alt+Tab is another shortcut");
        assert!(!is_tab(&bind(0, "F1", 0)));
    }
}
