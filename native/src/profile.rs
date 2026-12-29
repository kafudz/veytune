//! What a running yt-dlp and its helpers cost, sampled from `/proc`.
//! Sampling misses the last instant of a process, so figures are close
//! rather than exact.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// CPU time of the whole process tree.
    pub cpu: Duration,
    /// Most memory the tree held at one sample.
    pub peak_bytes: u64,
    /// How long a QuickJS helper was seen running (challenge solving).
    pub js: Duration,
}

pub struct Monitor {
    stop: mpsc::Sender<()>,
    thread: std::thread::JoinHandle<Usage>,
}

impl Monitor {
    pub fn start(pid: u32) -> Self {
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut usage = Usage::default();
            let mut last = Instant::now();
            loop {
                let elapsed = last.elapsed();
                last = Instant::now();
                sample(pid, elapsed, &mut usage);
                if stopped.recv_timeout(INTERVAL) != Err(RecvTimeoutError::Timeout) {
                    return usage;
                }
            }
        });
        Self { stop, thread }
    }

    pub fn finish(self) -> Usage {
        let _ = self.stop.send(());
        self.thread.join().unwrap_or_default()
    }
}

fn sample(root: u32, elapsed: Duration, usage: &mut Usage) {
    let mut pending = vec![root];
    let mut ticks = 0;
    let mut bytes = 0;
    let mut js = false;
    while let Some(pid) = pending.pop() {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some((name, own, reaped)) = parse_stat(&stat) else {
            continue;
        };
        // Helpers that have exited are counted in their parent's figure.
        ticks += own + reaped;
        js |= name.starts_with("qjs");
        bytes += resident_bytes(pid);
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for task in tasks.flatten() {
            if let Ok(children) = std::fs::read_to_string(task.path().join("children")) {
                pending.extend(
                    children
                        .split_whitespace()
                        .filter_map(|c| c.parse::<u32>().ok()),
                );
            }
        }
    }
    // SAFETY: sysconf reads a constant and has no preconditions.
    let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    let cpu = Duration::from_millis(ticks * 1000 / per_second);
    usage.cpu = usage.cpu.max(cpu);
    usage.peak_bytes = usage.peak_bytes.max(bytes);
    if js {
        usage.js += elapsed;
    }
}

/// Name, the process's own CPU ticks and those of children it has reaped.
fn parse_stat(stat: &str) -> Option<(&str, u64, u64)> {
    // The name is in parentheses and may itself contain spaces or ")".
    let (head, tail) = stat.rsplit_once(") ")?;
    let name = head.split_once('(')?.1;
    let fields: Vec<&str> = tail.split(' ').collect();
    let number = |i: usize| fields.get(i)?.parse::<u64>().ok();
    // `tail` starts at field 3, so utime (14) is at index 11.
    Some((name, number(11)? + number(12)?, number(13)? + number(14)?))
}

fn resident_bytes(pid: u32) -> u64 {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return 0;
    };
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .map_or(0, |kib| kib * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_lines_with_awkward_names_are_read() {
        let line = "7 (a) b) S 1 7 7 0 -1 0 0 0 0 0 11 22 33 44 20 0 1 0 5 0 0";
        assert_eq!(parse_stat(line), Some(("a) b", 33, 77)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_busy_helper_is_measured() {
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "sh -c 'i=0; while [ $i -lt 2000000 ]; do i=$((i+1)); done'; true",
            ])
            .spawn()
            .unwrap();
        let monitor = Monitor::start(child.id());
        std::thread::sleep(Duration::from_millis(600));
        let usage = monitor.finish();
        let _ = child.kill();
        let _ = child.wait();
        assert!(usage.cpu >= Duration::from_millis(100), "{usage:?}");
        assert!(usage.peak_bytes > 0);
    }
}
