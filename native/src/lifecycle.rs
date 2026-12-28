//! Process groups, download reservations and shutdown signals.

use std::{
    ffi::OsStr,
    fs,
    io::{Read, Seek, Write},
    path::Path,
    process::{Child, Command},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
        Condvar, Mutex,
    },
    time::Duration,
};

/// How long to wait for a pipe to close once its process has exited.
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// Kill the process group `child` leads, then reap the child.
pub fn kill_group(child: &mut Child) {
    signal_group(child);
    let _ = child.kill();
    let _ = child.wait();
}

/// Kill what is left of the group. Only call this while the child is not
/// reaped, or while another member still holds the group (an open pipe).
fn signal_group(child: &Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: plain syscall on the group this child was started in.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

/// A command that takes its helpers (ffmpeg) with it when it is told to
/// terminate, which is what happens if Veytune dies without cleaning up.
/// The caller must start it in its own process group.
pub fn supervised(program: &OsStr) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"trap 'kill -KILL 0' TERM INT HUP; "$@" & wait $!"#,
            "veytune-supervisor",
        ])
        .arg(program);
    command
}

/// Read a child's pipe to the end on its own thread.
pub fn drain(mut pipe: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    receiver
}

/// What `drain` read. A helper that outlives `child` and keeps the pipe
/// open is killed; `None` if even that did not close it.
pub fn collect(output: &Receiver<Vec<u8>>, child: &Child) -> Option<Vec<u8>> {
    match output.recv_timeout(PIPE_GRACE) {
        Ok(bytes) => Some(bytes),
        Err(RecvTimeoutError::Disconnected) => None,
        Err(RecvTimeoutError::Timeout) => {
            signal_group(child);
            output.recv_timeout(PIPE_GRACE).ok()
        }
    }
}

/// An exclusive claim on one download, shared by every window. The kernel
/// drops it if the process dies.
pub struct Reservation(fs::File);

impl Drop for Reservation {
    /// Closing is not enough: a process being started on another thread
    /// holds a copy of the descriptor until it has exec'd, and the lock
    /// with it.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Reservation {
    /// `Err` holds the process ID of whoever has it (0 if unknown).
    pub fn acquire(dir: &Path, key: &str) -> Result<Self, u32> {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(format!("download-{key}.reserve")))
            .map_err(|_| 0_u32)?;
        if file.try_lock().is_err() {
            let mut owner = String::new();
            let _ = file.read_to_string(&mut owner);
            return Err(owner.trim().parse().unwrap_or(0));
        }
        // Never deleted: a new file of the same name would not be locked.
        let _ = file.set_len(0);
        let _ = file.rewind();
        let _ = write!(file, "{}", std::process::id());
        Ok(Self(file))
    }
}

/// A counting limit on jobs that run at once.
pub struct Slots {
    free: Mutex<usize>,
    released: Condvar,
}

pub struct Slot<'a>(&'a Slots);

impl Slots {
    pub const fn new(count: usize) -> Self {
        Self {
            free: Mutex::new(count),
            released: Condvar::new(),
        }
    }

    pub fn try_acquire(&self) -> Option<Slot<'_>> {
        let mut free = self.free.lock().unwrap_or_else(|p| p.into_inner());
        (*free > 0).then(|| {
            *free -= 1;
            Slot(self)
        })
    }

    /// Wait for a slot; `None` if `cancel` is set first.
    pub fn acquire(&self, cancel: &AtomicBool) -> Option<Slot<'_>> {
        while !cancel.load(Ordering::Relaxed) {
            if let Some(slot) = self.try_acquire() {
                return Some(slot);
            }
            let free = self.free.lock().unwrap_or_else(|p| p.into_inner());
            if *free == 0 {
                drop(self.released.wait_timeout(free, Duration::from_millis(100)));
            }
        }
        None
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        self.0.released.notify_one();
    }
}

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn request_shutdown(_signal: libc::c_int) {
    SHUTDOWN.store(true, Ordering::Relaxed);
}

/// Turn Ctrl-C, `kill` and a closing terminal into an orderly exit. A
/// second signal ends the process at once.
pub fn handle_termination_signals() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores an atomic, which is
        // async-signal-safe, and `action` is fully initialised.
        unsafe {
            let mut current: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut current);
            // Leave a signal ignored if we were started that way (nohup).
            if current.sa_sigaction == libc::SIG_IGN {
                continue;
            }
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = request_shutdown as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_RESETHAND | libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

pub fn shutdown_requested() -> bool {
    SHUTDOWN.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;
    use std::time::Instant;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("veytune-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Running, as opposed to gone or waiting to be reaped.
    fn alive(pid: &str) -> bool {
        fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
            .is_ok_and(|stat| !stat.contains(") Z "))
    }

    /// What the kernel sends when Veytune dies must reach the helpers.
    #[test]
    fn terminating_the_supervisor_kills_its_helpers() {
        let record = scratch("supervise").join("helper.pid");
        let _ = fs::remove_file(&record);
        let mut child = supervised(OsStr::new("/bin/sh"))
            .args(["-c", r#"sleep 30 & echo $! > "$0"; wait"#])
            .arg(&record)
            .process_group(0)
            .spawn()
            .unwrap();
        let start = Instant::now();
        let helper = loop {
            match fs::read_to_string(&record) {
                Ok(text) if text.ends_with('\n') => break text,
                _ => assert!(start.elapsed() < Duration::from_secs(5)),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(alive(&helper));
        // SAFETY: signalling our own child.
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        child.wait().unwrap();
        while alive(&helper) {
            assert!(start.elapsed() < Duration::from_secs(10), "helper survived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn supervisor_passes_on_arguments_and_exit_status() {
        let output = supervised(OsStr::new("/bin/sh"))
            .args(["-c", r#"printf %s "$0"; exit 3"#, "a b"])
            .process_group(0)
            .output()
            .unwrap();
        assert_eq!(output.stdout, b"a b");
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn a_download_can_only_be_reserved_once() {
        let dir = scratch("reserve");
        let held = Reservation::acquire(&dir, "video").ok().unwrap();
        assert_eq!(
            Reservation::acquire(&dir, "video").err(),
            Some(std::process::id())
        );
        assert!(Reservation::acquire(&dir, "other").is_ok());
        drop(held);
        assert!(Reservation::acquire(&dir, "video").is_ok());
    }

    /// A second descriptor stands in for the copy a child holds between
    /// fork and exec.
    #[test]
    fn releasing_a_reservation_does_not_wait_for_copies_of_it() {
        let dir = scratch("release");
        let held = Reservation::acquire(&dir, "video").ok().unwrap();
        let copy = held.0.try_clone().unwrap();
        drop(held);
        assert!(Reservation::acquire(&dir, "video").is_ok());
        drop(copy);
    }

    #[test]
    fn slots_limit_jobs_and_waiting_can_be_cancelled() {
        let slots = Slots::new(2);
        let first = slots.try_acquire().unwrap();
        let _second = slots.try_acquire().unwrap();
        assert!(slots.try_acquire().is_none());
        assert!(slots.acquire(&AtomicBool::new(true)).is_none());
        drop(first);
        assert!(slots.acquire(&AtomicBool::new(false)).is_some());
    }

    #[test]
    fn termination_signal_asks_for_shutdown() {
        handle_termination_signals();
        // SAFETY: the handler installed above only sets a flag.
        unsafe { libc::raise(libc::SIGHUP) };
        assert!(shutdown_requested());
    }
}
