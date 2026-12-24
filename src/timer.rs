// The countdown for one segment (a focus or a break).
// Pure Rust with no I/O dependencies. Time is injected via the Clock trait.
//
// Which segment is running, and how many focus segments are done, belong to
// session::Block; this file only counts time down.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SessionState {
    #[default]
    Idle,
    Work,
    ShortBreak,
    LongBreak,
}

impl SessionState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionState::Idle => "Idle",
            SessionState::Work => "Work",
            SessionState::ShortBreak => "ShortBreak",
            SessionState::LongBreak => "LongBreak",
        }
    }
}

impl std::fmt::Display for SessionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SessionPhase {
    #[default]
    Work,
    ShortBreak,
    LongBreak,
}

impl SessionPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionPhase::Work => "Work",
            SessionPhase::ShortBreak => "ShortBreak",
            SessionPhase::LongBreak => "LongBreak",
        }
    }
}

impl std::fmt::Display for SessionPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

pub trait Clock {
    fn now(&self) -> DateTime<Utc>;
}

#[derive(Clone)]
pub struct MockClock {
    pub current: DateTime<Utc>,
}

impl MockClock {
    pub fn new(t: DateTime<Utc>) -> Self {
        Self { current: t }
    }

    pub fn advance(&mut self, d: Duration) {
        self.current += d;
    }
}

impl Clock for MockClock {
    fn now(&self) -> DateTime<Utc> {
        self.current
    }
}

/// Counts down one segment. It knows nothing about phases: the block
/// decides what the segment is and how long it lasts.
#[derive(Debug, Clone)]
pub struct Session {
    /// Length of the current segment.
    pub duration: Duration,
    pub started_at: Option<DateTime<Utc>>,
    pub ends_at: Option<DateTime<Utc>>,
    pub paused_at: Option<DateTime<Utc>>,
    pub remaining_time: Duration,
    pub is_running: bool,
    pub is_paused: bool,
}

impl Session {
    pub fn new(duration: Duration) -> Self {
        Self {
            duration,
            started_at: None,
            ends_at: None,
            paused_at: None,
            remaining_time: duration,
            is_running: false,
            is_paused: false,
        }
    }

    pub fn start(&mut self, clock: &dyn Clock) -> Result<(), &'static str> {
        if self.is_running {
            return Err("session already running");
        }
        let now = clock.now();
        self.is_running = true;
        self.is_paused = false;
        self.paused_at = None;
        self.started_at = Some(now);
        self.remaining_time = self.duration;
        self.ends_at = Some(now + self.duration);
        Ok(())
    }

    pub fn pause(&mut self, clock: &dyn Clock) -> Result<(), &'static str> {
        if !self.is_running || self.is_paused {
            return Err("cannot pause: session not running or already paused");
        }
        let now = clock.now();
        self.is_paused = true;
        self.paused_at = Some(now);
        if let Some(ends) = self.ends_at {
            self.remaining_time = (ends - now).max(Duration::zero());
        }
        Ok(())
    }

    pub fn resume(&mut self, clock: &dyn Clock) -> Result<(), &'static str> {
        if !self.is_running || !self.is_paused {
            return Err("cannot resume: session not paused");
        }
        self.is_paused = false;
        if let Some(paused_at) = self.paused_at.take() {
            let paused_for = clock.now() - paused_at;
            self.started_at = self.started_at.map(|t| t + paused_for);
            self.ends_at = self.ends_at.map(|t| t + paused_for);
        }
        Ok(())
    }

    /// Moves the countdown on; true once the segment has run out, which
    /// also stops it.
    pub fn tick(&mut self, clock: &dyn Clock) -> bool {
        if !self.is_running || self.is_paused {
            return false;
        }
        let Some(ends) = self.ends_at else { return false };
        let now = clock.now();
        if now >= ends {
            self.remaining_time = Duration::zero();
            self.is_running = false;
            return true;
        }
        self.remaining_time = ends - now;
        false
    }

    /// Stops the countdown and loads the next segment's length, ready to
    /// `start` with fresh times.
    pub fn load(&mut self, duration: Duration) {
        *self = Self::new(duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_down_and_pauses() {
        let mut clock = MockClock::new(Utc::now());
        let mut s = Session::new(Duration::minutes(25));
        assert!(!s.is_running);
        assert_eq!(s.remaining_time, Duration::minutes(25));

        s.start(&clock).unwrap();
        assert!(s.start(&clock).is_err(), "already running");
        clock.advance(Duration::minutes(5));
        assert!(!s.tick(&clock));
        assert_eq!(s.remaining_time, Duration::minutes(20));

        s.pause(&clock).unwrap();
        clock.advance(Duration::minutes(10));
        assert!(!s.tick(&clock), "a paused countdown does not move");
        s.resume(&clock).unwrap();
        assert_eq!(s.remaining_time, Duration::minutes(20));

        clock.advance(Duration::minutes(20));
        assert!(s.tick(&clock));
        assert!(!s.is_running);
        assert_eq!(s.remaining_time, Duration::zero());
    }

    #[test]
    fn load_sets_up_the_next_segment() {
        let clock = MockClock::new(Utc::now());
        let mut s = Session::new(Duration::minutes(25));
        s.start(&clock).unwrap();
        s.load(Duration::minutes(5));
        assert!(!s.is_running);
        assert_eq!(s.started_at, None);
        assert_eq!(s.remaining_time, Duration::minutes(5));
    }
}
