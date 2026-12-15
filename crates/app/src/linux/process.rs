//! When a process started, so a reused pid is never taken for the same app.

fn start_from_stat(stat: &str) -> Option<u64> {
    // The command name is in parentheses and may contain anything.
    let after_name = &stat[stat.rfind(')')? + 1..];
    after_name.split_whitespace().nth(19)?.parse().ok()
}

pub fn started(pid: u32) -> Option<u64> {
    start_from_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_start_time_past_odd_names() {
        let stat = "42 (my app) (x)) S 1 42 42 0 -1 4194560 1000 0 0 0 12 3 0 0 20 0 4 0 987654 123456789 2000";
        assert_eq!(start_from_stat(stat), Some(987654));
        assert_eq!(start_from_stat("42 (x) S 1"), None);
        assert!(started(std::process::id()).is_some());
    }
}
