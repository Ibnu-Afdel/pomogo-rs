// Actions: what the TUI does to the timer, the database, the state file
// and config.toml when a key is pressed or a segment ends.

use super::*;

impl App {
    pub(super) fn restore_durations(&self) -> RestoreDurations {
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
    pub(super) fn restore_saved_session(&mut self) {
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
    pub(super) fn discard_saved_session(&mut self) {
        self.restore_pending = false;
        self.record_saved_focus();
        self.refresh_today();
        self.write_state();
    }

    /// A session left by a PomoGo that quit too long ago to restore still
    /// keeps the minutes it focused.
    pub(super) fn keep_focus_from_an_old_session(&mut self) {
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
    pub(super) fn record_saved_focus(&mut self) {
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
    pub(super) fn pause_for_sleep(&mut self, prev_wall: DateTime<Utc>, now: DateTime<Utc>, mono: Duration) {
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
    pub(super) fn segment_spent(&self) -> Duration {
        let timer = &self.runner.timer;
        let left = match timer.ends_at {
            Some(ends) if !timer.is_paused => ends - self.clock.now(),
            _ => timer.remaining_time,
        };
        (self.runner.block.current_segment.duration - left).max(Duration::zero())
    }

    /// A fresh normal (quick) focus cycle that keeps the count of focus
    /// segments, so long breaks still come at the right time.
    pub(super) fn new_quick_runner(&self, session_count: usize) -> Runner {
        let mut block = Block::new_quick(
            self.cfg.quick_focus_work_duration_as_duration(),
            self.cfg.quick_focus_short_break_duration_as_duration(),
            self.cfg.quick_focus_long_break_duration_as_duration(),
            self.cfg.quick_focus_sessions_before_long_break(),
            self.cfg.quick_focus_auto_advance(),
        );
        block.session_count = session_count;
        Runner::new(block)
    }

    /// `r`: back to a clean READY focus. Minutes already focused are saved
    /// as a skipped focus session; a deep focus block ends.
    pub(super) fn reset_to_ready(&mut self) {
        let timer = &self.runner.timer;
        if timer.is_running && self.runner.phase() == SessionPhase::Work {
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

    pub(super) fn configure_deep_focus(&mut self, total: Duration) {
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

    pub(super) fn daily_goal(&self) -> Duration {
        Duration::minutes(self.cfg.daily_goal_minutes as i64)
    }

    /// Focus time today, including the part of the running focus segment
    /// that has already elapsed.
    pub(super) fn today_focus(&self) -> Duration {
        let timer = &self.runner.timer;
        let running = if timer.is_running && self.runner.phase() == SessionPhase::Work {
            (self.runner.block.current_segment.duration - timer.remaining_time).max(Duration::zero())
        } else {
            Duration::zero()
        };
        self.today_focus_done + running
    }

    /// Reloads today's totals from the database.
    pub(super) fn refresh_today(&mut self) {
        let Some(store) = &self.db_store else { return };
        let now = self.clock.now();
        let sessions = store.get_sessions(now - Duration::days(400), now + Duration::days(1)).unwrap_or_default();
        let stats = calculate_stats(&sessions, Local::now(), None);
        self.today_focus_done = Duration::seconds(stats.today_focus_secs);
        self.streak_days = stats.current_streak;
        self.water_today = store.count_wellness_since("water", local_midnight_utc()).unwrap_or(0);
    }

    pub(super) fn show_nudge(&mut self, nudge: Nudge) {
        self.nudge = Some((nudge, Instant::now()));
        self.notifier.notify_custom(nudge.title(), nudge.message(), Urgency::Low);
    }

    pub(super) fn check_daily_goal(&mut self) {
        let goal = self.daily_goal();
        if self.goal_reached_notified || goal == Duration::zero() || self.today_focus() < goal {
            return;
        }
        self.goal_reached_notified = true;
        let msg = format!("{} of focus today. Anything more is a bonus.", fmt_hm(goal));
        self.notifier.notify_custom("Daily goal reached", &msg, Urgency::Normal);
        self.set_status("Daily goal reached. Anything more is a bonus.");
    }

    pub(super) fn begin_break(&mut self) {
        self.break_count += 1;
        self.wellness.break_started();
        if matches!(self.nudge, Some((Nudge::Eyes | Nudge::Stretch, _))) {
            self.nudge = None;
        }
    }

    pub(super) fn log_water(&mut self) {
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

    /// Reloads the palette when the Omarchy theme changes underneath us.
    pub(super) fn follow_omarchy_theme(&mut self) {
        if self.current_theme_name != "omarchy" {
            return;
        }
        let mtime = omarchy_colors_mtime();
        if mtime != self.omarchy_palette_mtime {
            self.omarchy_palette_mtime = mtime;
            self.theme = theme::get("omarchy");
        }
    }

    pub(super) fn cycle_theme(&mut self) {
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

    pub(super) fn cycle_layout(&mut self) {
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

    pub(super) fn cycle_effects(&mut self) {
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
    pub(super) fn save_look(&mut self, label: &str, key: &str, value: &str) {
        match save_string_setting(key, value) {
            Ok(()) => self.set_status(&format!("{}: {}", label, value)),
            Err(e) => self.set_status(&format!("{}: {} (not saved: {})", label, value, e)),
        }
    }

    pub(super) fn cycle_verb(&mut self) {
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

    pub(super) fn set_status(&mut self, msg: &str) {
        self.needs_redraw = true;
        self.status_message = msg.to_string();
        self.status_clear_at = Some(Instant::now() + StdDuration::from_secs(2));
    }

    pub(super) fn copy_stats_to_clipboard(&mut self) {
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

    pub(super) fn load_task_suggestions(&mut self) {
        self.suggestions.clear();
        if let Some(store) = &self.db_store {
            if let Ok(tasks) = store.get_unique_tasks(self.current_project_id) {
                self.suggestions = tasks;
            }
        }
        self.filtered_suggestions = self.suggestions.clone();
        self.suggestion_index = -1;
    }

    pub(super) fn load_project_suggestions(&mut self) {
        self.suggestions.clear();
        if let Some(store) = &self.db_store {
            if let Ok(projects) = store.get_projects() {
                self.suggestions = projects.into_iter().filter(|p| !p.archived).map(|p| p.name).collect();
            }
        }
        self.filtered_suggestions = self.suggestions.clone();
        self.suggestion_index = -1;
    }

    pub(super) fn filter_suggestions(&mut self) {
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

    pub(super) fn load_stats(&mut self) {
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
    pub(super) fn stats_changed(&mut self) {
        self.stats_view = None;
        if self.show_stats {
            self.load_stats();
        }
        self.needs_redraw = true;
    }

    pub(super) fn record_session(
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

    pub(super) fn finish_block(&mut self, completed: bool) {
        if self.runner.block.mode == Mode::Deep {
            if let (Some(id), Some(store)) = (self.current_block_id, &self.db_store) {
                let _ = store.finish_block(id, completed, self.clock.now());
            }
        }
    }

    /// A deep focus block is over (finished or its last segment skipped):
    /// close it, ask for a note or show the recap, and go back to READY in
    /// normal mode so Enter starts an ordinary focus.
    pub(super) fn end_deep_block(&mut self, completed: bool) {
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
    pub(super) fn leave_deep_focus(&mut self) {
        self.runner = self.new_quick_runner(0);
        self.selected_mode = Mode::Quick;
        self.current_block_id = None;
        self.write_state();
    }

    pub(super) fn show_recap_screen(&mut self) {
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

    pub(super) fn write_state(&self) {
        // Until the restore question is answered, the file still holds the
        // session to restore; writing now would replace it with this idle one.
        if self.restore_pending {
            return;
        }
        if let Some(mgr) = &self.state_manager {
            let _ = mgr.write(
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

    pub(super) fn persist_on_quit(&self) {
        self.write_state();
    }

    /// Runs the user's hooks for a change of segment: the end hook of the
    /// segment that `ended`, then the start hook of the one that `started`.
    /// They run in that order on a background thread, so a slow hook never
    /// holds up the timer. Reset and quit run no hooks.
    pub(super) fn run_hooks(&self, ended: Option<SessionPhase>, started: Option<SessionPhase>) {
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
    pub(super) fn running_phase(&self) -> Option<SessionPhase> {
        self.runner.timer.is_running.then_some(self.runner.phase())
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
