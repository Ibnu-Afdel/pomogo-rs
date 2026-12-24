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
