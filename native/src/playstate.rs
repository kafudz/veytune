//! The rules of the player's life cycle, kept apart from mpv and the UI.
//!
//! No player → Loading → Playing ⇄ Paused / Buffering → ended, failed or
//! restarted. A restart (new quality, or recovery) goes back to Loading.

/// What a running player is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Playing,
    Paused,
    /// Waiting for the network.
    Buffering,
}

pub fn phase(loaded: bool, paused: bool, waiting_for_cache: bool) -> Phase {
    match (loaded, paused, waiting_for_cache) {
        (false, ..) => Phase::Loading,
        (true, true, _) => Phase::Paused,
        (true, false, true) => Phase::Buffering,
        (true, false, false) => Phase::Playing,
    }
}

/// Seconds short of the end at which an end of file is really the end.
const END_SLACK: f64 = 10.0;

/// Whether the file "ended" with much of it still to come, which is how a
/// lost connection looks.
pub fn cut_short(position: f64, duration: f64) -> bool {
    duration > 0.0 && duration - position > END_SLACK
}

/// Only a live stream gets noticeably longer while it plays.
pub fn grew(old_duration: f64, new_duration: f64) -> bool {
    old_duration > 0.0 && new_duration > old_duration + 1.0
}

/// Restarts allowed before a failure is handed to the user.
const ATTEMPTS: u32 = 2;
/// Seconds away from the last failure after which a new failure is a new problem.
const HEALTHY: f64 = 30.0;

/// Stops automatic recovery from restarting the same spot for ever.
#[derive(Default)]
pub struct Recovery {
    video_id: String,
    position: f64,
    attempts: u32,
}

impl Recovery {
    pub fn allow(&mut self, video_id: &str, position: f64) -> bool {
        if self.video_id != video_id || (position - self.position).abs() > HEALTHY {
            self.video_id = video_id.to_owned();
            self.position = position;
            self.attempts = 0;
        }
        self.attempts += 1;
        self.attempts <= ATTEMPTS
    }

    /// The user asked for this video again, so start counting afresh.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases() {
        assert_eq!(phase(false, true, true), Phase::Loading);
        assert_eq!(phase(true, true, true), Phase::Paused);
        assert_eq!(phase(true, false, true), Phase::Buffering);
        assert_eq!(phase(true, false, false), Phase::Playing);
    }

    #[test]
    fn an_early_end_is_an_interruption() {
        assert!(cut_short(30.0, 600.0));
        assert!(!cut_short(595.0, 600.0));
        assert!(!cut_short(0.0, 0.0));
        assert!(!cut_short(2.0, 8.0));
    }

    #[test]
    fn only_growth_marks_a_live_stream() {
        assert!(!grew(0.0, 600.0));
        assert!(!grew(599.6, 600.0));
        assert!(grew(600.0, 605.0));
    }

    #[test]
    fn recovery_gives_up_at_one_spot_but_not_after_progress() {
        let mut recovery = Recovery::default();
        assert!(recovery.allow("a", 100.0));
        assert!(recovery.allow("a", 101.0));
        assert!(!recovery.allow("a", 102.0));
        assert!(recovery.allow("a", 200.0));
        assert!(recovery.allow("a", 5.0));
        assert!(recovery.allow("b", 200.0));
        recovery.reset();
        assert!(recovery.allow("b", 200.0));
    }
}
