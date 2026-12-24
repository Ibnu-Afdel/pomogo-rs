// Aggregation and calculation of focus metrics and streaks.

use std::collections::BTreeMap;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, Utc};
use crate::store::models::DbSession;

#[derive(Debug, Clone, Default)]
pub struct DayStats {
    pub date: NaiveDate,
    pub count: usize,
    pub minutes: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub today_count: usize,
    pub today_minutes: usize,
    pub week_count: usize,
    pub week_minutes: usize,
    pub month_count: usize,
    pub current_streak: usize,
    pub best_streak: usize,
    pub completion_rate: f64,
    pub week_days: [DayStats; 7],
    pub lifetime_minutes: usize,
    pub lifetime_sessions: usize,
    /// Focus seconds today, skipped focus included; the minutes above are
    /// these rounded down once.
    pub today_focus_secs: i64,
}

pub fn calculate(
    sessions: &[DbSession],
    now: DateTime<Local>,
    project_filter: Option<&str>,
) -> Stats {
    let mut stats = Stats::default();
    let today = now.date_naive();

    // Initialize 7 days ending today
    for (i, slot) in stats.week_days.iter_mut().enumerate() {
        let offset = 6 - i;
        let d = today - Duration::days(offset as i64);
        *slot = DayStats {
            date: d,
            count: 0,
            minutes: 0,
        };
    }

    if sessions.is_empty() {
        return stats;
    }

    let yesterday = today - Duration::days(1);
    let this_year = now.year();
    let this_month = now.month();

    // Session counts and streaks use completed sessions; focus time uses
    // every second really focused, added up before rounding to minutes.
    let mut completed_per_day: BTreeMap<NaiveDate, usize> = BTreeMap::new();
    let mut focus_secs_per_day: BTreeMap<NaiveDate, i64> = BTreeMap::new();
    let mut lifetime_secs: i64 = 0;

    let mut total_work_sessions = 0;
    let mut completed_work_sessions = 0;

    for s in sessions {
        if s.session_type != "work" {
            continue;
        }

        if let Some(f) = project_filter {
            if s.project_name.as_deref().unwrap_or_default() != f {
                continue;
            }
        }

        let local_dt = s.started_at.with_timezone(&Local);
        let s_date = local_dt.date_naive();
        let secs = s.focused_secs();
        *focus_secs_per_day.entry(s_date).or_default() += secs;
        lifetime_secs += secs;

        total_work_sessions += 1;
        if !s.completed {
            continue;
        }
        completed_work_sessions += 1;

        *completed_per_day.entry(s_date).or_default() += 1;
        stats.lifetime_sessions += 1;

        if s_date == today {
            stats.today_count += 1;
        }

        if local_dt.year() == this_year && local_dt.month() == this_month {
            stats.month_count += 1;
        }
    }

    stats.today_focus_secs = focus_secs_per_day.get(&today).copied().unwrap_or(0);
    stats.today_minutes = secs_to_minutes(stats.today_focus_secs);
    stats.lifetime_minutes = secs_to_minutes(lifetime_secs);

    if total_work_sessions > 0 {
        stats.completion_rate = (completed_work_sessions as f64) / (total_work_sessions as f64);
    }

    // Last 7 days breakdown
    let mut week_secs = 0;
    for i in 0..7 {
        let d = stats.week_days[i].date;
        let c = completed_per_day.get(&d).copied().unwrap_or(0);
        let secs = focus_secs_per_day.get(&d).copied().unwrap_or(0);
        stats.week_days[i].count = c;
        stats.week_days[i].minutes = secs_to_minutes(secs);
        stats.week_count += c;
        week_secs += secs;
    }
    stats.week_minutes = secs_to_minutes(week_secs);

    // Streaks calculation
    let has_today = completed_per_day.get(&today).copied().unwrap_or(0) > 0;
    let has_yesterday = completed_per_day.get(&yesterday).copied().unwrap_or(0) > 0;

    let streak_start = if has_today {
        Some(today)
    } else if has_yesterday {
        Some(yesterday)
    } else {
        None
    };

    if let Some(start_d) = streak_start {
        let mut cur = 0;
        let mut check_d = start_d;
        while completed_per_day.get(&check_d).copied().unwrap_or(0) > 0 {
            cur += 1;
            check_d -= Duration::days(1);
        }
        stats.current_streak = cur;
    }

    // Best streak
    if !completed_per_day.is_empty() {
        let mut best = 0;
        let mut run = 0;
        let mut prev_date: Option<NaiveDate> = None;

        for &date in completed_per_day.keys() {
            match prev_date {
                Some(prev) if date == prev + Duration::days(1) => run += 1,
                _ => run = 1,
            }
            if run > best {
                best = run;
            }
            prev_date = Some(date);
        }

        stats.best_streak = best;
    }

    stats
}

fn secs_to_minutes(secs: i64) -> usize {
    (secs.max(0) / 60) as usize
}

/// Start of today in local time, as UTC.
pub fn local_midnight_utc() -> DateTime<Utc> {
    local_day_start(Local::now().date_naive())
}

/// Midnight at the start of `day` in local time, as UTC.
pub fn local_day_start(day: NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(Local).earliest())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| day.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc())
}

/// The last moment of `day` in local time, as UTC, so a range that ends on
/// `day` includes all of it.
pub fn local_day_end(day: NaiveDate) -> DateTime<Utc> {
    let next = day.succ_opt().unwrap_or(day);
    local_day_start(next) - Duration::nanoseconds(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn test_empty_stats() {
        let now = Local::now();
        let stats = calculate(&[], now, None);
        assert_eq!(stats.today_count, 0);
        assert_eq!(stats.current_streak, 0);
        assert_eq!(stats.best_streak, 0);
        assert_eq!(stats.week_count, 0);
    }

    #[test]
    fn test_streak_calculation() {
        let fixed_now = Local.with_ymd_and_hms(2026, 7, 15, 14, 0, 0).unwrap();
        let d1 = Utc.with_ymd_and_hms(2026, 7, 13, 10, 0, 0).unwrap();
        let d2 = Utc.with_ymd_and_hms(2026, 7, 14, 11, 0, 0).unwrap();
        let d3 = Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();

        let s1 = DbSession {
            id: 1,
            session_type: "work".to_string(),
            task: Some("Task 1".to_string()),
            note: None,
            started_at: d1,
            ended_at: Some(d1 + Duration::minutes(25)),
            completed: true,
            duration_secs: 1500,
            project_id: None,
            project_name: Some("Rust".to_string()),
            mode: None,
            block_id: None,
        };
        let s2 = DbSession {
            id: 2,
            session_type: "work".to_string(),
            task: Some("Task 2".to_string()),
            note: None,
            started_at: d2,
            ended_at: Some(d2 + Duration::minutes(25)),
            completed: true,
            duration_secs: 1500,
            project_id: None,
            project_name: Some("Rust".to_string()),
            mode: None,
            block_id: None,
        };
        let s3 = DbSession {
            id: 3,
            session_type: "work".to_string(),
            task: Some("Task 3".to_string()),
            note: None,
            started_at: d3,
            ended_at: Some(d3 + Duration::minutes(25)),
            completed: true,
            duration_secs: 1500,
            project_id: None,
            project_name: Some("Go".to_string()),
            mode: None,
            block_id: None,
        };

        let stats = calculate(&[s1.clone(), s2.clone(), s3.clone()], fixed_now, None);
        assert_eq!(stats.current_streak, 3);
        assert_eq!(stats.best_streak, 3);
        assert_eq!(stats.today_count, 1);
        assert_eq!(stats.today_minutes, 25);
        assert_eq!(stats.lifetime_sessions, 3);
        assert_eq!(stats.lifetime_minutes, 75);

        // Project filter test
        let rust_stats = calculate(&[s1, s2, s3], fixed_now, Some("Rust"));
        assert_eq!(rust_stats.lifetime_sessions, 2);
        assert_eq!(rust_stats.today_count, 0);
    }

    fn work(start: DateTime<Utc>, secs: i64, completed: bool, ran_for: i64) -> DbSession {
        DbSession {
            id: 0,
            session_type: "work".to_string(),
            task: None,
            note: None,
            started_at: start,
            ended_at: Some(start + Duration::seconds(ran_for)),
            completed,
            duration_secs: secs,
            project_id: None,
            project_name: None,
            mode: None,
            block_id: None,
        }
    }

    #[test]
    fn skipped_focus_counts_as_focus_time_but_not_as_a_session() {
        let now = Local.with_ymd_and_hms(2026, 7, 15, 14, 0, 0).unwrap();
        let t = now.with_timezone(&Utc) - Duration::hours(3);
        let sessions = [
            work(t, 1500, true, 1500),
            // Skipped after 10 minutes; saved with the time spent (4.0.1+).
            work(t + Duration::hours(1), 600, false, 600),
        ];
        let s = calculate(&sessions, now, None);
        assert_eq!(s.today_minutes, 35);
        assert_eq!(s.week_minutes, 35);
        assert_eq!(s.week_days[6].minutes, 35);
        assert_eq!(s.lifetime_minutes, 35);
        assert_eq!(s.today_focus_secs, 2100);
        assert_eq!(s.today_count, 1);
        assert_eq!(s.week_count, 1);
        assert_eq!(s.lifetime_sessions, 1);
        assert_eq!(s.completion_rate, 0.5);
    }

    #[test]
    fn focus_seconds_are_added_up_before_rounding() {
        let now = Local.with_ymd_and_hms(2026, 7, 15, 14, 0, 0).unwrap();
        let t = now.with_timezone(&Utc) - Duration::hours(3);
        // Three 90-second skips are 4.5 minutes, not 3 x 1 minute.
        let sessions: Vec<_> = (0..3).map(|i| work(t + Duration::minutes(i * 5), 90, false, 90)).collect();
        assert_eq!(calculate(&sessions, now, None).today_minutes, 4);
    }

    #[test]
    fn old_skipped_rows_never_count_more_than_really_passed() {
        let now = Local.with_ymd_and_hms(2026, 7, 15, 14, 0, 0).unwrap();
        let t = now.with_timezone(&Utc) - Duration::hours(3);
        // Before 4.0.1 a skip after 5 minutes could be saved as the full 25.
        let s = calculate(&[work(t, 1500, false, 300)], now, None);
        assert_eq!(s.today_minutes, 5);
        // Without an end time the real time is unknown, so it counts nothing.
        let mut no_end = work(t, 1500, false, 0);
        no_end.ended_at = None;
        assert_eq!(calculate(&[no_end], now, None).today_minutes, 0);
    }

    #[test]
    fn a_date_range_covers_whole_local_days() {
        use chrono::NaiveDate;
        let day = NaiveDate::from_ymd_opt(2026, 7, 15).unwrap();
        let local = |h, m| Local.with_ymd_and_hms(2026, 7, 15, h, m, 0).unwrap().with_timezone(&Utc);
        let next_midnight = Local.with_ymd_and_hms(2026, 7, 16, 0, 0, 0).unwrap().with_timezone(&Utc);
        assert_eq!(local_day_start(day), local(0, 0));
        let end = local_day_end(day);
        assert!(end >= local(23, 59), "the end day is included");
        assert!(end < next_midnight, "the next day is not");
    }
}
