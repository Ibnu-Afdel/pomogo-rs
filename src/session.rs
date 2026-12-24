// Focus session planning and execution coordination.
//
// The Block is the one place that knows which segment is current (its
// phase) and how many focus segments are done. timer::Session only counts
// the current segment down. Runner puts the two together.

use chrono::Duration;
use serde::{Deserialize, Serialize};

use crate::timer::{Clock, Session, SessionPhase, SessionState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SegmentKind {
    Work,
    ShortBreak,
    LongBreak,
}

impl SegmentKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SegmentKind::Work => "Work",
            SegmentKind::ShortBreak => "Short Break",
            SegmentKind::LongBreak => "Long Break",
        }
    }
}

impl SegmentKind {
    pub fn phase(self) -> SessionPhase {
        match self {
            SegmentKind::Work => SessionPhase::Work,
            SegmentKind::ShortBreak => SessionPhase::ShortBreak,
            SegmentKind::LongBreak => SessionPhase::LongBreak,
        }
    }
}

impl std::fmt::Display for SegmentKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub kind: SegmentKind,
    pub duration: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Quick,
    Deep,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::Quick => "quick",
            Mode::Deep => "deep",
        }
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct Block {
    pub mode: Mode,
    pub segments: Vec<Segment>,
    pub index: usize,
    pub planned_total: Duration,
    pub auto_advance: bool,
    pub current_segment: Segment,
    // Quick focus generator state
    pub session_count: usize,
    pub sessions_before_long_break: usize,
    pub work_duration: Duration,
    pub short_break_duration: Duration,
    pub long_break_duration: Duration,
}

pub fn build_deep_plan(
    total: Duration,
    work: Duration,
    short_break: Duration,
    long_break: Duration,
    sessions_before_long_break: usize,
) -> Vec<Segment> {
    if total <= work {
        return vec![Segment {
            kind: SegmentKind::Work,
            duration: total,
        }];
    }

    let mut segments = Vec::new();
    let mut remaining = total;
    let mut work_sessions = 0;

    while remaining > Duration::zero() {
        let (break_kind, break_duration) = if sessions_before_long_break > 0
            && (work_sessions + 1) % sessions_before_long_break == 0
        {
            (SegmentKind::LongBreak, long_break)
        } else {
            (SegmentKind::ShortBreak, short_break)
        };

        if remaining - work - break_duration >= Duration::minutes(10) {
            segments.push(Segment {
                kind: SegmentKind::Work,
                duration: work,
            });
            segments.push(Segment {
                kind: break_kind,
                duration: break_duration,
            });
            work_sessions += 1;
            remaining = remaining - work - break_duration;
        } else {
            segments.push(Segment {
                kind: SegmentKind::Work,
                duration: remaining,
            });
            remaining = Duration::zero();
        }
    }

    segments
}

impl Block {
    pub fn new_quick(
        work: Duration,
        short: Duration,
        long: Duration,
        before_long: usize,
        auto_advance: bool,
    ) -> Self {
        Self {
            mode: Mode::Quick,
            segments: Vec::new(),
            index: 0,
            planned_total: Duration::zero(),
            auto_advance,
            current_segment: Segment {
                kind: SegmentKind::Work,
                duration: work,
            },
            session_count: 0,
            sessions_before_long_break: before_long,
            work_duration: work,
            short_break_duration: short,
            long_break_duration: long,
        }
    }

    pub fn new_deep(
        total: Duration,
        work: Duration,
        short_break: Duration,
        long_break: Duration,
        sessions_before_long_break: usize,
        auto_advance: bool,
    ) -> Self {
        let segs = build_deep_plan(
            total,
            work,
            short_break,
            long_break,
            sessions_before_long_break,
        );
        let current = if !segs.is_empty() {
            segs[0].clone()
        } else {
            Segment {
                kind: SegmentKind::Work,
                duration: total,
            }
        };

        Self {
            mode: Mode::Deep,
            segments: segs,
            index: 0,
            planned_total: total,
            auto_advance,
            current_segment: current,
            session_count: 0,
            sessions_before_long_break,
            work_duration: work,
            short_break_duration: short_break,
            long_break_duration: long_break,
        }
    }

    pub fn remaining(&self, seg_remaining: Duration) -> Duration {
        if self.mode == Mode::Quick {
            return seg_remaining;
        }
        if self.index >= self.segments.len() {
            return Duration::zero();
        }
        let mut rem = seg_remaining;
        for seg in &self.segments[self.index + 1..] {
            rem += seg.duration;
        }
        rem
    }

    /// The current segment's phase.
    pub fn phase(&self) -> SessionPhase {
        self.current_segment.kind.phase()
    }

    /// Moves to the next segment. Returns it, and false when a deep focus
    /// block has no segments left. Finishing a focus segment counts it.
    pub fn advance(&mut self) -> (Segment, bool) {
        self.index += 1;
        if self.mode == Mode::Deep {
            if self.current_segment.kind == SegmentKind::Work {
                self.session_count += 1;
            }
            if self.index >= self.segments.len() {
                return (self.current_segment.clone(), false);
            }
            self.current_segment = self.segments[self.index].clone();
            return (self.current_segment.clone(), true);
        }

        // Quick focus cycle
        match self.current_segment.kind {
            SegmentKind::Work => {
                self.session_count += 1;
                let is_long = self.sessions_before_long_break > 0
                    && self.session_count.is_multiple_of(self.sessions_before_long_break);
                let kind = if is_long {
                    SegmentKind::LongBreak
                } else {
                    SegmentKind::ShortBreak
                };
                let dur = if is_long {
                    self.long_break_duration
                } else {
                    self.short_break_duration
                };
                self.current_segment = Segment {
                    kind,
                    duration: dur,
                };
            }
            SegmentKind::ShortBreak | SegmentKind::LongBreak => {
                self.current_segment = Segment {
                    kind: SegmentKind::Work,
                    duration: self.work_duration,
                };
            }
        }
        (self.current_segment.clone(), true)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerEventType {
    PhaseChanged,
    BlockEnded,
}

#[derive(Debug, Clone)]
pub struct RunnerEvent {
    pub event_type: RunnerEventType,
    pub state: SessionState,
    pub phase: SessionPhase,
}

#[derive(Debug, Clone)]
pub struct Runner {
    pub block: Block,
    pub timer: Session,
    /// READY: nothing has started since this runner was made.
    pub ready: bool,
}

impl Runner {
    pub fn new(block: Block) -> Self {
        let timer = Session::new(block.current_segment.duration);
        Self { block, timer, ready: true }
    }

    /// The current segment's phase, from the block.
    pub fn phase(&self) -> SessionPhase {
        self.block.phase()
    }

    /// Idle while READY, otherwise the current segment's phase (also while
    /// a segment waits for Enter with autopilot off).
    pub fn state(&self) -> SessionState {
        if self.ready {
            return SessionState::Idle;
        }
        match self.phase() {
            SessionPhase::Work => SessionState::Work,
            SessionPhase::ShortBreak => SessionState::ShortBreak,
            SessionPhase::LongBreak => SessionState::LongBreak,
        }
    }

    pub fn start(&mut self, clock: &dyn Clock) -> Result<(), &'static str> {
        self.timer.start(clock)?;
        self.ready = false;
        Ok(())
    }

    pub fn tick(&mut self, clock: &dyn Clock) -> Option<RunnerEvent> {
        if self.timer.tick(clock) {
            return Some(self.next_segment(clock));
        }
        None
    }

    /// Ends the current segment early. The bool is false when that ended a
    /// deep focus block.
    pub fn skip(&mut self, clock: &dyn Clock) -> (RunnerEvent, bool) {
        let evt = self.next_segment(clock);
        let ok = evt.event_type != RunnerEventType::BlockEnded;
        (evt, ok)
    }

    /// Moves the block on and loads the next segment into the countdown,
    /// starting it on autopilot.
    fn next_segment(&mut self, clock: &dyn Clock) -> RunnerEvent {
        let (next, ok) = self.block.advance();
        if !ok {
            self.timer.load(Duration::zero());
            self.ready = true;
            return RunnerEvent {
                event_type: RunnerEventType::BlockEnded,
                state: SessionState::Idle,
                phase: SessionPhase::Work,
            };
        }
        self.timer.load(next.duration);
        if self.block.auto_advance {
            let _ = self.start(clock);
        }
        RunnerEvent {
            event_type: RunnerEventType::PhaseChanged,
            state: self.state(),
            phase: self.phase(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_deep_plan() {
        let plan = build_deep_plan(
            Duration::minutes(120),
            Duration::minutes(25),
            Duration::minutes(5),
            Duration::minutes(15),
            4,
        );
        assert!(!plan.is_empty());
        let total: Duration = plan.iter().map(|s| s.duration).sum();
        assert_eq!(total, Duration::minutes(120));
    }

    fn quick_runner(auto_advance: bool) -> Runner {
        Runner::new(Block::new_quick(
            Duration::minutes(90),
            Duration::minutes(20),
            Duration::minutes(30),
            2,
            auto_advance,
        ))
    }

    #[test]
    fn skip_on_autopilot_starts_the_next_segment_fresh() {
        let t0 = chrono::Utc::now();
        let mut clock = crate::timer::MockClock::new(t0);
        let mut runner = quick_runner(true);
        runner.start(&clock).unwrap();

        clock.current = t0 + Duration::minutes(10);
        let (_, ok) = runner.skip(&clock);
        assert!(ok);
        assert_eq!(runner.phase(), SessionPhase::ShortBreak);
        assert!(runner.timer.is_running);
        assert_eq!(runner.timer.started_at, Some(clock.current));

        // The break lasts its own 20 minutes, not the focus block's leftovers.
        clock.current = t0 + Duration::minutes(29);
        assert!(runner.tick(&clock).is_none());
        assert_eq!(runner.timer.remaining_time, Duration::minutes(1));
        clock.current = t0 + Duration::minutes(30);
        assert!(runner.tick(&clock).is_some());
        assert_eq!(runner.phase(), SessionPhase::Work);
    }

    #[test]
    fn skip_without_autopilot_waits_for_start() {
        let t0 = chrono::Utc::now();
        let clock = crate::timer::MockClock::new(t0);
        let mut runner = quick_runner(false);
        runner.start(&clock).unwrap();
        runner.skip(&clock);
        assert_eq!(runner.phase(), SessionPhase::ShortBreak);
        assert!(!runner.timer.is_running);
        runner.start(&clock).unwrap();
        assert_eq!(runner.timer.remaining_time, Duration::minutes(20));
    }

    #[test]
    fn a_long_break_comes_after_every_nth_focus() {
        let t0 = chrono::Utc::now();
        let mut clock = crate::timer::MockClock::new(t0);
        let mut runner = Runner::new(Block::new_quick(
            Duration::minutes(25),
            Duration::minutes(5),
            Duration::minutes(15),
            4,
            true,
        ));
        runner.start(&clock).unwrap();
        let mut breaks = Vec::new();
        for _ in 0..4 {
            clock.advance(Duration::minutes(25));
            runner.tick(&clock).expect("focus ended");
            breaks.push(runner.phase());
            clock.advance(runner.block.current_segment.duration);
            runner.tick(&clock).expect("break ended");
        }
        use SessionPhase::*;
        assert_eq!(breaks, [ShortBreak, ShortBreak, ShortBreak, LongBreak]);
        assert_eq!(runner.block.session_count, 4);
        assert_eq!(runner.state(), SessionState::Work);
    }

    #[test]
    fn a_deep_block_counts_its_focus_segments_and_ends() {
        let t0 = chrono::Utc::now();
        let mut clock = crate::timer::MockClock::new(t0);
        // 60 minutes: 25 focus, 5 break, 30 focus.
        let mut runner = Runner::new(Block::new_deep(
            Duration::minutes(60),
            Duration::minutes(25),
            Duration::minutes(5),
            Duration::minutes(15),
            4,
            true,
        ));
        assert_eq!(runner.state(), SessionState::Idle);
        runner.start(&clock).unwrap();
        for _ in 0..2 {
            clock.advance(runner.block.current_segment.duration);
            let evt = runner.tick(&clock).unwrap();
            assert_eq!(evt.event_type, RunnerEventType::PhaseChanged);
        }
        clock.advance(Duration::minutes(30));
        let evt = runner.tick(&clock).unwrap();
        assert_eq!(evt.event_type, RunnerEventType::BlockEnded);
        assert_eq!(runner.block.session_count, 2);
        assert_eq!(runner.state(), SessionState::Idle);
        assert!(!runner.timer.is_running);
    }
}
