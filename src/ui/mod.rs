// The TUI: the App state, its main loop and the once-a-second tick.
// Key handling is in keys.rs, what keys and ticks do in actions.rs, and
// drawing in draw.rs.

mod actions;
mod draw;
mod keys;
pub mod keymap;
pub mod screens;
#[cfg(test)]
mod tests;

use std::io::{stdout, Write};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant, SystemTime};

use chrono::{DateTime, Duration, Local, Utc};
use crossterm::{
    cursor,
    event::{self, Event as CEvent, KeyCode, KeyEvent, KeyModifiers},
    execute, queue,
    terminal::{
        disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, Clear, ClearType,
        EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    },
};

use notify_rust::Urgency;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1, SIGUSR2};
use signal_hook::flag as signal_flag;

use crate::config::{db_file_path, save_string_setting, Config};
use crate::devinfo::{find_git_branch, get_tmux_session};
use crate::integrations::is_session_locked;
use crate::notify::{sound_profiles, Notifier};
use crate::render::ambient::render_ambient;
use crate::render::text::clip_visible;
use crate::render::{
    resolve_effects_name, resolve_layout, resolve_layout_name, DisplayState, Frame, LAYOUT_NAMES,
};
use crate::restore::{can_restore, frozen_elapsed, restore_runner_from, RestoreDurations};
use crate::session::{Block, Mode, Runner, RunnerEventType};
use crate::statefile::{Companion, StateManager};
use crate::stats::{calculate as calculate_stats, local_midnight_utc, Stats};
use crate::store::models::{BlockStore, DbSession, Project};
use crate::store::Store;
use crate::theme::omarchy::omarchy_colors_mtime;
use crate::theme::{self, Theme};
use crate::timer::{Clock, SessionPhase, SessionState};
use crate::wellness::{break_tip, Nudge, Wellness};
use crate::ui::screens::{
    preset_duration, render_duration_picker, render_help, render_input, render_recap,
    render_restore_prompt, render_sound_picker, render_stats, RecapInfo,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    None,
    TaskInput,
    NoteInput,
    ProjectInput,
    DurationPicker,
    CustomDurationInput,
    SoundPicker,
    RecapScreen,
}

/// The clock the TUI reads. Tests use a fixed clock they move by hand.
#[derive(Debug, Clone)]
pub enum AppClock {
    Real,
    Fixed(DateTime<Utc>),
}

impl AppClock {
    pub fn advance(&mut self, d: Duration) {
        if let AppClock::Fixed(t) = self {
            *t += d;
        }
    }
}

impl Clock for AppClock {
    fn now(&self) -> DateTime<Utc> {
        match self {
            AppClock::Real => Utc::now(),
            AppClock::Fixed(t) => *t,
        }
    }
}

/// What happened in the current normal focus cycle, for its recap.
#[derive(Debug, Clone, Default)]
pub struct CycleTally {
    pub focus: Duration,
    pub focus_segments: usize,
    pub breaks: usize,
    pub pauses: usize,
}

pub struct App {
    pub runner: Runner,
    pub clock: AppClock,
    pub cfg: Config,
    pub theme: Theme,
    pub width: usize,
    pub height: usize,

    pub notifier: Notifier,
    pub state_manager: Option<StateManager>,
    pub db_store: Option<Store>,
    pub restore_pending: bool,
    pub show_help: bool,
    pub show_stats: bool,
    /// Stats and sessions for the stats screen, loaded when it opens and
    /// again after a session is saved, not on every redraw.
    pub stats_view: Option<(Stats, Vec<DbSession>)>,
    pub stats_loads: usize,
    /// Set when something on screen may have changed since the last frame.
    pub needs_redraw: bool,
    pub status_message: String,
    pub status_clear_at: Option<Instant>,

    pub input_mode: InputMode,
    pub input_text: String,
    pub current_task: String,
    /// The work session saved last, so a deep focus note can be added to it.
    pub last_work_session_id: Option<i64>,
    pub current_project_id: Option<i64>,
    pub current_project_name: String,
    pub suggestions: Vec<String>,
    pub filtered_suggestions: Vec<String>,
    pub suggestion_index: i32,

    pub selected_mode: Mode,
    pub selected_duration_idx: usize,
    pub selected_sound_idx: usize,
    pub deep_duration: Duration,
    pub current_block_id: Option<i64>,

    pub current_theme_name: String,
    pub current_layout_name: String,
    pub current_effects_name: String,
    pub zen_mode: bool,
    pub tick_count: usize,
    pub current_verb_label: String,
    pub git_branch: String,
    pub tmux_session: String,

    pub paused_by_lock: bool,
    pub last_lock_check: Instant,
    /// Wall clock and monotonic clock at the last tick. The monotonic clock
    /// stops while the computer sleeps, so a gap between the two is sleep.
    pub last_tick_wall: Option<DateTime<Utc>>,
    pub last_tick_mono: Instant,
    pub recap_info: Option<RecapInfo>,
    pub cycle: CycleTally,
    /// Last seen mtime of Omarchy's colors.toml, for following `omarchy theme set`.
    pub omarchy_palette_mtime: Option<SystemTime>,

    pub wellness: Wellness,
    /// The body reminder on screen and when it appeared.
    pub nudge: Option<(Nudge, Instant)>,
    /// Focus time from sessions already recorded today.
    pub today_focus_done: Duration,
    pub streak_days: usize,
    pub water_today: usize,
    /// Breaks taken this run, used to rotate break tips.
    pub break_count: usize,
    pub goal_reached_notified: bool,
}

impl App {
    pub fn new(cfg: Config) -> Self {
        let state_manager = StateManager::new().ok();
        let db_store = Store::new(&db_file_path()).ok();
        let restore_pending = can_restore();
        Self::with_storage(cfg, state_manager, db_store, restore_pending, AppClock::Real)
    }

    /// Builds the app around the given state file, database and clock.
    pub fn with_storage(
        cfg: Config,
        state_manager: Option<StateManager>,
        db_store: Option<Store>,
        restore_pending: bool,
        clock: AppClock,
    ) -> Self {
        let current_theme_name = theme::resolve_theme_name(&cfg.theme);
        let current_layout_name = resolve_layout_name(&cfg.layout);
        let current_effects_name = resolve_effects_name(&cfg.effects);
        let th = theme::get(&current_theme_name);

        let mut current_task = String::new();
        let mut current_project_id = None;
        let mut current_project_name = String::new();

        if let Some(mgr) = &state_manager {
            if let Ok(Some(st)) = mgr.read() {
                if let Some(t) = st.task {
                    current_task = t;
                }
                current_project_id = st.project_id;
                if let Some(p) = st.project_name {
                    current_project_name = p;
                }
            }
        }

        let git_branch = if cfg.show_git {
            find_git_branch(&std::env::current_dir().unwrap_or_default()).unwrap_or_default()
        } else {
            String::new()
        };

        let tmux_session = if cfg.show_tmux {
            get_tmux_session().unwrap_or_default()
        } else {
            String::new()
        };

        let notifier = Notifier::new(
            cfg.notifications_enabled,
            cfg.sound_enabled,
            Some(cfg.sound_start_event.clone()),
            Some(cfg.sound_end_event.clone()),
        );

        let block = Block::new_quick(
            cfg.quick_focus_work_duration_as_duration(),
            cfg.quick_focus_short_break_duration_as_duration(),
            cfg.quick_focus_long_break_duration_as_duration(),
            cfg.quick_focus_sessions_before_long_break(),
            cfg.quick_focus_auto_advance(),
        );

        let verb = get_verb_for_task(&current_task);
        let wellness_cfg = cfg.wellness;

        let mut app = Self {
            runner: Runner::new(block),
            clock,
            cfg,
            theme: th,
            width: 80,
            height: 24,
            notifier,
            state_manager,
            db_store,
            restore_pending,
            show_help: false,
            show_stats: false,
            stats_view: None,
            stats_loads: 0,
            needs_redraw: true,
            status_message: String::new(),
            status_clear_at: None,
            input_mode: InputMode::None,
            input_text: String::new(),
            current_task,
            last_work_session_id: None,
            current_project_id,
            current_project_name,
            suggestions: Vec::new(),
            filtered_suggestions: Vec::new(),
            suggestion_index: -1,
            selected_mode: Mode::Quick,
            selected_duration_idx: 1, // 120m default
            selected_sound_idx: 0,
            deep_duration: Duration::hours(2),
            current_block_id: None,
            current_theme_name,
            current_layout_name,
            current_effects_name,
            zen_mode: false,
            tick_count: 0,
            current_verb_label: verb,
            git_branch,
            tmux_session,
            paused_by_lock: false,
            last_lock_check: Instant::now(),
            last_tick_wall: None,
            last_tick_mono: Instant::now(),
            recap_info: None,
            cycle: CycleTally::default(),
            omarchy_palette_mtime: omarchy_colors_mtime(),
            wellness: Wellness::new(wellness_cfg),
            nudge: None,
            today_focus_done: Duration::zero(),
            streak_days: 0,
            water_today: 0,
            break_count: 0,
            goal_reached_notified: false,
        };
        if !app.restore_pending {
            app.keep_focus_from_an_old_session();
        }
        app.refresh_today();
        app.goal_reached_notified = app.daily_goal() > Duration::zero()
            && app.today_focus_done >= app.daily_goal();
        app
    }

    pub fn run(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Leave the terminal usable if anything below panics.
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = disable_raw_mode();
            let _ = execute!(stdout(), cursor::Show, LeaveAlternateScreen);
            default_hook(info);
        }));

        // Closing the terminal window (SIGHUP) or a plain `kill` should save
        // the session like `q` does; SIGUSR1/SIGUSR2 are `pomogo toggle`/`skip`.
        let quit_flag = Arc::new(AtomicBool::new(false));
        for sig in [SIGTERM, SIGHUP, SIGINT] {
            signal_flag::register(sig, Arc::clone(&quit_flag))?;
        }
        let toggle_flag = Arc::new(AtomicBool::new(false));
        signal_flag::register(SIGUSR1, Arc::clone(&toggle_flag))?;
        let skip_flag = Arc::new(AtomicBool::new(false));
        signal_flag::register(SIGUSR2, Arc::clone(&skip_flag))?;

        enable_raw_mode()?;
        let mut stdout = stdout();
        execute!(stdout, EnterAlternateScreen, cursor::Hide)?;

        if let Ok((cols, rows)) = crossterm::terminal::size() {
            self.width = cols as usize;
            self.height = rows as usize;
        }

        self.write_state();

        let mut last_tick = Instant::now();
        let tick_interval = StdDuration::from_millis(250);

        let loop_beat = spawn_watchdog(Arc::clone(&quit_flag));
        let loop_start = Instant::now();

        loop {
            loop_beat.store(loop_start.elapsed().as_millis() as u64, Ordering::Relaxed);
            if quit_flag.load(Ordering::Relaxed) {
                break;
            }
            if toggle_flag.load(Ordering::Relaxed) || skip_flag.load(Ordering::Relaxed) {
                self.needs_redraw = true;
            }
            if toggle_flag.swap(false, Ordering::Relaxed) {
                let key = if self.runner.timer.is_running { ' ' } else { 's' };
                self.handle_main_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE))?;
            }
            if skip_flag.swap(false, Ordering::Relaxed) {
                self.handle_main_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE))?;
            }

            // Check status message timeout
            if let Some(t) = self.status_clear_at {
                if Instant::now() >= t {
                    self.status_message.clear();
                    self.status_clear_at = None;
                    self.needs_redraw = true;
                }
            }

            // Check system lock every 3 seconds if enabled
            if self.cfg.pause_on_lock && self.last_lock_check.elapsed() >= StdDuration::from_secs(3) {
                let clock = self.clock.clone();
                self.last_lock_check = Instant::now();
                let locked = is_session_locked();
                if locked && self.runner.timer.is_running && !self.runner.timer.is_paused {
                    let _ = self.runner.timer.pause(&clock);
                    self.paused_by_lock = true;
                    self.needs_redraw = true;
                    self.write_state();
                } else if !locked && self.paused_by_lock && self.runner.timer.is_paused {
                    let _ = self.runner.timer.resume(&clock);
                    self.paused_by_lock = false;
                    self.needs_redraw = true;
                    self.write_state();
                }
            }

            // Render only when something changed: a key, a resize, a tick
            // (which also moves effect animations) or a status message.
            if self.needs_redraw {
                self.render_frame(&mut stdout)?;
            }

            // Event poll
            let timeout = tick_interval
                .checked_sub(last_tick.elapsed())
                .unwrap_or_else(|| StdDuration::from_millis(10));

            if event::poll(timeout)? {
                match event::read()? {
                    CEvent::Key(key) => {
                        if self.handle_key(key)? {
                            break; // Quit
                        }
                    }
                    CEvent::Resize(cols, rows) => {
                        self.width = cols as usize;
                        self.height = rows as usize;
                        self.needs_redraw = true;
                    }
                    _ => {}
                }
            }

            // Tick handling every ~1s (4 * 250ms)
            if last_tick.elapsed() >= StdDuration::from_secs(1) {
                last_tick = Instant::now();
                self.tick_second();

                // Heartbeat: bar widgets treat a state file that stops
                // updating as "PomoGo is no longer running".
                self.write_state();
            }
        }

        // Cleanup
        self.persist_on_quit();
        disable_raw_mode()?;
        execute!(stdout, cursor::Show, LeaveAlternateScreen)?;
        Ok(())
    }

    /// Everything that happens once a second: the clock moves on, segments
    /// end, reminders come due.
    pub fn tick_second(&mut self) {
        self.needs_redraw = true;
        let clock = self.clock.clone();
        let now = clock.now();
        let mono = Duration::from_std(self.last_tick_mono.elapsed()).unwrap_or(Duration::zero());
        if let Some(prev) = self.last_tick_wall {
            self.pause_for_sleep(prev, now, mono);
        }
        self.last_tick_wall = Some(now);
        self.last_tick_mono = Instant::now();
            self.tick_count += 1;
            self.follow_omarchy_theme();

            if let Some((_, shown)) = self.nudge {
                if shown.elapsed() >= NUDGE_VISIBLE_FOR {
                    self.nudge = None;
                }
            }

            if self.runner.timer.is_running && !self.runner.timer.is_paused {
                let prev_phase = self.runner.phase();
                let started_at = self.runner.timer.started_at.unwrap_or(clock.now());
                // Read before tick(): once the segment ends, the block has
                // already moved on to the next segment's duration.
                let dur = self.runner.block.current_segment.duration;

                if prev_phase == SessionPhase::Work {
                    for due in self.wellness.focus_elapsed(Duration::seconds(1)) {
                        self.show_nudge(due);
                    }
                    self.check_daily_goal();
                }

                if let Some(evt) = self.runner.tick(&clock) {
                    self.record_session(prev_phase, started_at, self.clock.now(), true, dur);
                    self.refresh_today();
                    if evt.phase != SessionPhase::Work && evt.state != SessionState::Idle {
                        self.begin_break();
                    }

                    // Trigger notifications & sounds
                    self.notifier.notify_transition(evt.state, evt.phase);

                    // Run user hooks
                    let started = if evt.event_type == RunnerEventType::BlockEnded {
                        None
                    } else {
                        self.running_phase()
                    };
                    self.run_hooks(Some(prev_phase), started);

                    if evt.event_type == RunnerEventType::BlockEnded {
                        self.end_deep_block(true);
                    } else if self.selected_mode == Mode::Quick && prev_phase == SessionPhase::LongBreak {
                        if self.runner.block.auto_advance {
                            // Autopilot keeps going; don't cover the clock.
                            self.set_status("Cycle complete. Nice work.");
                            self.cycle = CycleTally::default();
                        } else {
                            self.show_recap_screen();
                        }
                    }
                }

                self.update_terminal_title();
            }
    }
}

/// A wall-clock jump this much bigger than the time the loop measured means
/// the computer slept (small clock corrections stay well below it).
const SLEEP_GAP: Duration = Duration::seconds(30);

/// How long a body reminder stays on screen unless dismissed.
const NUDGE_VISIBLE_FOR: StdDuration = StdDuration::from_secs(90);

fn fmt_hm(d: Duration) -> String {
    let mins = d.num_minutes().max(0);
    match (mins / 60, mins % 60) {
        (0, m) => format!("{}m", m),
        (h, 0) => format!("{}h", h),
        (h, m) => format!("{}h {}m", h, m),
    }
}

fn get_verb_for_task(task: &str) -> String {
    let lower = task.trim().to_lowercase();
    if lower.starts_with("fix") {
        "Fixing".to_string()
    } else if lower.starts_with("build") {
        "Building".to_string()
    } else if lower.starts_with("test") {
        "Testing".to_string()
    } else if lower.starts_with("refactor") {
        "Refactoring".to_string()
    } else if lower.starts_with("review") {
        "Reviewing".to_string()
    } else if lower.starts_with("write") {
        "Writing".to_string()
    } else if lower.starts_with("read") {
        "Reading".to_string()
    } else if lower.starts_with("design") {
        "Designing".to_string()
    } else {
        "Focusing".to_string()
    }
}

fn parse_custom_duration(val: &str) -> Result<Duration, String> {
    let v = val.trim().to_lowercase();
    if v.is_empty() {
        return Err("empty duration".to_string());
    }

    // Try parsing e.g. "90m", "1h30m", "2h"
    let mut total_mins = 0;
    let mut cur_num = String::new();

    for ch in v.chars() {
        if ch.is_ascii_digit() {
            cur_num.push(ch);
        } else if ch == 'h' {
            let n: i64 = cur_num.parse().map_err(|_| "invalid number")?;
            total_mins += n * 60;
            cur_num.clear();
        } else if ch == 'm' {
            let n: i64 = cur_num.parse().map_err(|_| "invalid number")?;
            total_mins += n;
            cur_num.clear();
        }
    }

    if !cur_num.is_empty() {
        let n: i64 = cur_num.parse().map_err(|_| "invalid number")?;
        total_mins += n;
    }

    if total_mins > 0 {
        Ok(Duration::minutes(total_mins))
    } else {
        Err("duration must be positive".to_string())
    }
}

fn base64_encode(input: &str) -> String {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = input.as_bytes();
    let mut out = String::new();

    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        let i0 = (b0 >> 2) as usize;
        let i1 = (((b0 & 0x03) << 4) | (b1 >> 4)) as usize;
        let i2 = (((b1 & 0x0f) << 2) | (b2 >> 6)) as usize;
        let i3 = (b2 & 0x3f) as usize;

        out.push(CHARSET[i0] as char);
        out.push(CHARSET[i1] as char);
        if chunk.len() > 1 {
            out.push(CHARSET[i2] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(CHARSET[i3] as char);
        } else {
            out.push('=');
        }
    }

    out
}


/// Exits the process if the main loop stops turning.
///
/// When the terminal window goes away, crossterm 0.28 keeps retrying the dead
/// tty inside `event::poll` and never returns, so the loop can't see the quit
/// flag and PomoGo would spin forever in the background, still writing its
/// state file for the bar widget. The loop stores its uptime in the returned
/// counter on every turn (at least four times a second); this thread exits
/// once that goes quiet: two seconds after SIGHUP/SIGTERM, or after twenty
/// seconds of silence on its own.
fn spawn_watchdog(quit_flag: Arc<AtomicBool>) -> Arc<AtomicU64> {
    let beat = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&beat);
    let start = Instant::now();
    std::thread::spawn(move || loop {
        std::thread::sleep(StdDuration::from_millis(500));
        let quiet_ms = (start.elapsed().as_millis() as u64).saturating_sub(seen.load(Ordering::Relaxed));
        let limit_ms = if quit_flag.load(Ordering::Relaxed) { 2_000 } else { 20_000 };
        if quiet_ms > limit_ms {
            std::process::exit(0);
        }
    });
    beat
}
