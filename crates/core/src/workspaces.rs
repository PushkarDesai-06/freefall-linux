//! Workspaces as the agent may use them: which one is empty, whose windows
//! are on one, and what the model is told about them.
//!
//! The rule that keeps the user's things safe: `empty` only ever means a
//! workspace with no window on it, and a workspace that has windows is
//! named to the user before one more window joins them.

use crate::desktop::{Desktop, Window, WindowId};
use crate::lines::{MAX_WORKSPACE, WorkspaceAt};

/// The longest workspace summary the model is sent.
const MAX_SUMMARY_CHARS: usize = 400;

pub struct Layout {
    windows: Vec<Window>,
    shown: Vec<(u32, i64)>,
}

impl Layout {
    /// Fails rather than guess: a workspace the desktop did not describe
    /// is not an empty one.
    pub fn read(desktop: &mut impl Desktop) -> Result<Layout, String> {
        let unknown = |e: String| {
            format!("stale_target: the desktop did not say which windows are where ({e})")
        };
        Ok(Layout {
            windows: desktop.every_window().map_err(unknown)?,
            shown: desktop.shown_workspaces().map_err(unknown)?,
        })
    }

    #[cfg(test)]
    fn of(windows: Vec<Window>, shown: Vec<(u32, i64)>) -> Layout {
        Layout { windows, shown }
    }

    /// The workspace each display shows: (display, workspace).
    pub fn shown(&self) -> &[(u32, i64)] {
        &self.shown
    }

    /// The windows on a workspace, leaving out `except`.
    pub fn on(&self, workspace: i64, except: Option<WindowId>) -> Vec<&Window> {
        self.windows
            .iter()
            .filter(|w| w.workspace == workspace && Some(w.id) != except)
            .collect()
    }

    /// The display a workspace lives on. None: it does not exist yet, so it
    /// opens where it is first shown.
    fn display_of(&self, workspace: i64) -> Option<u32> {
        let shown = self.shown.iter().find(|(_, w)| *w == workspace);
        let held = self.windows.iter().find(|w| w.workspace == workspace);
        shown.map(|(d, _)| *d).or(held.map(|w| w.display))
    }

    /// The lowest-numbered workspace with no window on it, other than
    /// `except`, that no other display shows.
    pub fn first_empty(&self, display: u32, except: Option<WindowId>) -> Option<i64> {
        (1..=MAX_WORKSPACE).find(|n| {
            self.on(*n, except).is_empty() && self.display_of(*n).is_none_or(|d| d == display)
        })
    }

    /// The number a line goes to. A workspace on another display is refused:
    /// the frames the model sees are of one display.
    pub fn resolve(
        &self,
        at: WorkspaceAt,
        display: u32,
        except: Option<WindowId>,
    ) -> Result<i64, String> {
        match at {
            WorkspaceAt::Empty => self
                .first_empty(display, except)
                .ok_or_else(|| "off_target_display: every workspace is in use".into()),
            WorkspaceAt::Number(n) => match self.display_of(n) {
                Some(d) if d != display => Err(format!(
                    "off_target_display: workspace {n} is on another screen"
                )),
                _ => Ok(n),
            },
        }
    }

    /// One line for the model about one display: app names, never titles.
    pub fn summary(&self, display: u32) -> String {
        let shown = self
            .shown
            .iter()
            .find(|(d, _)| *d == display)
            .map(|(_, w)| *w);
        let mut numbers: Vec<i64> = self
            .windows
            .iter()
            .filter(|w| w.display == display && w.workspace > 0)
            .map(|w| w.workspace)
            .chain(shown.filter(|w| *w > 0))
            .collect();
        numbers.sort_unstable();
        numbers.dedup();
        let parts: Vec<String> = numbers
            .iter()
            .map(|n| {
                let names = apps(&self.on(*n, None));
                let mark = if Some(*n) == shown { " (shown)" } else { "" };
                let names = if names.is_empty() {
                    "empty".into()
                } else {
                    names
                };
                format!("{n}{mark}: {names}")
            })
            .collect();
        let mut line = parts.join("; ");
        if line.chars().count() > MAX_SUMMARY_CHARS {
            line = line.chars().take(MAX_SUMMARY_CHARS).collect::<String>() + "…";
        }
        line
    }

    /// What the model may know with one app only: how crowded its workspace is.
    pub fn summary_for(&self, window: &Window) -> String {
        let others = self.on(window.workspace, Some(window.id)).len();
        match others {
            0 => format!(
                "{} has workspace {} to itself",
                window.app, window.workspace
            ),
            1 => format!(
                "{} shares workspace {} with 1 other window",
                window.app, window.workspace
            ),
            n => format!(
                "{} shares workspace {} with {n} other windows",
                window.app, window.workspace
            ),
        }
    }
}

/// "Mail, Files (2)": each app once, with how many windows it has there.
pub fn apps(windows: &[&Window]) -> String {
    let mut names: Vec<(&str, usize)> = vec![];
    for w in windows {
        match names.iter_mut().find(|(n, _)| *n == w.app) {
            Some((_, count)) => *count += 1,
            None => names.push((&w.app, 1)),
        }
    }
    let one = |(name, count): &(&str, usize)| match count {
        1 => name.to_string(),
        n => format!("{name} ({n})"),
    };
    names.iter().map(one).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::{SCREEN, window};

    fn on(id: u64, app: &str, workspace: i64, display: u32) -> Window {
        Window {
            workspace,
            display,
            visible: workspace == 1,
            ..window(id, id as u32, app, SCREEN)
        }
    }

    fn layout() -> Layout {
        Layout::of(
            vec![
                on(1, "Notes", 1, 0),
                on(2, "Mail", 1, 0),
                on(3, "Files", 2, 0),
                on(4, "Files", 2, 0),
                on(5, "Music", -98, 0),
                on(6, "Chat", 4, 1),
            ],
            vec![(0, 1), (1, 4)],
        )
    }

    #[test]
    fn empty_means_no_window_at_all() {
        let l = layout();
        assert_eq!(l.first_empty(0, None), Some(3));
        assert_eq!(l.resolve(WorkspaceAt::Empty, 0, None), Ok(3));
        let lonely = Layout::of(vec![on(1, "Notes", 1, 0)], vec![(0, 1)]);
        assert_eq!(lonely.first_empty(0, Some(WindowId(1))), Some(1));
    }

    #[test]
    fn a_workspace_on_another_screen_is_not_taken() {
        let l = Layout::of(vec![on(1, "Notes", 1, 0)], vec![(0, 1), (1, 2)]);
        assert_eq!(l.first_empty(0, None), Some(3), "2 is shown on display 1");
        assert_eq!(l.first_empty(1, None), Some(2));
        let far = layout().resolve(WorkspaceAt::Number(4), 0, None);
        assert!(far.unwrap_err().starts_with("off_target_display"));
        assert_eq!(layout().resolve(WorkspaceAt::Number(9), 0, None), Ok(9));
    }

    #[test]
    fn the_model_hears_app_names_and_never_titles() {
        let mut l = layout();
        l.windows[0].title = "Bank statement".into();
        assert_eq!(l.summary(0), "1 (shown): Notes, Mail; 2: Files (2)");
        assert_eq!(l.summary(1), "4 (shown): Chat");
        let bare = Layout::of(vec![], vec![(0, 7)]);
        assert_eq!(bare.summary(0), "7 (shown): empty");
    }

    #[test]
    fn one_app_only_hears_how_crowded_it_is() {
        let l = layout();
        assert_eq!(
            l.summary_for(&l.windows[0]),
            "Notes shares workspace 1 with 1 other window"
        );
        assert_eq!(
            l.summary_for(&l.windows[5]),
            "Chat has workspace 4 to itself"
        );
    }
}
