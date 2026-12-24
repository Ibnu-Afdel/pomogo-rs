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
                let prev_phase = self.runner.timer.phase;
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

    fn handle_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        self.needs_redraw = true;
        // Ctrl+C always quits
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(true);
        }

        if self.zen_mode {
            if key.code == KeyCode::Char('q') {
                return Ok(true);
            }
            self.zen_mode = false;
            return Ok(false);
        }

        if self.restore_pending {
            return self.handle_restore_key(key);
        }

        if self.show_help {
            match key.code {
                KeyCode::Char('?') | KeyCode::Esc => self.show_help = false,
                KeyCode::Char('q') => return Ok(true),
                _ => {}
            }
            return Ok(false);
        }

        if self.show_stats {
            match key.code {
                KeyCode::Tab | KeyCode::Esc => self.show_stats = false,
                KeyCode::Char('y') => self.copy_stats_to_clipboard(),
                KeyCode::Char('q') => return Ok(true),
                _ => {}
            }
            return Ok(false);
        }

        match self.input_mode {
            InputMode::None => self.handle_main_key(key),
            InputMode::DurationPicker => self.handle_duration_picker_key(key),
            InputMode::CustomDurationInput => self.handle_custom_duration_key(key),
            InputMode::SoundPicker => self.handle_sound_picker_key(key),
            InputMode::TaskInput | InputMode::ProjectInput | InputMode::NoteInput => {
                self.handle_text_input_key(key)
            }
            InputMode::RecapScreen => {
                if key.code == KeyCode::Enter || key.code == KeyCode::Esc {
                    self.input_mode = InputMode::None;
                }
                Ok(false)
            }
        }
    }

    fn handle_main_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        let clock = self.clock.clone();
        match key.code {
            KeyCode::Char('q') => return Ok(true),
            KeyCode::Char('?') => self.show_help = true,
            KeyCode::Tab => {
                self.show_stats = !self.show_stats;
                if self.show_stats {
                    self.load_stats();
                }
            }
            KeyCode::Enter => {
                // One key for the common path: start when idle, else pause/resume.
                let next = if self.runner.timer.is_running { ' ' } else { 's' };
                return self.handle_main_key(KeyEvent::new(KeyCode::Char(next), KeyModifiers::NONE));
            }
            KeyCode::Char('w') => self.log_water(),
            KeyCode::Esc => self.nudge = None,
            KeyCode::Char('y') => self.copy_stats_to_clipboard(),
            KeyCode::Char('s') => {
                if !self.runner.timer.is_running {
                    if self.runner.timer.state == SessionState::Idle {
                        self.cycle = CycleTally::default();
                    }
                    if self.selected_mode == Mode::Deep && self.db_store.is_some() {
                        let mut b_store = BlockStore {
                            id: 0,
                            mode: "deep".to_string(),
                            planned_secs: self.deep_duration.num_seconds(),
                            started_at: self.clock.now(),
                            ended_at: None,
                            completed: false,
                            pauses: 0,
                        };
                        if let Some(store) = &mut self.db_store {
                            if store.create_block(&mut b_store).is_ok() {
                                self.current_block_id = Some(b_store.id);
                            }
                        }
                    }

                    if let Err(e) = self.runner.start(&clock) {
                        self.set_status(e);
                    } else {
                        self.run_hooks(None, Some(self.runner.timer.phase));
                        self.write_state();
                    }
                }
            }
            KeyCode::Char(' ') => {
                if self.runner.timer.is_running {
                    if self.runner.timer.is_paused {
                        let _ = self.runner.timer.resume(&clock);
                    } else {
                        let _ = self.runner.timer.pause(&clock);
                        self.cycle.pauses += 1;
                        if self.selected_mode == Mode::Deep {
                            if let (Some(id), Some(store)) = (self.current_block_id, &self.db_store) {
                                let _ = store.increment_block_pauses(id);
                            }
                        }
                    }
                    self.write_state();
                }
            }
            KeyCode::Char('n') => {
                if self.runner.timer.is_running || self.runner.timer.is_paused {
                    let prev_phase = self.runner.timer.phase;
                    let started_at = self.runner.timer.started_at.unwrap_or(clock.now());
                    // A skipped segment counts only the time actually spent.
                    let spent = self.segment_spent();

                    let (evt, _ok) = self.runner.skip(&clock);
                    self.record_session(prev_phase, started_at, self.clock.now(), false, spent);
                    let started = if evt.event_type == RunnerEventType::BlockEnded {
                        None
                    } else {
                        self.running_phase()
                    };
                    self.run_hooks(Some(prev_phase), started);
                    self.refresh_today();
                    if evt.event_type != RunnerEventType::BlockEnded && self.runner.timer.phase != SessionPhase::Work {
                        self.begin_break();
                    }

                    if evt.event_type == RunnerEventType::BlockEnded {
                        self.end_deep_block(false);
                    } else if self.selected_mode == Mode::Quick && prev_phase == SessionPhase::LongBreak {
                        self.show_recap_screen();
                    }

                    self.write_state();
                }
            }
            KeyCode::Char('r') => self.reset_to_ready(),
            KeyCode::Char('t') => {
                self.input_mode = InputMode::TaskInput;
                self.input_text = self.current_task.clone();
                self.load_task_suggestions();
            }
            KeyCode::Char('p') => {
                self.input_mode = InputMode::ProjectInput;
                self.input_text = self.current_project_name.clone();
                self.load_project_suggestions();
            }
            KeyCode::Char('d') => {
                if !self.runner.timer.is_running {
                    self.input_mode = InputMode::DurationPicker;
                }
            }
            KeyCode::Char('T') => {
                self.cycle_theme();
            }
            KeyCode::Char('L') => {
                self.cycle_layout();
            }
            KeyCode::Char('a') => {
                self.input_mode = InputMode::SoundPicker;
            }
            KeyCode::Char('S') => {
                self.zen_mode = !self.zen_mode;
            }
            KeyCode::Char('e') => {
                self.cycle_effects();
            }
            KeyCode::Char('v') => {
                self.cycle_verb();
            }
            _ => {}
        }
        Ok(false)
    }

    /// Rows in the `d` menu: four lengths, custom, and while deep focus is
    /// set up, "Back to normal focus".
    fn picker_rows(&self) -> usize {
        if self.selected_mode == Mode::Deep { 6 } else { 5 }
    }

    fn handle_duration_picker_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        let rows = self.picker_rows();
        match key.code {
            KeyCode::Char('q') => return Ok(true),
            KeyCode::Esc => self.input_mode = InputMode::None,
            KeyCode::Char('1') => self.selected_duration_idx = 0,
            KeyCode::Char('2') => self.selected_duration_idx = 1,
            KeyCode::Char('3') => self.selected_duration_idx = 2,
            KeyCode::Char('4') => self.selected_duration_idx = 3,
            KeyCode::Char('5') => self.selected_duration_idx = 4,
            KeyCode::Char('6') if rows == 6 => self.selected_duration_idx = 5,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.selected_duration_idx == 0 {
                    self.selected_duration_idx = rows - 1;
                } else {
                    self.selected_duration_idx -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.selected_duration_idx = (self.selected_duration_idx + 1) % rows;
            }
            KeyCode::Enter => {
                if self.selected_duration_idx >= rows {
                    self.selected_duration_idx = 1;
                }
                if self.selected_duration_idx == 5 {
                    self.leave_deep_focus();
                    self.selected_duration_idx = 1;
                    self.input_mode = InputMode::None;
                    self.set_status("Back to normal focus");
                } else if self.selected_duration_idx <= 3 {
                    self.deep_duration = preset_duration(self.selected_duration_idx);
                    self.configure_deep_focus(self.deep_duration);
                    self.input_mode = InputMode::None;
                } else {
                    self.input_mode = InputMode::CustomDurationInput;
                    self.input_text.clear();
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn handle_custom_duration_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        match key.code {
            KeyCode::Esc => self.input_mode = InputMode::DurationPicker,
            KeyCode::Enter => {
                if let Ok(d) = parse_custom_duration(&self.input_text) {
                    self.deep_duration = d;
                    self.configure_deep_focus(self.deep_duration);
                    self.input_mode = InputMode::None;
                } else {
                    self.set_status("Invalid duration format (e.g., 90m, 1h30m)");
                    self.input_mode = InputMode::DurationPicker;
                }
            }
            KeyCode::Backspace => {
                self.input_text.pop();
            }
            KeyCode::Char(c) => {
                self.input_text.push(c);
            }
            _ => {}
        }
        Ok(false)
    }

    fn handle_sound_picker_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        let profiles = sound_profiles();
        match key.code {
            KeyCode::Char('q') => return Ok(true),
            KeyCode::Esc => self.input_mode = InputMode::None,
            KeyCode::Up | KeyCode::Char('k') => {
                if self.selected_sound_idx == 0 {
                    self.selected_sound_idx = profiles.len() - 1;
                } else {
                    self.selected_sound_idx -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.selected_sound_idx = (self.selected_sound_idx + 1) % profiles.len();
            }
            KeyCode::Char(' ') => {
                if let Some(p) = profiles.get(self.selected_sound_idx) {
                    self.notifier.preview_sound_event(p.start_event);
                }
            }
            KeyCode::Enter => {
                if let Some(p) = profiles.get(self.selected_sound_idx) {
                    self.cfg.sound_start_event = p.start_event.to_string();
                    self.cfg.sound_end_event = p.end_event.to_string();
                    self.notifier.set_sound_events(p.start_event.to_string(), p.end_event.to_string());
                    let saved = save_string_setting("sound_start_event", p.start_event)
                        .and_then(|_| save_string_setting("sound_end_event", p.end_event));
                    match saved {
                        Ok(()) => self.set_status(&format!("Sound: {}", p.name)),
                        Err(e) => self.set_status(&format!("Sound: {} (not saved: {})", p.name, e)),
                    }
                    self.input_mode = InputMode::None;
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn handle_text_input_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        match key.code {
            KeyCode::Esc => {
                self.input_mode = InputMode::None;
            }
            KeyCode::Enter => {
                let text = self.input_text.trim().to_string();
                match self.input_mode {
                    InputMode::TaskInput => {
                        self.current_task = text.clone();
                        self.current_verb_label = get_verb_for_task(&text);
                        self.write_state();
                    }
                    InputMode::ProjectInput => {
                        self.set_project_by_name(&text);
                        self.write_state();
                    }
                    InputMode::NoteInput => {
                        // The block's last focus segment is already saved;
                        // the note belongs on that row, not on a new one.
                        if let (Some(id), Some(store)) = (self.last_work_session_id, &self.db_store) {
                            if !text.is_empty() {
                                if let Err(e) = store.set_session_note(id, Some(&text)) {
                                    self.set_status(&e);
                                }
                            }
                        }
                        self.stats_changed();
                        // The recap was put together when the block ended.
                        self.input_mode = if self.recap_info.is_some() {
                            InputMode::RecapScreen
                        } else {
                            InputMode::None
                        };
                        return Ok(false);
                    }
                    _ => {}
                }
                self.input_mode = InputMode::None;
            }
            KeyCode::Backspace => {
                self.input_text.pop();
                self.filter_suggestions();
            }
            KeyCode::Down => {
                if !self.filtered_suggestions.is_empty() {
                    self.suggestion_index = (self.suggestion_index + 1).min(self.filtered_suggestions.len() as i32 - 1);
                }
            }
            KeyCode::Up => {
                if self.suggestion_index > -1 {
                    self.suggestion_index -= 1;
                }
            }
            KeyCode::Tab => {
                if self.suggestion_index >= 0 && (self.suggestion_index as usize) < self.filtered_suggestions.len() {
                    self.input_text = self.filtered_suggestions[self.suggestion_index as usize].clone();
                }
            }
            KeyCode::Char(c) => {
                self.input_text.push(c);
                self.filter_suggestions();
            }
            _ => {}
        }
        Ok(false)
    }

    fn handle_restore_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => self.restore_saved_session(),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => self.discard_saved_session(),
            KeyCode::Char('q') => return Ok(true),
            _ => {}
        }
        Ok(false)
    }

    fn restore_durations(&self) -> RestoreDurations {
        RestoreDurations {
            quick_work: self.cfg.quick_focus_work_duration_as_duration(),
            quick_short_break: self.cfg.quick_focus_short_break_duration_as_duration(),
            quick_long_break: self.cfg.quick_focus_long_break_duration_as_duration(),
            quick_sessions_before_long_break: self.cfg.quick_focus_sessions_before_long_break(),
            quick_auto_advance: self.cfg.quick_focus_auto_advance(),
            deep_work: self.cfg.deep_focus_work_duration_as_duration(),
            deep_short_break: self.cfg.deep_focus_short_break_duration_as_duration(),
            deep_long_break: self.cfg.deep_focus_long_break_duration_as_duration(),
            deep_sessions_before_long_break: self.cfg.deep_focus_sessions_before_long_break(),
        }
    }

    /// `y`: carry on with the same time left, mode, task and project.
    fn restore_saved_session(&mut self) {
        self.restore_pending = false;
        let Some(mgr) = &self.state_manager else { return };
        match restore_runner_from(mgr, &self.restore_durations(), self.clock.now()) {
            Ok((runner, st)) => {
                self.runner = runner;
                self.current_task = st.task.unwrap_or_default();
                self.current_verb_label = get_verb_for_task(&self.current_task);
                self.current_project_id = st.project_id;
                self.current_project_name = st.project_name.unwrap_or_default();
                if self.runner.block.mode == Mode::Deep {
                    self.selected_mode = Mode::Deep;
                    self.deep_duration = self.runner.block.planned_total;
                    self.current_block_id = st.block_id;
                }
                self.write_state();
            }
            Err(e) => {
                self.set_status(&format!("Restore failed: {}", e));
                self.write_state();
            }
        }
    }

    /// `n`: start clean, but keep the minutes already focused.
    fn discard_saved_session(&mut self) {
        self.restore_pending = false;
        self.record_saved_focus();
        self.runner.timer.reset();
        self.refresh_today();
        self.write_state();
    }

    /// A session left by a PomoGo that quit too long ago to restore still
    /// keeps the minutes it focused.
    fn keep_focus_from_an_old_session(&mut self) {
        let old = self
            .state_manager
            .as_ref()
            .and_then(|m| m.read().ok().flatten())
            .is_some_and(|st| st.state != "idle" && crate::statefile::is_stale(&st));
        if old {
            self.record_saved_focus();
            self.write_state();
        }
    }

    /// Saves the focus time of the session in the state file as a skipped
    /// focus session, and closes its deep focus block.
    fn record_saved_focus(&mut self) {
        let saved = self.state_manager.as_ref().and_then(|m| m.read().ok().flatten());
        if let Some(st) = saved.filter(|st| st.session_type == "work" && st.state == "work") {
            let elapsed = frozen_elapsed(&st);
            if elapsed > Duration::zero() {
                if let Some(store) = &mut self.db_store {
                    let started_at = DateTime::from_timestamp(st.started_at, 0)
                        .unwrap_or_else(|| self.clock.now() - elapsed);
                    let mut sess = DbSession {
                        id: 0,
                        session_type: "work".to_string(),
                        task: st.task.clone(),
                        note: None,
                        started_at,
                        ended_at: Some(started_at + elapsed),
                        completed: false,
                        duration_secs: elapsed.num_seconds(),
                        project_id: st.project_id,
                        project_name: st.project_name.clone(),
                        mode: Some(st.mode.clone()),
                        block_id: st.block_id,
                    };
                    let _ = store.save_session(&mut sess);
                }
            }
            if let (Some(id), Some(store)) = (st.block_id, &self.db_store) {
                let _ = store.finish_block(id, false, self.clock.now());
            }
        }
    }

    /// Pauses the running segment as of the moment the computer went to
    /// sleep, so sleep never counts as focus (`pause_on_suspend`).
    fn pause_for_sleep(&mut self, prev_wall: DateTime<Utc>, now: DateTime<Utc>, mono: Duration) {
        let slept = (now - prev_wall) - mono;
        if !self.cfg.pause_on_suspend || slept < SLEEP_GAP {
            return;
        }
        let timer = &mut self.runner.timer;
        if !timer.is_running || timer.is_paused {
            return;
        }
        let fell_asleep = AppClock::Fixed(prev_wall + mono);
        if timer.pause(&fell_asleep).is_ok() {
            self.paused_by_lock = false;
            self.status_message = "Paused while your computer slept".to_string();
            self.status_clear_at = Some(Instant::now() + StdDuration::from_secs(600));
            self.write_state();
        }
    }

    /// Time spent so far in the running segment.
    fn segment_spent(&self) -> Duration {
        let timer = &self.runner.timer;
        let left = match timer.ends_at {
            Some(ends) if !timer.is_paused => ends - self.clock.now(),
            _ => timer.remaining_time,
        };
        (self.runner.block.current_segment.duration - left).max(Duration::zero())
    }

    /// A fresh normal (quick) focus cycle that keeps the count of focus
    /// segments, so long breaks still come at the right time.
    fn new_quick_runner(&self, session_count: usize) -> Runner {
        let mut block = Block::new_quick(
            self.cfg.quick_focus_work_duration_as_duration(),
            self.cfg.quick_focus_short_break_duration_as_duration(),
            self.cfg.quick_focus_long_break_duration_as_duration(),
            self.cfg.quick_focus_sessions_before_long_break(),
            self.cfg.quick_focus_auto_advance(),
        );
        block.session_count = session_count;
        let mut runner = Runner::new(block);
        runner.timer.session_count = session_count;
        runner
    }

    /// `r`: back to a clean READY focus. Minutes already focused are saved
    /// as a skipped focus session; a deep focus block ends.
    fn reset_to_ready(&mut self) {
        let timer = &self.runner.timer;
        if timer.is_running && timer.phase == SessionPhase::Work {
            let spent = self.segment_spent();
            if spent > Duration::zero() {
                let started_at = timer.started_at.unwrap_or(self.clock.now() - spent);
                self.record_session(SessionPhase::Work, started_at, self.clock.now(), false, spent);
            }
        }
        self.finish_block(false);
        let count = if self.runner.block.mode == Mode::Quick { self.runner.block.session_count } else { 0 };
        self.runner = self.new_quick_runner(count);
        self.selected_mode = Mode::Quick;
        self.current_block_id = None;
        self.refresh_today();
        self.write_state();
    }

    fn configure_deep_focus(&mut self, total: Duration) {
        let block = Block::new_deep(
            total,
            self.cfg.deep_focus_work_duration_as_duration(),
            self.cfg.deep_focus_short_break_duration_as_duration(),
            self.cfg.deep_focus_long_break_duration_as_duration(),
            self.cfg.deep_focus_sessions_before_long_break(),
            true,
        );
        self.runner = Runner::new(block);
        self.selected_mode = Mode::Deep;
        self.deep_duration = total;
        self.set_status(&format!("Deep Focus: {} min block", total.num_minutes()));
    }

    fn daily_goal(&self) -> Duration {
        Duration::minutes(self.cfg.daily_goal_minutes as i64)
    }

    /// Focus time today, including the part of the running focus segment
    /// that has already elapsed.
    fn today_focus(&self) -> Duration {
        let timer = &self.runner.timer;
        let running = if timer.is_running && timer.phase == SessionPhase::Work {
            (self.runner.block.current_segment.duration - timer.remaining_time).max(Duration::zero())
        } else {
            Duration::zero()
        };
        self.today_focus_done + running
    }

    /// Reloads today's totals from the database.
    fn refresh_today(&mut self) {
        let Some(store) = &self.db_store else { return };
        let now = self.clock.now();
        let sessions = store.get_sessions(now - Duration::days(400), now + Duration::days(1)).unwrap_or_default();
        let stats = calculate_stats(&sessions, Local::now(), None);
        self.today_focus_done = Duration::seconds(stats.today_focus_secs);
        self.streak_days = stats.current_streak;
        self.water_today = store.count_wellness_since("water", local_midnight_utc()).unwrap_or(0);
    }

    fn show_nudge(&mut self, nudge: Nudge) {
        self.nudge = Some((nudge, Instant::now()));
        self.notifier.notify_custom(nudge.title(), nudge.message(), Urgency::Low);
    }

    fn check_daily_goal(&mut self) {
        let goal = self.daily_goal();
        if self.goal_reached_notified || goal == Duration::zero() || self.today_focus() < goal {
            return;
        }
        self.goal_reached_notified = true;
        let msg = format!("{} of focus today. Anything more is a bonus.", fmt_hm(goal));
        self.notifier.notify_custom("Daily goal reached", &msg, Urgency::Normal);
        self.set_status("Daily goal reached. Anything more is a bonus.");
    }

    fn begin_break(&mut self) {
        self.break_count += 1;
        self.wellness.break_started();
        if matches!(self.nudge, Some((Nudge::Eyes | Nudge::Stretch, _))) {
            self.nudge = None;
        }
    }

    fn log_water(&mut self) {
        if let Some(store) = &self.db_store {
            let _ = store.log_wellness(Nudge::Water.as_str(), self.clock.now());
        }
        self.water_today += 1;
        self.wellness.done(Nudge::Water);
        if matches!(self.nudge, Some((Nudge::Water, _))) {
            self.nudge = None;
        }
        let glasses = if self.water_today == 1 { "glass" } else { "glasses" };
        self.set_status(&format!("{} {} of water today", self.water_today, glasses));
    }

    fn hints(&self) -> String {
        let timer = &self.runner.timer;
        let mut keys: Vec<&str> = if !timer.is_running {
            vec!["enter start", "t task", "p project", "d deep focus"]
        } else if timer.is_paused {
            vec!["enter resume", "n skip", "r reset", "t task"]
        } else {
            vec!["enter pause", "n skip", "t task"]
        };
        if self.cfg.wellness.water_minutes > 0 {
            keys.push("w water");
        }
        if self.nudge.is_some() {
            keys.push("esc dismiss");
        }
        keys.extend(["tab stats", "? keys"]);
        keys.join("  ·  ")
    }

    fn next_up(&self) -> String {
        let timer = &self.runner.timer;
        if !timer.is_running {
            let mins = self.runner.block.current_segment.duration.num_minutes();
            return format!("press enter to start a {}-minute focus", mins);
        }
        let left = fmt_hm(timer.remaining_time + Duration::seconds(59));
        let mut parts = vec![match timer.phase {
            SessionPhase::Work => format!("break in {}", left),
            _ if self.runner.block.auto_advance => format!("focus resumes in {}", left),
            _ => format!("break ends in {}", left),
        }];
        if timer.phase == SessionPhase::Work {
            if let Some((n, due)) = self.wellness.next_due() {
                if due < timer.remaining_time {
                    parts.push(format!("{} in {}", n.as_str(), fmt_hm(due + Duration::seconds(59))));
                }
            }
        }
        parts.join("  ·  ")
    }

    /// Reloads the palette when the Omarchy theme changes underneath us.
    fn follow_omarchy_theme(&mut self) {
        if self.current_theme_name != "omarchy" {
            return;
        }
        let mtime = omarchy_colors_mtime();
        if mtime != self.omarchy_palette_mtime {
            self.omarchy_palette_mtime = mtime;
            self.theme = theme::get("omarchy");
        }
    }

    fn cycle_theme(&mut self) {
        let all = theme::list();
        if let Some(pos) = all.iter().position(|t| t == &self.current_theme_name) {
            let next_pos = (pos + 1) % all.len();
            self.current_theme_name = all[next_pos].clone();
        } else {
            self.current_theme_name = all.first().cloned().unwrap_or_else(|| "tokyo-night".to_string());
        }
        self.theme = theme::get(&self.current_theme_name);
        let name = self.current_theme_name.clone();
        self.save_look("Theme", "theme", &name);
    }

    fn cycle_layout(&mut self) {
        let layouts = LAYOUT_NAMES;
        if let Some(pos) = layouts.iter().position(|l| *l == self.current_layout_name.as_str()) {
            let next_pos = (pos + 1) % layouts.len();
            self.current_layout_name = layouts[next_pos].to_string();
        } else {
            self.current_layout_name = "focus".to_string();
        }
        let name = self.current_layout_name.clone();
        self.save_look("Layout", "layout", &name);
    }

    fn cycle_effects(&mut self) {
        let effects = ["none", "stars", "snow", "rain", "embers", "scanline"];
        if let Some(pos) = effects.iter().position(|e| *e == self.current_effects_name.as_str()) {
            let next_pos = (pos + 1) % effects.len();
            self.current_effects_name = effects[next_pos].to_string();
        } else {
            self.current_effects_name = "none".to_string();
        }
        let name = self.current_effects_name.clone();
        self.save_look("Effects", "effects", &name);
    }

    /// Applies a look change and saves it to config.toml so it survives a
    /// restart.
    fn save_look(&mut self, label: &str, key: &str, value: &str) {
        match save_string_setting(key, value) {
            Ok(()) => self.set_status(&format!("{}: {}", label, value)),
            Err(e) => self.set_status(&format!("{}: {} (not saved: {})", label, value, e)),
        }
    }

    fn cycle_verb(&mut self) {
        let verbs = [
            "Building", "Focusing", "Writing", "Testing", "Reviewing",
            "Refactoring", "Designing", "Reading",
        ];
        if let Some(pos) = verbs.iter().position(|v| *v == self.current_verb_label.as_str()) {
            let next_pos = (pos + 1) % verbs.len();
            self.current_verb_label = verbs[next_pos].to_string();
        } else {
            self.current_verb_label = "Building".to_string();
        }
        self.set_status(&format!("Activity: {}", self.current_verb_label));
    }

    /// Shows a config warning long enough to read at startup.
    pub fn show_startup_warning(&mut self, msg: &str) {
        // The full text (with the suggested name) is on stderr and in
        // `pomogo doctor`; keep the on-screen line short enough to fit.
        let short = msg.split(" is ignored").next().unwrap_or(msg);
        self.status_message = format!("config: {}", short);
        self.status_clear_at = Some(Instant::now() + StdDuration::from_secs(10));
    }

    fn set_status(&mut self, msg: &str) {
        self.needs_redraw = true;
        self.status_message = msg.to_string();
        self.status_clear_at = Some(Instant::now() + StdDuration::from_secs(2));
    }

    fn copy_stats_to_clipboard(&mut self) {
        let sessions = self.db_store.as_ref().and_then(|s| {
            s.get_sessions(self.clock.now() - Duration::days(365), self.clock.now() + Duration::days(1)).ok()
        }).unwrap_or_default();

        let s = calculate_stats(&sessions, Local::now(), None);
        let summary = format!(
            "PomoGo Stats - Today: {} sessions ({} mins) | Streak: {} days | Month: {} sessions",
            s.today_count, s.today_minutes, s.current_streak, s.month_count
        );

        // Copy via arboard
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(&summary);
        }

        // OSC 52 fallback
        let b64 = base64_encode(&summary);
        print!("\x1b]52;c;{}\x07", b64);
        let _ = stdout().flush();

        self.set_status("Copied stats to clipboard!");
    }

    fn load_task_suggestions(&mut self) {
        self.suggestions.clear();
        if let Some(store) = &self.db_store {
            if let Ok(tasks) = store.get_unique_tasks(self.current_project_id) {
                self.suggestions = tasks;
            }
        }
        self.filtered_suggestions = self.suggestions.clone();
        self.suggestion_index = -1;
    }

    fn load_project_suggestions(&mut self) {
        self.suggestions.clear();
        if let Some(store) = &self.db_store {
            if let Ok(projects) = store.get_projects() {
                self.suggestions = projects.into_iter().filter(|p| !p.archived).map(|p| p.name).collect();
            }
        }
        self.filtered_suggestions = self.suggestions.clone();
        self.suggestion_index = -1;
    }

    fn filter_suggestions(&mut self) {
        let q = self.input_text.trim().to_lowercase();
        if q.is_empty() {
            self.filtered_suggestions = self.suggestions.clone();
        } else {
            self.filtered_suggestions = self
                .suggestions
                .iter()
                .filter(|s| s.to_lowercase().contains(&q))
                .cloned()
                .collect();
        }
        if self.suggestion_index >= self.filtered_suggestions.len() as i32 {
            self.suggestion_index = self.filtered_suggestions.len() as i32 - 1;
        }
    }

    fn load_stats(&mut self) {
        let now = self.clock.now();
        let sessions = self
            .db_store
            .as_ref()
            .and_then(|s| s.get_sessions(now - Duration::days(365), now + Duration::days(1)).ok())
            .unwrap_or_default();
        let stats = calculate_stats(&sessions, Local::now(), None);
        self.stats_view = Some((stats, sessions));
        self.stats_loads += 1;
    }

    /// Sessions changed: reload the stats screen if it is open, and drop the
    /// loaded copy otherwise so it is fresh next time.
    fn stats_changed(&mut self) {
        self.stats_view = None;
        if self.show_stats {
            self.load_stats();
        }
        self.needs_redraw = true;
    }

    fn record_session(
        &mut self,
        phase: SessionPhase,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
        completed: bool,
        duration: Duration,
    ) {
        if let Some(store) = &mut self.db_store {
            let type_str = match phase {
                SessionPhase::Work => "work",
                SessionPhase::ShortBreak => "short_break",
                SessionPhase::LongBreak => "long_break",
            };
            let mut sess = DbSession {
                id: 0,
                session_type: type_str.to_string(),
                task: Some(self.current_task.clone()),
                note: None,
                started_at,
                ended_at: Some(ended_at),
                completed,
                duration_secs: duration.num_seconds(),
                project_id: self.current_project_id,
                project_name: Some(self.current_project_name.clone()),
                mode: Some(self.runner.block.mode.as_str().to_string()),
                block_id: self.current_block_id,
            };
            if store.save_session(&mut sess).is_ok() && phase == SessionPhase::Work {
                self.last_work_session_id = Some(sess.id);
            }
        }
        self.stats_changed();
        if phase == SessionPhase::Work {
            self.cycle.focus += duration.max(Duration::zero());
            self.cycle.focus_segments += 1;
        } else {
            self.cycle.breaks += 1;
        }
    }

    fn finish_block(&mut self, completed: bool) {
        if self.runner.block.mode == Mode::Deep {
            if let (Some(id), Some(store)) = (self.current_block_id, &self.db_store) {
                let _ = store.finish_block(id, completed, self.clock.now());
            }
        }
    }

    /// A deep focus block is over (finished or its last segment skipped):
    /// close it, ask for a note or show the recap, and go back to READY in
    /// normal mode so Enter starts an ordinary focus.
    fn end_deep_block(&mut self, completed: bool) {
        self.finish_block(completed);
        self.show_recap_screen();
        let ask_for_note = self.cfg.prompt_for_notes;
        self.leave_deep_focus();
        if ask_for_note {
            self.input_mode = InputMode::NoteInput;
            self.input_text.clear();
        }
    }

    /// Back to normal focus, READY to start.
    fn leave_deep_focus(&mut self) {
        self.runner = self.new_quick_runner(0);
        self.selected_mode = Mode::Quick;
        self.current_block_id = None;
        self.write_state();
    }

    fn show_recap_screen(&mut self) {
        let sessions = self.db_store.as_ref().and_then(|s| {
            s.get_sessions(self.clock.now() - Duration::days(365), self.clock.now() + Duration::days(1)).ok()
        }).unwrap_or_default();
        let streak = calculate_stats(&sessions, Local::now(), None).current_streak;

        let block = self
            .current_block_id
            .filter(|_| self.runner.block.mode == Mode::Deep)
            .and_then(|id| self.db_store.as_ref()?.get_block(id).ok().flatten());
        let info = match block {
            // Deep focus: from the database, so it is right after a restore too.
            Some(b) => {
                let in_block: Vec<_> = sessions.iter().filter(|s| s.block_id == Some(b.id)).collect();
                RecapInfo {
                    total_focused: Duration::seconds(in_block.iter().map(|s| s.focused_secs()).sum()),
                    segments: in_block.iter().filter(|s| s.session_type == "work").count(),
                    breaks: in_block.iter().filter(|s| s.session_type != "work").count(),
                    pauses: b.pauses.max(0) as usize,
                    streak,
                    is_deep: true,
                }
            }
            None => RecapInfo {
                total_focused: self.cycle.focus,
                segments: self.cycle.focus_segments,
                breaks: self.cycle.breaks,
                pauses: self.cycle.pauses,
                streak,
                is_deep: false,
            },
        };
        self.recap_info = Some(info);
        self.cycle = CycleTally::default();
        self.input_mode = InputMode::RecapScreen;
    }

    fn write_state(&self) {
        // Until the restore question is answered, the file still holds the
        // session to restore; writing now would replace it with this idle one.
        if self.restore_pending {
            return;
        }
        if let Some(mgr) = &self.state_manager {
            let _ = mgr.write_at(
                self.clock.now(),
                &self.runner,
                Some(&self.current_task),
                self.current_project_id,
                Some(&self.current_project_name),
                self.current_block_id,
                &Companion {
                    today_focus_secs: self.today_focus().num_seconds(),
                    daily_goal_secs: self.daily_goal().num_seconds(),
                    water_today: self.water_today,
                    nudge: self.nudge.map(|(n, _)| n.as_str().to_string()),
                },
            );
        }
    }

    fn persist_on_quit(&self) {
        self.write_state();
    }

    fn update_terminal_title(&self) {
        if !self.cfg.terminal_title_enabled {
            return;
        }
        let mins = self.runner.timer.remaining_time.num_minutes();
        let secs = self.runner.timer.remaining_time.num_seconds() % 60;
        let icon = match self.runner.timer.phase {
            SessionPhase::Work => "🍅",
            _ => "☕",
        };
        let title = format!("{} {:02}:{:02} - PomoGo", icon, mins, secs);
        print!("\x1b]0;{}\x07", title);
        let _ = stdout().flush();
    }

    /// Runs the user's hooks for a change of segment: the end hook of the
    /// segment that `ended`, then the start hook of the one that `started`.
    /// They run in that order on a background thread, so a slow hook never
    /// holds up the timer. Reset and quit run no hooks.
    fn run_hooks(&self, ended: Option<SessionPhase>, started: Option<SessionPhase>) {
        let end_hook = ended.and_then(|p| match p {
            SessionPhase::Work => self.cfg.on_work_end.clone(),
            SessionPhase::ShortBreak | SessionPhase::LongBreak => self.cfg.on_break_end.clone(),
        });
        let start_hook = started.and_then(|p| match p {
            SessionPhase::Work => self.cfg.on_work_start.clone(),
            SessionPhase::ShortBreak | SessionPhase::LongBreak => self.cfg.on_break_start.clone(),
        });
        let cmds: Vec<String> = [end_hook, start_hook]
            .into_iter()
            .flatten()
            .filter(|c| !c.trim().is_empty())
            .collect();
        if cmds.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            for cmd in cmds {
                let _ = Command::new("sh").args(["-c", &cmd]).status();
            }
        });
    }

    /// The phase that is now running, for start hooks; none while waiting
    /// for a key (autopilot off) or after a block ended.
    fn running_phase(&self) -> Option<SessionPhase> {
        self.runner.timer.is_running.then_some(self.runner.timer.phase)
    }

    fn render_frame(&mut self, out: &mut std::io::Stdout) -> Result<(), std::io::Error> {
        let rendered = self.compose_frame();
        self.write_frame(out, &rendered)
    }

    /// The text of the next frame.
    pub fn compose_frame(&mut self) -> String {
        self.needs_redraw = false;
        if self.show_stats && self.stats_view.is_none() {
            self.load_stats();
        }
        let frame = Frame {
            width: self.width,
            height: self.height,
        };

        if self.restore_pending {
            render_restore_prompt(self.width, self.height, &self.theme)
        } else if self.show_help {
            render_help(self.width, self.height, &self.theme)
        } else if let (true, Some((s, sessions))) = (self.show_stats, &self.stats_view) {
            render_stats(self.width, self.height, &self.theme, s, &self.status_message, sessions)
        } else {
            match self.input_mode {
                InputMode::DurationPicker => render_duration_picker(
                    self.width,
                    self.height,
                    &self.theme,
                    self.selected_duration_idx,
                    &self.cfg,
                    self.selected_mode == Mode::Deep,
                ),
                InputMode::SoundPicker => {
                    render_sound_picker(self.width, self.height, &self.theme, self.selected_sound_idx, &sound_profiles())
                }
                InputMode::TaskInput => render_input(
                    self.width,
                    self.height,
                    &self.theme,
                    "task",
                    &self.input_text,
                    &self.filtered_suggestions,
                    self.suggestion_index,
                ),
                InputMode::ProjectInput => render_input(
                    self.width,
                    self.height,
                    &self.theme,
                    "project",
                    &self.input_text,
                    &self.filtered_suggestions,
                    self.suggestion_index,
                ),
                InputMode::NoteInput => render_input(
                    self.width,
                    self.height,
                    &self.theme,
                    "note",
                    &self.input_text,
                    &[],
                    -1,
                ),
                InputMode::CustomDurationInput => render_input(
                    self.width,
                    self.height,
                    &self.theme,
                    "custom_duration",
                    &self.input_text,
                    &[],
                    -1,
                ),
                InputMode::RecapScreen => {
                    if let Some(info) = &self.recap_info {
                        render_recap(self.width, self.height, &self.theme, info)
                    } else {
                        self.render_timer_layout(&frame)
                    }
                }
                InputMode::None => self.render_timer_layout(&frame),
            }
        }
    }

    fn write_frame(&self, out: &mut std::io::Stdout, rendered: &str) -> Result<(), std::io::Error> {
        // Raw mode does not translate "\n" into "\r\n", so position every row
        // explicitly and clear whatever the previous frame left behind.
        queue!(out, BeginSynchronizedUpdate)?;
        let mut row = 0u16;
        for line in rendered.split('\n').take(self.height.max(1)) {
            queue!(out, cursor::MoveTo(0, row))?;
            write!(out, "{}\x1b[0m", clip_visible(line.trim_end_matches('\r'), self.width))?;
            queue!(out, Clear(ClearType::UntilNewLine))?;
            row += 1;
        }
        if (row as usize) < self.height {
            queue!(out, cursor::MoveTo(0, row), Clear(ClearType::FromCursorDown))?;
        }
        queue!(out, EndSynchronizedUpdate)?;
        out.flush()?;

        Ok(())
    }

    fn render_timer_layout(&self, frame: &Frame) -> String {
        let (resolved_name, layout_fn) = resolve_layout(&self.current_layout_name, frame.width, frame.height);

        let total_block = if self.runner.block.mode == Mode::Deep {
            self.runner.block.planned_total
        } else {
            self.runner.block.current_segment.duration
        };

        // Before the first start the timer holds no time yet; show the
        // segment that is about to run instead of 00:00.
        let idle = self.runner.timer.state == SessionState::Idle;
        let segment_remaining = if idle && self.runner.timer.remaining_time <= Duration::zero() {
            self.runner.block.current_segment.duration
        } else {
            self.runner.timer.remaining_time
        };

        let progress = if idle {
            0.0
        } else if total_block > Duration::zero() {
            let elapsed = total_block - self.runner.block.remaining(segment_remaining);
            (elapsed.num_seconds() as f64 / total_block.num_seconds() as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let ds = DisplayState {
            mode_label: self.current_verb_label.clone(),
            project: self.current_project_name.clone(),
            task: self.current_task.clone(),
            phase_kind: self.runner.timer.phase,
            segment_remaining,
            block_remaining: if self.runner.block.mode == Mode::Deep {
                self.runner.block.remaining(segment_remaining)
            } else {
                Duration::zero()
            },
            progress,
            segment_index: self.runner.block.index,
            segment_count: if self.runner.block.mode == Mode::Deep {
                self.runner.block.segments.len()
            } else {
                self.runner.block.sessions_before_long_break
            },
            paused: self.runner.timer.is_paused,
            running: self.runner.timer.is_running,
            idle,
            status_message: if !self.status_message.is_empty() {
                self.status_message.clone()
            } else if self.runner.timer.is_paused {
                "paused".to_string()
            } else {
                self.next_up()
            },
            hints_visibility: true,
            theme_name: self.current_theme_name.clone(),
            layout_name: resolved_name.to_string(),
            zen: self.zen_mode,
            git_branch: self.git_branch.clone(),
            tmux_session: self.tmux_session.clone(),
            today_focus: self.today_focus(),
            daily_goal: self.daily_goal(),
            streak_days: self.streak_days,
            water_today: self.water_today,
            next_up: self.next_up(),
            nudge: self.nudge.map(|(n, _)| (n.glyph().to_string(), n.title().to_string(), n.message().to_string())),
            break_tip: break_tip(
                self.runner.timer.phase == SessionPhase::LongBreak,
                self.break_count,
            )
            .to_string(),
            hints: self.hints(),
            toast: self.status_message.clone(),
        };

        let layout_output = layout_fn(&ds, &self.theme, frame);
        render_ambient(
            &self.current_effects_name,
            self.tick_count,
            frame.width,
            frame.height,
            &self.theme,
            &layout_output,
        )
    }

    /// Uses the project called `name`, creating it if it doesn't exist yet,
    /// so its sessions are saved under it. An empty name clears the project.
    pub fn set_project_by_name(&mut self, name: &str) {
        let name = name.trim();
        self.current_project_name = name.to_string();
        self.current_project_id = None;
        if name.is_empty() {
            return;
        }
        let Some(store) = &mut self.db_store else { return };
        match store.get_project_by_name(name) {
            Ok(Some(p)) => self.current_project_id = Some(p.id),
            Ok(None) => {
                let mut p = Project {
                    id: 0,
                    name: name.to_string(),
                    color: String::new(),
                    archived: false,
                    icon: String::new(),
                };
                match store.create_project(&mut p) {
                    Ok(()) => {
                        self.current_project_id = Some(p.id);
                        self.set_status(&format!("New project: {}", name));
                    }
                    Err(e) => self.set_status(&format!("Project not saved: {}", e)),
                }
            }
            Err(e) => self.set_status(&format!("Project not saved: {}", e)),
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
