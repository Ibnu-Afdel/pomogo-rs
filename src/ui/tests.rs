// Tests that drive the TUI's logic with a fixed clock, an in-memory
// database and a state file in a temporary folder. Nothing here reads or
// writes the real config, database or runtime folder.

use chrono::{Duration, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, AppClock};
use crate::config::Config;
use crate::statefile::StateManager;
use crate::store::Store;

pub(super) struct TestApp {
    pub app: App,
    /// Keeps the temporary folder alive for the whole test.
    pub _dir: tempfile::TempDir,
}

pub(super) fn test_config() -> Config {
    Config {
        notifications_enabled: false,
        sound_enabled: false,
        pause_on_lock: false,
        terminal_title_enabled: false,
        show_git: false,
        show_tmux: false,
        ..Config::default()
    }
}

pub(super) fn test_app(cfg: Config) -> TestApp {
    let dir = tempfile::tempdir().expect("temp dir");
    let app = App::with_storage(
        cfg,
        Some(StateManager::in_dir(dir.path().to_path_buf())),
        Some(Store::in_memory().expect("in-memory db")),
        false,
        // A few hours into today, so "today" is the same day for the whole test.
        AppClock::Fixed(Utc::now()),
    );
    TestApp { app, _dir: dir }
}

#[allow(dead_code)] // Helpers for the tests below; not every test uses each one.
impl TestApp {
    pub fn key(&mut self, c: char) {
        let _ = self.app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }

    pub fn press(&mut self, code: KeyCode) {
        let _ = self.app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.key(c);
        }
    }

    /// Moves the clock on second by second, as the real loop does.
    pub fn run_for(&mut self, d: Duration) {
        for _ in 0..d.num_seconds() {
            self.app.clock.advance(Duration::seconds(1));
            self.app.tick_second();
        }
    }

    pub fn sessions(&self) -> Vec<crate::store::models::DbSession> {
        let now = Utc::now();
        self.app
            .db_store
            .as_ref()
            .unwrap()
            .get_sessions(now - Duration::days(2), now + Duration::days(2))
            .unwrap()
    }

    pub fn work_sessions(&self) -> Vec<crate::store::models::DbSession> {
        self.sessions().into_iter().filter(|s| s.session_type == "work").collect()
    }
}

#[test]
fn harness_runs_a_quick_focus_to_its_break() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(25));
    let work = t.work_sessions();
    assert_eq!(work.len(), 1);
    assert!(work[0].completed);
    assert_eq!(work[0].duration_secs, 25 * 60);
}

/// Picks a custom deep focus length in the `d` menu.
fn choose_deep_focus(t: &mut TestApp, len: &str) {
    t.key('d');
    for _ in 0..3 {
        t.key('j');
    }
    t.press(KeyCode::Enter);
    t.type_text(len);
    t.press(KeyCode::Enter);
}

#[test]
fn a_deep_focus_note_is_added_to_the_saved_session() {
    let mut t = test_app(test_config());
    choose_deep_focus(&mut t, "30m");
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(30));
    t.type_text("wrote the parser");
    t.press(KeyCode::Enter);

    let work = t.work_sessions();
    assert_eq!(work.len(), 1, "the note must not add a second session");
    assert_eq!(work[0].duration_secs, 30 * 60);
    assert_eq!(work[0].note.as_deref(), Some("wrote the parser"));
}

#[test]
fn a_deep_focus_note_is_kept_when_the_last_segment_was_skipped() {
    let mut t = test_app(test_config());
    choose_deep_focus(&mut t, "30m");
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));
    t.key('n');
    t.type_text("stopped early");
    t.press(KeyCode::Enter);

    let work = t.work_sessions();
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].duration_secs, 10 * 60);
    assert_eq!(work[0].note.as_deref(), Some("stopped early"));
}

/// Quits `t` as `q` does, then opens a new PomoGo on the same state file
/// and database after `closed_for`, as if the first one had exited.
fn quit_and_reopen(t: TestApp, closed_for: Duration) -> TestApp {
    let TestApp { mut app, _dir: dir } = t;
    app.persist_on_quit();
    // The test process is still alive; mark the old PomoGo as gone.
    let mgr = StateManager::in_dir(dir.path().to_path_buf());
    let mut st = mgr.read().unwrap().unwrap();
    st.pid = 0;
    std::fs::write(&mgr.state_path, serde_json::to_string(&st).unwrap()).unwrap();

    let mut clock = app.clock.clone();
    clock.advance(closed_for);
    let now = crate::timer::Clock::now(&clock);
    let store = app.db_store.take();
    let cfg = app.cfg.clone();
    let pending = crate::restore::can_restore_from(&mgr, now);
    let app = App::with_storage(cfg, Some(mgr), store, pending, clock);
    TestApp { app, _dir: dir }
}

fn remaining(t: &TestApp) -> Duration {
    t.app.runner.timer.remaining_time
}

#[test]
fn quitting_freezes_the_timer_and_y_resumes_with_the_same_time_left() {
    let mut t = test_app(test_config());
    t.key('t');
    t.type_text("write docs");
    t.press(KeyCode::Enter);
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));

    let mut t = quit_and_reopen(t, Duration::hours(1));
    assert!(t.app.restore_pending, "restore is offered");
    // The prompt is on screen for a while before the answer.
    t.app.tick_second();
    t.app.write_state();
    t.key('y');

    assert!(!t.app.restore_pending);
    assert!(t.app.runner.timer.is_running);
    assert_eq!(remaining(&t), Duration::minutes(15));
    assert_eq!(t.app.current_task, "write docs");
    t.run_for(Duration::minutes(15));
    let work = t.work_sessions();
    assert_eq!(work.len(), 1);
    assert!(work[0].completed);
    assert_eq!(work[0].duration_secs, 25 * 60);
    assert_eq!(work[0].task.as_deref(), Some("write docs"));
}

#[test]
fn a_paused_session_restores_paused() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(5));
    t.press(KeyCode::Enter); // pause
    let mut t = quit_and_reopen(t, Duration::hours(2));
    t.key('y');
    assert!(t.app.runner.timer.is_paused);
    assert_eq!(remaining(&t), Duration::minutes(20));
    t.press(KeyCode::Enter); // resume
    t.run_for(Duration::minutes(20));
    assert_eq!(t.work_sessions().len(), 1);
}

#[test]
fn deep_focus_restores_its_mode_block_and_place() {
    let mut t = test_app(test_config());
    choose_deep_focus(&mut t, "120m");
    t.press(KeyCode::Enter);
    let block_id = t.app.current_block_id;
    assert!(block_id.is_some());
    // 25 focus + 5 break + 10 into the second focus segment.
    t.run_for(Duration::minutes(40));

    let mut t = quit_and_reopen(t, Duration::hours(3));
    t.key('y');
    assert_eq!(t.app.selected_mode, crate::session::Mode::Deep);
    assert_eq!(t.app.current_block_id, block_id);
    assert_eq!(t.app.runner.block.index, 2);
    assert_eq!(remaining(&t), Duration::minutes(15));
    t.run_for(Duration::minutes(15));
    let work = t.work_sessions();
    assert_eq!(work.len(), 2);
    assert_eq!(work[1].block_id, block_id);
    assert_eq!(work[1].mode.as_deref(), Some("deep"));
}

#[test]
fn n_at_the_restore_prompt_still_records_the_minutes_focused() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));
    let mut t = quit_and_reopen(t, Duration::hours(1));
    t.key('n');

    assert!(!t.app.restore_pending);
    assert!(!t.app.runner.timer.is_running);
    let work = t.work_sessions();
    assert_eq!(work.len(), 1);
    assert!(!work[0].completed);
    assert_eq!(work[0].focused_secs(), 10 * 60);
    assert_eq!(t.app.today_focus(), Duration::minutes(10));
}

#[test]
fn restore_is_not_offered_after_twelve_hours() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));
    let t = quit_and_reopen(t, Duration::hours(13));
    assert!(!t.app.restore_pending);
    // The ten minutes are still kept.
    let work = t.work_sessions();
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].focused_secs(), 10 * 60);
}

#[test]
fn reset_during_a_break_goes_to_a_clean_ready_focus() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(25)); // autopilot rolls into the break
    assert_eq!(t.app.runner.timer.phase, crate::timer::SessionPhase::ShortBreak);
    t.run_for(Duration::minutes(2));
    t.key('r');

    assert!(!t.app.runner.timer.is_running);
    assert_eq!(t.app.next_up(), "press enter to start a 25-minute focus");
    t.press(KeyCode::Enter);
    assert_eq!(remaining(&t), Duration::minutes(25));
    t.run_for(Duration::minutes(25));
    assert_eq!(
        t.app.runner.timer.phase,
        crate::timer::SessionPhase::ShortBreak,
        "the break after the next focus is not skipped"
    );
}

#[test]
fn reset_during_focus_keeps_the_minutes_focused() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));
    t.key('r');
    let work = t.work_sessions();
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].focused_secs(), 10 * 60);
    assert_eq!(t.app.today_focus(), Duration::minutes(10));
}

#[test]
fn reset_during_deep_focus_ends_the_block() {
    let mut t = test_app(test_config());
    choose_deep_focus(&mut t, "120m");
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(5));
    t.key('r');
    assert_eq!(t.app.selected_mode, crate::session::Mode::Quick);
    assert_eq!(t.app.current_block_id, None);
    let last = t.app.db_store.as_ref().unwrap().get_last_block().unwrap().unwrap();
    assert!(last.ended_at.is_some());
    assert_eq!(t.work_sessions()[0].focused_secs(), 5 * 60);
}

fn assert_ready_for_normal_focus(t: &mut TestApp) {
    assert_eq!(t.app.selected_mode, crate::session::Mode::Quick);
    assert_eq!(t.app.runner.timer.state, crate::timer::SessionState::Idle);
    assert_eq!(t.app.next_up(), "press enter to start a 25-minute focus");
    t.press(KeyCode::Enter);
    assert!(t.app.runner.timer.is_running);
    assert_eq!(t.app.runner.timer.phase, crate::timer::SessionPhase::Work);
    assert_eq!(remaining(t), Duration::minutes(25));
}

#[test]
fn when_deep_focus_ends_it_returns_to_ready_in_normal_mode() {
    let mut t = test_app(test_config());
    choose_deep_focus(&mut t, "30m");
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(30));
    t.press(KeyCode::Enter); // save an empty note
    t.press(KeyCode::Enter); // close the recap
    assert_eq!(t.app.input_mode, super::InputMode::None);
    assert_ready_for_normal_focus(&mut t);
}

#[test]
fn when_deep_focus_ends_without_a_note_prompt_it_also_returns_to_ready() {
    let mut t = test_app(Config { prompt_for_notes: false, ..test_config() });
    choose_deep_focus(&mut t, "30m");
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(30));
    t.press(KeyCode::Enter); // close the recap
    assert_ready_for_normal_focus(&mut t);
}

#[test]
fn the_d_menu_can_leave_deep_focus() {
    let mut t = test_app(test_config());
    choose_deep_focus(&mut t, "120m");
    assert_eq!(t.app.selected_mode, crate::session::Mode::Deep);
    t.key('d');
    t.key('6');
    t.press(KeyCode::Enter);
    assert_eq!(t.app.input_mode, super::InputMode::None);
    assert_ready_for_normal_focus(&mut t);
}

/// The computer sleeps: the wall clock jumps, but the monotonic clock the
/// main loop also keeps (which stops during suspend) does not.
fn sleep_for(t: &mut TestApp, d: Duration) {
    t.app.clock.advance(d);
    t.app.tick_second();
}

#[test]
fn laptop_sleep_is_never_counted_as_focus() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));
    sleep_for(&mut t, Duration::hours(2));

    assert!(t.app.runner.timer.is_paused, "paused for the sleep");
    // Within the few microseconds the test itself takes between ticks.
    assert!((remaining(&t) - Duration::minutes(15)).num_milliseconds().abs() < 1000);
    assert!(t.work_sessions().is_empty(), "the focus did not finish while asleep");
    assert_eq!(t.app.today_focus().num_seconds(), 10 * 60);
    assert_eq!(t.app.status_message, "Paused while your computer slept");

    t.press(KeyCode::Enter); // resume
    t.run_for(Duration::minutes(15));
    let work = t.work_sessions();
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].duration_secs, 25 * 60);
}

#[test]
fn with_pause_on_suspend_off_sleep_still_runs_the_clock() {
    let mut t = test_app(Config { pause_on_suspend: false, ..test_config() });
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));
    sleep_for(&mut t, Duration::hours(2));
    assert!(!t.app.runner.timer.is_paused);
    assert_eq!(t.work_sessions().len(), 1);
}

/// Waits up to two seconds for the hook commands to write `file`.
fn hook_log(file: &std::path::Path, lines: usize) -> Vec<String> {
    for _ in 0..40 {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if text.lines().count() >= lines {
            return text.lines().map(str::to_string).collect();
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::fs::read_to_string(file).unwrap_or_default().lines().map(str::to_string).collect()
}

fn hook_config(file: &std::path::Path) -> Config {
    let cmd = |name: &str| Some(format!("echo {} >> '{}'", name, file.display()));
    Config {
        on_work_start: cmd("work_start"),
        on_work_end: cmd("work_end"),
        on_break_start: cmd("break_start"),
        on_break_end: cmd("break_end"),
        ..test_config()
    }
}

#[test]
fn end_hooks_run_when_focus_and_breaks_finish_or_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("hooks.log");
    let mut t = test_app(hook_config(&log));
    t.press(KeyCode::Enter);
    assert_eq!(hook_log(&log, 1), ["work_start"]);
    t.run_for(Duration::minutes(25));
    assert_eq!(hook_log(&log, 3), ["work_start", "work_end", "break_start"]);
    t.key('n'); // skip the break
    assert_eq!(
        hook_log(&log, 5),
        ["work_start", "work_end", "break_start", "break_end", "work_start"]
    );
    t.key('r'); // reset runs no hook
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(hook_log(&log, 6).len(), 5);
}

#[test]
fn the_end_of_deep_focus_runs_the_work_end_hook_only() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("hooks.log");
    let mut t = test_app(hook_config(&log));
    choose_deep_focus(&mut t, "30m");
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(30));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(hook_log(&log, 3), ["work_start", "work_end"]);
}

#[test]
fn the_deep_focus_recap_shows_real_numbers() {
    let mut t = test_app(test_config());
    // 60 minutes: 25 focus, 5 break, 30 focus.
    choose_deep_focus(&mut t, "60m");
    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(10));
    t.press(KeyCode::Enter); // pause
    t.run_for(Duration::minutes(1));
    t.press(KeyCode::Enter); // resume
    t.run_for(Duration::minutes(50));

    let recap = t.app.recap_info.clone().expect("recap ready");
    assert!(recap.is_deep);
    assert_eq!(recap.total_focused, Duration::minutes(55));
    assert_eq!(recap.segments, 2);
    assert_eq!(recap.breaks, 1);
    assert_eq!(recap.pauses, 1);
}

#[test]
fn the_normal_focus_recap_counts_the_cycle() {
    let cfg = Config { autopilot: false, sessions_before_long_break: 2, ..test_config() };
    let mut t = test_app(cfg);
    for _ in 0..2 {
        t.press(KeyCode::Enter); // focus
        t.run_for(Duration::minutes(25));
        t.press(KeyCode::Enter); // break
        t.run_for(Duration::minutes(15));
    }
    assert_eq!(t.app.input_mode, super::InputMode::RecapScreen);
    let recap = t.app.recap_info.clone().unwrap();
    assert!(!recap.is_deep);
    assert_eq!(recap.total_focused, Duration::minutes(50));
    assert_eq!(recap.segments, 2);
    assert_eq!(recap.breaks, 2);
    assert_eq!(recap.pauses, 0);
}

#[test]
fn a_new_project_typed_with_p_is_created_and_used() {
    let mut t = test_app(test_config());
    t.key('p');
    t.type_text("Rust CLI");
    t.press(KeyCode::Enter);

    let store = t.app.db_store.as_ref().unwrap();
    let project = store.get_project_by_name("Rust CLI").unwrap().expect("project created");
    assert_eq!(t.app.current_project_id, Some(project.id));

    t.press(KeyCode::Enter);
    t.run_for(Duration::minutes(25));
    assert_eq!(t.work_sessions()[0].project_name.as_deref(), Some("Rust CLI"));
}

#[test]
fn a_project_given_on_the_command_line_is_created_once() {
    let mut t = test_app(test_config());
    // `--project` and `pomogo start <name>` both end up here.
    t.app.set_project_by_name("Thesis");
    let first = t.app.current_project_id;
    assert!(first.is_some());
    t.app.set_project_by_name("Thesis");
    assert_eq!(t.app.current_project_id, first);
    let all = t.app.db_store.as_ref().unwrap().get_projects().unwrap();
    assert_eq!(all.iter().filter(|p| p.name == "Thesis").count(), 1);
}

#[test]
fn clearing_the_project_name_clears_the_project() {
    let mut t = test_app(test_config());
    t.app.set_project_by_name("Thesis");
    t.key('p');
    t.press(KeyCode::Backspace);
    for _ in 0.."Thesis".len() {
        t.press(KeyCode::Backspace);
    }
    t.press(KeyCode::Enter);
    assert_eq!(t.app.current_project_id, None);
    assert_eq!(t.app.current_project_name, "");
}

#[test]
fn the_stats_screen_reads_the_database_on_open_and_after_a_change_only() {
    let mut t = test_app(test_config());
    t.press(KeyCode::Enter); // start a focus
    t.press(KeyCode::Tab); // open stats
    let loads = t.app.stats_loads;
    for _ in 0..20 {
        let _ = t.app.compose_frame();
    }
    t.run_for(Duration::minutes(1));
    assert_eq!(t.app.stats_loads, loads, "redraws and ticks reuse the loaded stats");

    t.run_for(Duration::minutes(24)); // the focus is saved
    assert_eq!(t.app.stats_loads, loads + 1, "reloaded once after the change");
    let _ = t.app.compose_frame();
    assert_eq!(t.app.stats_loads, loads + 1);
}

#[test]
fn the_screen_is_redrawn_only_when_something_changed() {
    let mut t = test_app(test_config());
    let _ = t.app.compose_frame();
    assert!(!t.app.needs_redraw, "nothing changed since the last frame");
    t.app.tick_second();
    assert!(t.app.needs_redraw, "the clock moved");
    let _ = t.app.compose_frame();
    t.key('?');
    assert!(t.app.needs_redraw, "a key was pressed");
}
