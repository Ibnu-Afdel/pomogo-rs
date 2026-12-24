use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbSession {
    pub id: i64,
    #[serde(rename = "type")]
    pub session_type: String, // "work", "short_break", "long_break"
    pub task: Option<String>,
    pub note: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub completed: bool,
    pub duration_secs: i64,
    pub project_id: Option<i64>,
    pub project_name: Option<String>,
    pub mode: Option<String>,
    pub block_id: Option<i64>,
}

impl DbSession {
    /// Seconds really spent focusing in this session; 0 for breaks.
    ///
    /// A skipped (not completed) session counts the time it ran, but never
    /// more than its start-to-end time: versions before 4.0.1 and the Go
    /// release could save a skip with the whole planned length. Without an
    /// end time the real time is unknown, so it counts nothing.
    pub fn focused_secs(&self) -> i64 {
        if self.session_type != "work" {
            return 0;
        }
        let saved = self.duration_secs.max(0);
        if self.completed {
            return saved;
        }
        match self.ended_at {
            Some(end) => saved.min((end - self.started_at).num_seconds().max(0)),
            None => 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub archived: bool,
    pub icon: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockStore {
    pub id: i64,
    pub mode: String,
    pub planned_secs: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub completed: bool,
    pub pauses: i64,
}

