// Key handling: what each key does on each screen of the TUI.

use super::*;

impl App {
    pub(super) fn handle_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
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

    pub(super) fn handle_main_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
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
                    if self.runner.state() == SessionState::Idle {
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
                        self.run_hooks(None, Some(self.runner.phase()));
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
                    let prev_phase = self.runner.phase();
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
                    if evt.event_type != RunnerEventType::BlockEnded && self.runner.phase() != SessionPhase::Work {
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
    pub(super) fn picker_rows(&self) -> usize {
        if self.selected_mode == Mode::Deep { 6 } else { 5 }
    }

    pub(super) fn handle_duration_picker_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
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

    pub(super) fn handle_custom_duration_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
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

    pub(super) fn handle_sound_picker_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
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

    pub(super) fn handle_text_input_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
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

    pub(super) fn handle_restore_key(&mut self, key: KeyEvent) -> Result<bool, Box<dyn std::error::Error>> {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => self.restore_saved_session(),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => self.discard_saved_session(),
            KeyCode::Char('q') => return Ok(true),
            _ => {}
        }
        Ok(false)
    }
}
