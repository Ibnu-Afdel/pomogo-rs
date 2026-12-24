use std::collections::BTreeMap;
use chrono::{DateTime, Utc};
use crate::store::models::DbSession;

pub fn export_sessions_json(sessions: &[DbSession]) -> Result<String, String> {
    serde_json::to_string_pretty(sessions).map_err(|e| e.to_string())
}

pub fn export_sessions_csv(sessions: &[DbSession]) -> Result<String, String> {
    let mut wtr = csv::Writer::from_writer(vec![]);
    wtr.write_record([
        "id",
        "type",
        "task",
        "note",
        "started_at",
        "ended_at",
        "completed",
        "duration_secs",
        "project_name",
    ])
    .map_err(|e| e.to_string())?;

    for s in sessions {
        wtr.write_record(&[
            s.id.to_string(),
            s.session_type.clone(),
            s.task.clone().unwrap_or_default(),
            s.note.clone().unwrap_or_default(),
            s.started_at.to_rfc3339(),
            s.ended_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
            if s.completed { "true" } else { "false" }.to_string(),
            s.duration_secs.to_string(),
            s.project_name.clone().unwrap_or_default(),
        ])
        .map_err(|e| e.to_string())?;
    }

    let bytes = wtr.into_inner().map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

pub fn generate_markdown_report(
    sessions: &[DbSession],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> String {
    let mut total_work_secs: i64 = 0;
    let mut completed_count = 0;
    let mut skipped_count = 0;
    let mut project_durations: BTreeMap<String, i64> = BTreeMap::new();

    for sess in sessions {
        if sess.session_type == "work" {
            if sess.completed {
                completed_count += 1;
            } else {
                skipped_count += 1;
            }
            // Minutes focused before a skip are focus time too.
            let secs = sess.focused_secs();
            if secs > 0 {
                total_work_secs += secs;
                let proj = sess
                    .project_name
                    .clone()
                    .unwrap_or_else(|| "(no project)".to_string());
                *project_durations.entry(proj).or_default() += secs;
            }
        }
    }

    let mut out = String::new();
    out.push_str("# PomoGo Focus Report\n\n");
    out.push_str(&format!(
        "Report Period: {} to {}\n\n",
        start.with_timezone(&chrono::Local).format("%Y-%m-%d"),
        end.with_timezone(&chrono::Local).format("%Y-%m-%d")
    ));

    out.push_str("## Summary\n");
    let total_hours = (total_work_secs as f64) / 3600.0;
    out.push_str(&format!("- **Total Focus Time**: {:.2} hours\n", total_hours));
    out.push_str(&format!("- **Completed Sessions**: {}\n", completed_count));
    out.push_str(&format!("- **Skipped Sessions**: {}\n\n", skipped_count));

    out.push_str("## Project Breakdown\n");
    if project_durations.is_empty() {
        out.push_str("No focus time in this period.\n");
    } else {
        out.push_str("| Project | Hours Focused |\n");
        out.push_str("|---|---|\n");
        for (proj, secs) in &project_durations {
            let hours = (*secs as f64) / 3600.0;
            out.push_str(&format!("| {} | {:.2} |\n", proj, hours));
        }
        out.push('\n');
    }

    out
}

#[cfg(test)]
mod focus_time_tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    #[test]
    fn report_total_includes_minutes_focused_before_a_skip() {
        let t = Utc.with_ymd_and_hms(2026, 7, 15, 9, 0, 0).unwrap();
        let mk = |secs: i64, completed: bool| DbSession {
            id: 0,
            session_type: "work".to_string(),
            task: None,
            note: None,
            started_at: t,
            ended_at: Some(t + Duration::seconds(secs)),
            completed,
            duration_secs: secs,
            project_id: None,
            project_name: Some("Rust".to_string()),
            mode: None,
            block_id: None,
        };
        let out = generate_markdown_report(&[mk(1800, true), mk(1800, false)], t, t);
        assert!(out.contains("**Total Focus Time**: 1.00 hours"), "{}", out);
        assert!(out.contains("| Rust | 1.00 |"), "{}", out);
        assert!(out.contains("**Completed Sessions**: 1"));
        assert!(out.contains("**Skipped Sessions**: 1"));
    }
}
