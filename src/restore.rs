// Session recovery from saved state files.
//
// Quitting freezes the timer: the time left is what it was when PomoGo
// last wrote its state file (every second, and on quit), however long it
// stayed closed. `y` at the prompt resumes from there; `n` records the
// minutes already focused and starts clean.

use chrono::{DateTime, Duration, Utc};

use crate::session::{Block, Mode, Runner, Segment, SegmentKind};
use crate::statefile::{is_stale, State, StateManager};
use crate::timer::{SessionPhase, SessionState};

/// How long after quitting the restore question is still asked.
pub const RESTORE_WINDOW: Duration = Duration::hours(12);

pub fn can_restore() -> bool {
    match StateManager::new() {
        Ok(mgr) => can_restore_from(&mgr, Utc::now()),
        Err(_) => false,
    }
}

/// True when the state file holds a session from a PomoGo that is no longer
/// running, saved less than [`RESTORE_WINDOW`] ago.
pub fn can_restore_from(mgr: &StateManager, now: DateTime<Utc>) -> bool {
    let Ok(Some(state)) = mgr.read() else {
        return false;
    };
    restorable(&state, now)
}

fn restorable(state: &State, now: DateTime<Utc>) -> bool {
    if state.state == "idle" || state.state.is_empty() {
        return false;
    }
    if !is_stale(state) {
        return false; // that PomoGo is still running
    }
    let saved = DateTime::from_timestamp(state.updated_at, 0).unwrap_or(now);
    now - saved < RESTORE_WINDOW && frozen_remaining(state) > Duration::zero()
}

/// Time left in the segment when the state was last saved.
pub fn frozen_remaining(state: &State) -> Duration {
    let secs = if !state.paused && state.ends_at > 0 {
        state.ends_at - state.updated_at
    } else {
        state.remaining_secs
    };
    Duration::seconds(secs.max(0))
}

/// Time already spent in the saved segment.
pub fn frozen_elapsed(state: &State) -> Duration {
    (Duration::seconds(state.total_secs) - frozen_remaining(state)).max(Duration::zero())
}

#[derive(Debug, Clone)]
pub struct RestoreDurations {
    pub quick_work: Duration,
    pub quick_short_break: Duration,
    pub quick_long_break: Duration,
    pub quick_sessions_before_long_break: usize,
    pub quick_auto_advance: bool,

    pub deep_work: Duration,
    pub deep_short_break: Duration,
    pub deep_long_break: Duration,
    pub deep_sessions_before_long_break: usize,
}

fn kind_of(session_type: &str) -> SegmentKind {
    match session_type {
        "short_break" => SegmentKind::ShortBreak,
        "long_break" => SegmentKind::LongBreak,
        _ => SegmentKind::Work,
    }
}

/// Rebuilds the saved session so it continues from where it was frozen, as
/// of `now`. Mode, place in a deep focus block and the time left all come
/// back; task, project and block id are in the returned state.
pub fn restore_runner_from(
    mgr: &StateManager,
    d: &RestoreDurations,
    now: DateTime<Utc>,
) -> Result<(Runner, State), String> {
    let state = mgr.read()?.ok_or_else(|| "no saved state".to_string())?;
    if !restorable(&state, now) {
        return Err("the saved session can no longer be restored".to_string());
    }

    let kind = kind_of(&state.session_type);
    let block = if state.mode == Mode::Deep.as_str() {
        let mut b = Block::new_deep(
            Duration::seconds(state.planned_total_secs),
            d.deep_work,
            d.deep_short_break,
            d.deep_long_break,
            d.deep_sessions_before_long_break,
            true,
        );
        if state.segment_index >= b.segments.len() {
            return Err("the saved deep focus block no longer matches your settings".to_string());
        }
        b.index = state.segment_index;
        b.current_segment = b.segments[b.index].clone();
        b
    } else {
        let mut b = Block::new_quick(
            d.quick_work,
            d.quick_short_break,
            d.quick_long_break,
            d.quick_sessions_before_long_break,
            d.quick_auto_advance,
        );
        b.session_count = state.session_count;
        let duration = match kind {
            SegmentKind::Work => d.quick_work,
            SegmentKind::ShortBreak => d.quick_short_break,
            SegmentKind::LongBreak => d.quick_long_break,
        };
        b.current_segment = Segment { kind, duration };
        b
    };

    let mut runner = Runner::new(block);
    runner.sync_timer_with_block();
    let left = frozen_remaining(&state);
    let elapsed = (runner.block.current_segment.duration - left).max(Duration::zero());
    let timer = &mut runner.timer;
    timer.phase = match kind {
        SegmentKind::Work => SessionPhase::Work,
        SegmentKind::ShortBreak => SessionPhase::ShortBreak,
        SegmentKind::LongBreak => SessionPhase::LongBreak,
    };
    timer.state = match kind {
        SegmentKind::Work => SessionState::Work,
        SegmentKind::ShortBreak => SessionState::ShortBreak,
        SegmentKind::LongBreak => SessionState::LongBreak,
    };
    timer.session_count = state.session_count;
    timer.is_running = true;
    timer.is_paused = state.paused;
    timer.remaining_time = left;
    // Pretend the segment ran right up to now, so the closed time is skipped.
    timer.started_at = Some(now - elapsed);
    if state.paused {
        timer.paused_at = Some(now);
        timer.ends_at = Some(now + left);
    } else {
        timer.paused_at = None;
        timer.ends_at = Some(now + left);
    }

    Ok((runner, state))
}
