//! When a process started, so a reused pid is never taken for the same app.

use freefall_core::desktop::Process;

fn start_from_stat(stat: &str) -> Option<u64> {
    // The command name is in parentheses and may contain anything.
    let after_name = &stat[stat.rfind(')')? + 1..];
    after_name.split_whitespace().nth(19)?.parse().ok()
}

fn parent_from_stat(stat: &str) -> Option<u32> {
    let after_name = &stat[stat.rfind(')')? + 1..];
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// Is `pid` this process, or one it started?
pub fn belongs_to(pid: u32, ancestor: u32) -> bool {
    let mut at = pid;
    for _ in 0..16 {
        if at == ancestor {
            return true;
        }
        let stat = std::fs::read_to_string(format!("/proc/{at}/stat")).unwrap_or_default();
        match parent_from_stat(&stat) {
            Some(parent) if parent > 1 => at = parent,
            _ => return false,
        }
    }
    false
}

/// The .desktop file a process was started from, as GLib notes it.
pub fn desktop_file(pid: u32) -> Option<String> {
    let environment = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let entry = environment
        .split(|b| *b == 0)
        .find_map(|e| e.strip_prefix(b"GIO_LAUNCHED_DESKTOP_FILE="))?;
    String::from_utf8(entry.to_vec()).ok()
}

pub fn of(pid: u32) -> Option<Process> {
    let started = started(pid)?;
    Some(Process { pid, started })
}

pub fn started(pid: u32) -> Option<u64> {
    start_from_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_its_family() {
        let me = std::process::id();
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        assert!(belongs_to(child.id(), me) && belongs_to(me, me));
        assert!(!belongs_to(me, child.id()));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn reads_the_start_time_past_odd_names() {
        let stat = "42 (my app) (x)) S 1 42 42 0 -1 4194560 1000 0 0 0 12 3 0 0 20 0 4 0 987654 123456789 2000";
        assert_eq!(start_from_stat(stat), Some(987654));
        assert_eq!(start_from_stat("42 (x) S 1"), None);
        assert!(started(std::process::id()).is_some());
    }
}
