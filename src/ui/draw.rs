// Drawing: turns the app state into the text of a frame.

use super::*;

impl App {
    pub(super) fn hints(&self) -> String {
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

    pub(super) fn next_up(&self) -> String {
        let timer = &self.runner.timer;
        if !timer.is_running {
            let mins = self.runner.block.current_segment.duration.num_minutes();
            return format!("press enter to start a {}-minute focus", mins);
        }
        let left = fmt_hm(timer.remaining_time + Duration::seconds(59));
        let mut parts = vec![match self.runner.phase() {
            SessionPhase::Work => format!("break in {}", left),
            _ if self.runner.block.auto_advance => format!("focus resumes in {}", left),
            _ => format!("break ends in {}", left),
        }];
        if self.runner.phase() == SessionPhase::Work {
            if let Some((n, due)) = self.wellness.next_due() {
                if due < timer.remaining_time {
                    parts.push(format!("{} in {}", n.as_str(), fmt_hm(due + Duration::seconds(59))));
                }
            }
        }
        parts.join("  ·  ")
    }

    pub(super) fn update_terminal_title(&self) {
        if !self.cfg.terminal_title_enabled {
            return;
        }
        let mins = self.runner.timer.remaining_time.num_minutes();
        let secs = self.runner.timer.remaining_time.num_seconds() % 60;
        let icon = match self.runner.phase() {
            SessionPhase::Work => "🍅",
            _ => "☕",
        };
        let title = format!("{} {:02}:{:02} - PomoGo", icon, mins, secs);
        print!("\x1b]0;{}\x07", title);
        let _ = stdout().flush();
    }

    pub(super) fn render_frame(&mut self, out: &mut std::io::Stdout) -> Result<(), std::io::Error> {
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

    pub(super) fn write_frame(&self, out: &mut std::io::Stdout, rendered: &str) -> Result<(), std::io::Error> {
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

    pub(super) fn render_timer_layout(&self, frame: &Frame) -> String {
        let (resolved_name, layout_fn) = resolve_layout(&self.current_layout_name, frame.width, frame.height);

        let total_block = if self.runner.block.mode == Mode::Deep {
            self.runner.block.planned_total
        } else {
            self.runner.block.current_segment.duration
        };

        // Before the first start the timer holds no time yet; show the
        // segment that is about to run instead of 00:00.
        let idle = self.runner.state() == SessionState::Idle;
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
            phase_kind: self.runner.phase(),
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
                self.runner.phase() == SessionPhase::LongBreak,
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
}
