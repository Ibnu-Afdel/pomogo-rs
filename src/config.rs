// TOML-based configuration for PomoGo.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use chrono::Duration;
use serde::{Deserialize, Serialize};

use crate::render::LAYOUT_NAMES;
use crate::wellness::WellnessConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    // Durations (in minutes)
    #[serde(default = "default_work_duration")]
    pub work_duration: usize,
    #[serde(default = "default_short_break_duration")]
    pub short_break_duration: usize,
    #[serde(default = "default_long_break_duration")]
    pub long_break_duration: usize,
    #[serde(default = "default_sessions_before_long_break")]
    pub sessions_before_long_break: usize,

    // Display
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_layout")]
    pub layout: String,
    #[serde(default = "default_effects")]
    pub effects: String,

    // Notifications
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_sound_start")]
    pub sound_start_event: String,
    #[serde(default = "default_sound_end")]
    pub sound_end_event: String,

    /// Roll from focus into breaks and back without waiting for a key.
    #[serde(default = "default_true")]
    pub autopilot: bool,

    /// Focus minutes to aim for each day; 0 hides the goal.
    #[serde(default = "default_daily_goal")]
    pub daily_goal_minutes: u32,

    /// Eyes, water and stretch reminders while focusing.
    #[serde(default)]
    pub wellness: WellnessConfig,

    // Notes
    #[serde(default = "default_true")]
    pub prompt_for_notes: bool,

    // Lock & Suspend
    #[serde(default = "default_true")]
    pub pause_on_lock: bool,
    #[serde(default = "default_true")]
    pub pause_on_suspend: bool,
    #[serde(default = "default_true")]
    pub terminal_title_enabled: bool,
    #[serde(default = "default_true")]
    pub show_git: bool,
    #[serde(default = "default_false")]
    pub show_tmux: bool,

    // Profiles
    #[serde(default)]
    pub profiles: HashMap<String, Profile>,

    // Mode configurations
    #[serde(default)]
    pub quick_focus: QuickFocusConfig,
    #[serde(default)]
    pub deep_focus: DeepFocusConfig,

    // Hooks
    #[serde(default)]
    pub on_work_start: Option<String>,
    #[serde(default)]
    pub on_work_end: Option<String>,
    #[serde(default)]
    pub on_break_start: Option<String>,
    #[serde(default)]
    pub on_break_end: Option<String>,
}

fn default_work_duration() -> usize { 25 }
fn default_short_break_duration() -> usize { 5 }
fn default_long_break_duration() -> usize { 15 }
fn default_sessions_before_long_break() -> usize { 4 }
fn default_theme() -> String { "auto".to_string() }
fn default_layout() -> String { "focus".to_string() }
fn default_daily_goal() -> u32 { 240 }
fn default_effects() -> String { "none".to_string() }
fn default_sound_start() -> String { "message-new-instant".to_string() }
fn default_sound_end() -> String { "complete".to_string() }
fn default_true() -> bool { true }
fn default_false() -> bool { false }

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuickFocusConfig {
    pub work_duration: Option<usize>,
    pub short_break_duration: Option<usize>,
    pub long_break_duration: Option<usize>,
    pub sessions_before_long_break: Option<usize>,
    pub auto_advance: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeepFocusConfig {
    pub work_duration: Option<usize>,
    pub short_break_duration: Option<usize>,
    pub long_break_duration: Option<usize>,
    pub sessions_before_long_break: Option<usize>,
    pub default_duration: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Profile {
    pub work_duration: Option<usize>,
    pub short_break_duration: Option<usize>,
    pub long_break_duration: Option<usize>,
    pub sessions_before_long_break: Option<usize>,
    pub theme: Option<String>,
    pub layout: Option<String>,
    pub project: Option<String>,
    pub sound_event: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            work_duration: 25,
            short_break_duration: 5,
            long_break_duration: 15,
            sessions_before_long_break: 4,
            theme: default_theme(),
            layout: default_layout(),
            effects: "none".to_string(),
            notifications_enabled: true,
            sound_enabled: true,
            sound_start_event: "message-new-instant".to_string(),
            sound_end_event: "complete".to_string(),
            autopilot: true,
            daily_goal_minutes: default_daily_goal(),
            wellness: WellnessConfig::default(),
            prompt_for_notes: true,
            pause_on_lock: true,
            pause_on_suspend: true,
            terminal_title_enabled: true,
            show_git: true,
            show_tmux: false,
            profiles: HashMap::new(),
            quick_focus: QuickFocusConfig::default(),
            deep_focus: DeepFocusConfig::default(),
            on_work_start: None,
            on_work_end: None,
            on_break_start: None,
            on_break_end: None,
        }
    }
}

/// Top-level settings that `pomogo setup` before 4.1 wrote below the
/// `[wellness]` header, where TOML files them under that table.
const MISPLACED_UNDER_WELLNESS: &[&str] = &[
    "theme",
    "layout",
    "effects",
    "notifications_enabled",
    "sound_enabled",
    "sound_start_event",
    "sound_end_event",
    "prompt_for_notes",
    "pause_on_lock",
    "pause_on_suspend",
    "terminal_title_enabled",
    "show_git",
    "show_tmux",
    "on_work_start",
    "on_work_end",
    "on_break_start",
    "on_break_end",
];

/// Moves top-level settings found inside `[wellness]` up to the top level.
/// A setting that is also given at the top level keeps the top-level value.
fn lift_misplaced_wellness_keys(table: &mut toml::Table) {
    let Some(toml::Value::Table(wellness)) = table.get_mut("wellness") else {
        return;
    };
    let moved: Vec<(String, toml::Value)> = MISPLACED_UNDER_WELLNESS
        .iter()
        .filter_map(|key| wellness.remove(*key).map(|v| (key.to_string(), v)))
        .collect();
    for (key, value) in moved {
        table.entry(key).or_insert(value);
    }
}

const TOP_LEVEL_KEYS: &[&str] = &[
    "work_duration",
    "short_break_duration",
    "long_break_duration",
    "sessions_before_long_break",
    "theme",
    "layout",
    "effects",
    "notifications_enabled",
    "sound_enabled",
    "sound_start_event",
    "sound_end_event",
    "autopilot",
    "daily_goal_minutes",
    "wellness",
    "prompt_for_notes",
    "pause_on_lock",
    "pause_on_suspend",
    "terminal_title_enabled",
    "show_git",
    "show_tmux",
    "profiles",
    "quick_focus",
    "deep_focus",
    "on_work_start",
    "on_work_end",
    "on_break_start",
    "on_break_end",
];
const WELLNESS_KEYS: &[&str] = &["eyes_minutes", "water_minutes", "stretch_minutes"];
const QUICK_FOCUS_KEYS: &[&str] = &[
    "work_duration",
    "short_break_duration",
    "long_break_duration",
    "sessions_before_long_break",
    "auto_advance",
];
const DEEP_FOCUS_KEYS: &[&str] = &[
    "work_duration",
    "short_break_duration",
    "long_break_duration",
    "sessions_before_long_break",
    "default_duration",
];
const PROFILE_KEYS: &[&str] = &[
    "work_duration",
    "short_break_duration",
    "long_break_duration",
    "sessions_before_long_break",
    "theme",
    "layout",
    "project",
    "sound_event",
];

/// One warning per setting name PomoGo doesn't know, in file order.
fn unknown_settings(table: &toml::Table, content: &str) -> Vec<String> {
    let mut found = Vec::new();
    collect_unknown(table, TOP_LEVEL_KEYS, "", &mut found);
    for (name, known) in [
        ("wellness", WELLNESS_KEYS),
        ("quick_focus", QUICK_FOCUS_KEYS),
        ("deep_focus", DEEP_FOCUS_KEYS),
    ] {
        if let Some(toml::Value::Table(t)) = table.get(name) {
            collect_unknown(t, known, name, &mut found);
        }
    }
    if let Some(toml::Value::Table(profiles)) = table.get("profiles") {
        for (name, p) in profiles {
            if let toml::Value::Table(t) = p {
                collect_unknown(t, PROFILE_KEYS, &format!("profiles.{}", name), &mut found);
            }
        }
    }

    let mut warnings: Vec<(usize, String)> = found
        .into_iter()
        .map(|(table_name, key, known)| {
            let line = line_of_key(content, &table_name, &key);
            let full = if table_name.is_empty() { key.clone() } else { format!("{}.{}", table_name, key) };
            let mut msg = format!("unknown setting `{}`", full);
            if let Some(l) = line {
                msg.push_str(&format!(" on line {}", l));
            }
            msg.push_str(" is ignored");
            if let Some(near) = closest(&key, known) {
                msg.push_str(&format!(" (did you mean `{}`?)", near));
            }
            (line.unwrap_or(usize::MAX), msg)
        })
        .collect();
    warnings.sort();
    warnings.into_iter().map(|(_, m)| m).collect()
}

fn collect_unknown(
    table: &toml::Table,
    known: &'static [&'static str],
    table_name: &str,
    out: &mut Vec<(String, String, &'static [&'static str])>,
) {
    for key in table.keys() {
        if !known.contains(&key.as_str()) {
            out.push((table_name.to_string(), key.clone(), known));
        }
    }
}

/// 1-based line where `key` is set inside `[table_name]` ("" = top level).
fn line_of_key(content: &str, table_name: &str, key: &str) -> Option<usize> {
    let mut current = String::new();
    for (i, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if let Some(header) = line.strip_prefix('[') {
            current = header.trim_start_matches('[').split(']').next().unwrap_or("").trim().to_string();
            continue;
        }
        if current != table_name {
            continue;
        }
        if let Some(rest) = line.strip_prefix(key) {
            if rest.trim_start().starts_with('=') {
                return Some(i + 1);
            }
        }
    }
    None
}

/// The known name closest to a typo, if it is only a letter or two away.
fn closest(key: &str, known: &[&'static str]) -> Option<&'static str> {
    known
        .iter()
        .map(|k| (edit_distance(key, k), *k))
        .filter(|(d, _)| *d <= 2)
        .min()
        .map(|(_, k)| k)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == *cb { 0 } else { 1 };
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Sets a string setting in config.toml text and keeps everything else,
/// comments included. A setting an old config has under `[wellness]` by
/// mistake is updated where it is, so the file keeps a single value.
pub fn set_string_setting(content: &str, key: &str, value: &str) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = content.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    let in_root = doc.get(key).is_some_and(|item| item.is_value());
    let in_wellness = !in_root
        && MISPLACED_UNDER_WELLNESS.contains(&key)
        && doc
            .get("wellness")
            .and_then(|w| w.as_table())
            .is_some_and(|w| w.contains_key(key));
    let table = if in_wellness {
        doc["wellness"].as_table_mut().expect("checked above")
    } else {
        doc.as_table_mut()
    };
    match table.get_mut(key).and_then(|item| item.as_value_mut()) {
        Some(existing) => {
            // Keep any comment written after the value on the same line.
            let decor = existing.decor().clone();
            *existing = toml_edit::Value::from(value);
            *existing.decor_mut() = decor;
        }
        None => {
            table.insert(key, toml_edit::value(value));
        }
    }
    Ok(doc.to_string())
}

/// Saves a setting changed in the TUI (theme, layout, effects, sounds) to
/// config.toml. With no config file yet, writes the default one first.
pub fn save_string_setting(key: &str, value: &str) -> Result<(), String> {
    let path = config_file_path();
    let content = if path.exists() {
        fs::read_to_string(&path).map_err(|e| format!("failed to read {}: {}", path.display(), e))?
    } else {
        config_toml(&SetupChoices::default())
    };
    let updated = set_string_setting(&content, key, value)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Write next to the file and rename, so a crash never leaves half a file.
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, updated).map_err(|e| format!("failed to write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, &path).map_err(|e| format!("failed to save {}: {}", path.display(), e))
}

pub fn xdg_config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("pomogo");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config").join("pomogo")
}

pub fn config_file_path() -> PathBuf {
    xdg_config_dir().join("config.toml")
}

pub fn xdg_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_DATA_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("pomogo");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".local").join("share").join("pomogo")
}

pub fn db_file_path() -> PathBuf {
    xdg_data_dir().join("pomogo.db")
}

impl Config {
    pub fn load() -> Result<Self, String> {
        Self::load_with_warnings().map(|(cfg, _)| cfg)
    }

    /// Parses config.toml text. Settings that older versions of `pomogo
    /// setup` wrote under `[wellness]` by mistake are read as top-level
    /// settings; the file itself is left as it is.
    pub fn from_toml(content: &str) -> Result<Self, String> {
        Self::from_toml_with_warnings(content).map(|(cfg, _)| cfg)
    }

    /// Like [`Config::from_toml`], and also returns one warning for each
    /// setting PomoGo doesn't know (usually a typo), which is ignored.
    pub fn from_toml_with_warnings(content: &str) -> Result<(Self, Vec<String>), String> {
        let mut table: toml::Table = toml::from_str(content).map_err(|e| e.to_string())?;
        lift_misplaced_wellness_keys(&mut table);
        let warnings = unknown_settings(&table, content);
        let cfg: Config = match toml::Value::Table(table).try_into() {
            Ok(cfg) => cfg,
            // Parse the text again for an error that points at the line.
            Err(e) => match toml::from_str::<Config>(content) {
                Err(with_line) => return Err(with_line.to_string()),
                Ok(_) => return Err(e.to_string()),
            },
        };
        cfg.validate()?;
        Ok((cfg, warnings))
    }

    /// Reads config.toml if it exists. A missing file gives the defaults; a
    /// file with a mistake is an error, never a silent reset to defaults.
    pub fn load_with_warnings() -> Result<(Self, Vec<String>), String> {
        let path = config_file_path();
        if !path.exists() {
            return Ok((Self::default(), Vec::new()));
        }
        let content = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read config file {}: {}", path.display(), e))?;
        Self::from_toml_with_warnings(&content)
    }

    /// For commands that must keep working (stats, bars): the config, or the
    /// defaults with a warning on stderr that says why.
    pub fn load_or_warn() -> Self {
        match Self::load_with_warnings() {
            Ok((cfg, warnings)) => {
                for w in warnings {
                    eprintln!("pomogo: {}", w);
                }
                cfg
            }
            Err(e) => {
                eprintln!(
                    "pomogo: {} has a mistake, so defaults are used for now:\n{}",
                    config_file_path().display(),
                    e.trim_end()
                );
                Self::default()
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.work_duration == 0 {
            return Err("work_duration must be positive".to_string());
        }
        if self.short_break_duration == 0 {
            return Err("short_break_duration must be positive".to_string());
        }
        if self.long_break_duration == 0 {
            return Err("long_break_duration must be positive".to_string());
        }
        if self.sessions_before_long_break == 0 {
            return Err("sessions_before_long_break must be positive".to_string());
        }
        if self.theme.is_empty() {
            return Err("theme must be set".to_string());
        }

        if !LAYOUT_NAMES.contains(&self.layout.as_str())
            && !["random", "daily", ""].contains(&self.layout.as_str())
        {
            return Err(format!("unknown layout: {:?}", self.layout));
        }

        let valid_effects = ["none", "stars", "snow", "rain", "embers", "scanline", "random", ""];
        if !valid_effects.contains(&self.effects.as_str()) {
            return Err(format!("unknown effects: {:?}", self.effects));
        }

        Ok(())
    }

    pub fn work_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.work_duration as i64)
    }

    pub fn short_break_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.short_break_duration as i64)
    }

    pub fn long_break_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.long_break_duration as i64)
    }

    // Quick focus helpers
    pub fn quick_focus_work_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.quick_focus.work_duration.unwrap_or(self.work_duration) as i64)
    }

    pub fn quick_focus_short_break_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.quick_focus.short_break_duration.unwrap_or(self.short_break_duration) as i64)
    }

    pub fn quick_focus_long_break_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.quick_focus.long_break_duration.unwrap_or(self.long_break_duration) as i64)
    }

    pub fn quick_focus_sessions_before_long_break(&self) -> usize {
        self.quick_focus.sessions_before_long_break.unwrap_or(self.sessions_before_long_break)
    }

    pub fn quick_focus_auto_advance(&self) -> bool {
        self.quick_focus.auto_advance.unwrap_or(self.autopilot)
    }

    // Deep focus helpers
    pub fn deep_focus_work_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.deep_focus.work_duration.unwrap_or(self.work_duration) as i64)
    }

    pub fn deep_focus_short_break_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.deep_focus.short_break_duration.unwrap_or(self.short_break_duration) as i64)
    }

    pub fn deep_focus_long_break_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.deep_focus.long_break_duration.unwrap_or(self.long_break_duration) as i64)
    }

    pub fn deep_focus_sessions_before_long_break(&self) -> usize {
        self.deep_focus.sessions_before_long_break.unwrap_or(self.sessions_before_long_break)
    }

    pub fn deep_focus_default_duration_as_duration(&self) -> Duration {
        Duration::minutes(self.deep_focus.default_duration.unwrap_or(120) as i64)
    }

    pub fn resolve_profile(&self, name: &str) -> (Config, String, String) {
        let mut cfg = self.clone();
        let mut project = String::new();
        let mut sound_event = String::new();

        if let Some(prof) = self.profiles.get(name) {
            if let Some(w) = prof.work_duration {
                cfg.work_duration = w;
            }
            if let Some(s) = prof.short_break_duration {
                cfg.short_break_duration = s;
            }
            if let Some(l) = prof.long_break_duration {
                cfg.long_break_duration = l;
            }
            if let Some(n) = prof.sessions_before_long_break {
                cfg.sessions_before_long_break = n;
            }
            if let Some(th) = &prof.theme {
                cfg.theme = th.clone();
            }
            if let Some(ly) = &prof.layout {
                cfg.layout = ly.clone();
            }
            if let Some(p) = &prof.project {
                project = p.clone();
            }
            if let Some(se) = &prof.sound_event {
                sound_event = se.clone();
            }
        }

        (cfg, project, sound_event)
    }

    pub fn write_default(force: bool) -> Result<PathBuf, String> {
        write_config(&SetupChoices::default(), force)
    }
}

/// The handful of choices `pomogo setup` asks about; everything else in the
/// generated config keeps its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupChoices {
    pub work: usize,
    pub short_break: usize,
    pub long_break: usize,
    pub long_break_every: usize,
    pub daily_goal_minutes: u32,
    pub autopilot: bool,
    pub reminders: bool,
    pub notifications: bool,
}

impl Default for SetupChoices {
    fn default() -> Self {
        Self {
            work: 25,
            short_break: 5,
            long_break: 15,
            long_break_every: 4,
            daily_goal_minutes: default_daily_goal(),
            autopilot: true,
            reminders: true,
            notifications: true,
        }
    }
}

/// Renders a commented config.toml for the given choices.
pub fn config_toml(c: &SetupChoices) -> String {
    let wellness = if c.reminders { WellnessConfig::default() } else { WellnessConfig::off() };
    format!(
        r#"# PomoGo configuration (~/.config/pomogo/config.toml)
# Re-run `pomogo setup` any time to answer the questions again.

# Focus rhythm, in minutes.
work_duration = {work}
short_break_duration = {short}
long_break_duration = {long}
sessions_before_long_break = {every}

# Roll from focus into breaks and back without waiting for a key.
autopilot = {autopilot}

# Focus time to aim for each day, in minutes (0 hides the goal).
daily_goal_minutes = {goal}

notifications_enabled = {notify}
sound_enabled = {notify}
pause_on_lock = true

# Ask for a note when a deep focus block ends.
prompt_for_notes = true

# --- Optional ----------------------------------------------------------------
# Looks: theme "auto" follows your Omarchy theme (tokyo-night elsewhere).
# Run `pomogo themes` for all themes. Layouts: focus, classic, minimal,
# centered, compact, retro, dashboard, monolith, tinybar, terminal-rice,
# focus-stack, command-center.
# theme = "auto"
# layout = "focus"
# effects = "none"      # stars, snow, rain, embers, scanline

# Commands to run when focus or a break starts or ends.
# on_work_start = "makoctl mode -a do-not-disturb"
# on_work_end = "notify-send 'Focus done'"
# on_break_start = "makoctl mode -r do-not-disturb"
# on_break_end = "notify-send 'Back to work'"

# Settings above this line must stay above the first [table] header below,
# or TOML files them under that table.

# Body reminders while you focus, in minutes of focus (0 turns one off).
[wellness]
eyes_minutes = {eyes}
water_minutes = {water}
stretch_minutes = {stretch}

# Profiles: `pomogo start writing` applies these on top of the above.
# [profiles.writing]
# work_duration = 50
# short_break_duration = 10
# project = "Writing"
"#,
        work = c.work,
        short = c.short_break,
        long = c.long_break,
        every = c.long_break_every,
        autopilot = c.autopilot,
        goal = c.daily_goal_minutes,
        eyes = wellness.eyes_minutes,
        water = wellness.water_minutes,
        stretch = wellness.stretch_minutes,
        notify = c.notifications,
    )
}

/// Writes config.toml for `choices`, refusing to replace an existing file
/// unless `force` is set.
pub fn write_config(choices: &SetupChoices, force: bool) -> Result<PathBuf, String> {
    let dir = xdg_config_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create config directory {}: {}", dir.display(), e))?;

    let file = config_file_path();
    if file.exists() && !force {
        return Err(format!(
            "{} already exists (use --force to overwrite it)",
            file.display()
        ));
    }
    fs::write(&file, config_toml(choices))
        .map_err(|e| format!("failed to write config file {}: {}", file.display(), e))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_defaults_and_validation() {
        let mut cfg = Config::default();
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.work_duration, 25);
        assert_eq!(cfg.short_break_duration, 5);
        assert_eq!(cfg.long_break_duration, 15);
        assert_eq!(cfg.sessions_before_long_break, 4);

        // Invalid work duration
        cfg.work_duration = 0;
        assert!(cfg.validate().is_err());
        cfg.work_duration = 25;

        // Invalid layout
        cfg.layout = "nonexistent_layout".to_string();
        assert!(cfg.validate().is_err());
        cfg.layout = "classic".to_string();

        // Invalid effects
        cfg.effects = "fireworks".to_string();
        assert!(cfg.validate().is_err());
        cfg.effects = "none".to_string();
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn test_generated_config_round_trips() {
        let choices = SetupChoices {
            work: 50,
            short_break: 10,
            long_break: 20,
            long_break_every: 3,
            daily_goal_minutes: 300,
            autopilot: false,
            reminders: false,
            notifications: true,
        };
        let cfg: Config = toml::from_str(&config_toml(&choices)).expect("valid toml");
        cfg.validate().unwrap();
        assert_eq!(cfg.work_duration, 50);
        assert_eq!(cfg.sessions_before_long_break, 3);
        assert_eq!(cfg.daily_goal_minutes, 300);
        assert!(!cfg.autopilot);
        assert!(!cfg.wellness.any_enabled());
        assert_eq!(cfg.theme, "auto");
        assert_eq!(cfg.layout, "focus");

        let defaults: Config = toml::from_str(&config_toml(&SetupChoices::default())).unwrap();
        assert_eq!(defaults.wellness, WellnessConfig::default());
    }

    #[test]
    fn generated_config_settings_are_not_swallowed_by_wellness() {
        let choices = SetupChoices { notifications: false, ..SetupChoices::default() };
        let cfg: Config = toml::from_str(&config_toml(&choices)).expect("valid toml");
        assert!(!cfg.notifications_enabled, "notifications_enabled landed under [wellness]");
        assert!(!cfg.sound_enabled, "sound_enabled landed under [wellness]");
    }

    #[test]
    fn old_configs_with_settings_under_wellness_still_work() {
        // What `pomogo setup` wrote before 4.1, with the optional lines filled in.
        let old = r#"
work_duration = 25
[wellness]
eyes_minutes = 20
water_minutes = 45
stretch_minutes = 60
theme = "nord"
layout = "classic"
notifications_enabled = false
sound_enabled = false
pause_on_lock = false
prompt_for_notes = false
on_work_start = "echo start"
on_break_start = "echo break"
"#;
        let cfg = Config::from_toml(old).expect("old config loads");
        assert_eq!(cfg.theme, "nord");
        assert_eq!(cfg.layout, "classic");
        assert!(!cfg.notifications_enabled);
        assert!(!cfg.sound_enabled);
        assert!(!cfg.pause_on_lock);
        assert!(!cfg.prompt_for_notes);
        assert_eq!(cfg.on_work_start.as_deref(), Some("echo start"));
        assert_eq!(cfg.on_break_start.as_deref(), Some("echo break"));
        assert_eq!(cfg.wellness, WellnessConfig::default());
    }

    #[test]
    fn top_level_setting_wins_over_one_under_wellness() {
        let cfg = Config::from_toml("theme = \"nord\"\n[wellness]\ntheme = \"dracula\"\n").unwrap();
        assert_eq!(cfg.theme, "nord");
    }

    #[test]
    fn a_typo_in_a_setting_name_is_reported_with_its_line() {
        let text = "work_duration = 50\nshort_break_duraton = 10\n[wellness]\neye_minutes = 5\n";
        let loaded = Config::from_toml_with_warnings(text).expect("still loads");
        assert_eq!(loaded.0.work_duration, 50);
        let warnings = loaded.1;
        assert_eq!(warnings.len(), 2, "{:?}", warnings);
        assert!(warnings[0].contains("short_break_duraton") && warnings[0].contains("line 2"));
        assert!(warnings[0].contains("short_break_duration"), "suggests the right name");
        assert!(warnings[1].contains("wellness.eye_minutes") && warnings[1].contains("line 4"));
    }

    #[test]
    fn a_broken_config_is_an_error_that_names_the_problem() {
        let err = Config::from_toml("work_duration = \"fifty\"\n").unwrap_err();
        assert!(err.contains("work_duration"), "{}", err);
        let err = Config::from_toml("layout = \"clasic\"\n").unwrap_err();
        assert!(err.contains("clasic"), "{}", err);
        let err = Config::from_toml("work_duration = 25\nwork_duration = 30\n").unwrap_err();
        assert!(err.contains("line 2"), "{}", err);
    }

    #[test]
    fn saving_a_look_setting_keeps_comments_and_other_settings() {
        let text = config_toml(&SetupChoices::default());
        let saved = set_string_setting(&text, "theme", "nord").unwrap();
        let saved = set_string_setting(&saved, "layout", "classic").unwrap();
        let saved = set_string_setting(&saved, "theme", "dracula").unwrap();
        assert!(saved.contains("# Focus rhythm, in minutes."), "comments kept");
        assert!(saved.contains("# theme = \"auto\""), "commented examples kept");
        let cfg = Config::from_toml(&saved).unwrap();
        assert_eq!(cfg.theme, "dracula");
        assert_eq!(cfg.layout, "classic");
        assert_eq!(cfg.wellness, WellnessConfig::default());
        assert_eq!(saved.matches("theme = \"dracula\"").count(), 1);
    }

    #[test]
    fn saving_updates_a_setting_an_old_config_has_under_wellness() {
        let old = "work_duration = 25\n[wellness]\neyes_minutes = 20\ntheme = \"nord\" # mine\n";
        let saved = set_string_setting(old, "theme", "dracula").unwrap();
        assert_eq!(saved.matches("theme").count(), 1, "{}", saved);
        assert!(saved.contains("# mine"));
        assert_eq!(Config::from_toml(&saved).unwrap().theme, "dracula");
    }

    #[test]
    fn test_profile_override() {
        let mut cfg = Config::default();
        let profile = Profile {
            work_duration: Some(50),
            short_break_duration: Some(10),
            long_break_duration: None,
            sessions_before_long_break: None,
            theme: Some("nord".to_string()),
            layout: Some("monolith".to_string()),
            project: Some("Backend".to_string()),
            sound_event: None,
        };
        cfg.profiles.insert("deep".to_string(), profile);

        let (new_cfg, proj, _sound) = cfg.resolve_profile("deep");
        assert_eq!(new_cfg.work_duration, 50);
        assert_eq!(new_cfg.short_break_duration, 10);
        assert_eq!(new_cfg.theme, "nord");
        assert_eq!(new_cfg.layout, "monolith");
        assert_eq!(proj, "Backend");
    }
}


