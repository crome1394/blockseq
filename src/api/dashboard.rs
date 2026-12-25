//! A small read-only API for dashboards such as Homepage: a workbook's
//! totals, its open tasks and its recently changed pages.
//!
//! A dashboard reads with a dashboard key (Settings → Security → Dashboard
//! keys), sent as `X-Api-Key: <key>` or `Authorization: Bearer <key>`. The
//! key is checked in `auth::require_password` and opens these routes only. A
//! signed-in browser can open them too. Every route takes `?wb=` like the
//! rest of the API (Main unless asked). "Today" is the server's day.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use chrono::{Datelike, Local, NaiveDate};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiResult, Shared, Wb, blocking};
use crate::config::Status;
use crate::db;
use crate::workbooks::Workbook;
use crate::AppState;

/// The most items a list answers with.
const MAX_ITEMS: usize = 50;

#[derive(Deserialize, Default)]
pub struct Ask {
    /// `open` (default), `done`, `all`, or one status word such as `DOING`.
    status: Option<String>,
    limit: Option<usize>,
    /// `false` leaves journal days out of the recent pages.
    journals: Option<bool>,
    /// Shown as the only item when a list would be empty.
    idle: Option<String>,
}

impl Ask {
    fn limit(&self) -> usize {
        self.limit.unwrap_or(10).clamp(1, MAX_ITEMS)
    }
}

/// A day as yyyymmdd, like `journal_day`.
pub(super) fn day_number(d: NaiveDate) -> i64 {
    i64::from(d.year()) * 10000 + i64::from(d.month()) * 100 + i64::from(d.day())
}

fn date_of(day: i64) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(i32::try_from(day / 10000).ok()?, u32::try_from((day / 100) % 100).ok()?, u32::try_from(day % 100).ok()?)
}

/// "Today", "Yesterday", "Mon", or "Mon 15 Dec" further back.
fn day_name(today: NaiveDate, day: i64) -> String {
    let Some(d) = date_of(day) else { return String::new() };
    match (today - d).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        -1 => "Tomorrow".into(),
        2..=6 => d.format("%a").to_string(),
        _ => d.format("%a %-d %b").to_string(),
    }
}

/// "5 min ago", "3 h ago", "2 days ago".
fn ago(ms: i64) -> String {
    let mins = ms.max(0) / 60_000;
    if mins < 1 {
        "just now".into()
    } else if mins < 60 {
        format!("{mins} min ago")
    } else if mins < 48 * 60 {
        format!("{} h ago", mins / 60)
    } else {
        format!("{} days ago", mins / (24 * 60))
    }
}

/// A task's text for a one-line list: its first line without the status
/// word, property lines or link brackets, cut to a readable length.
fn task_text(content: &str) -> String {
    let first = content.lines().find(|l| !l.contains(":: ")).unwrap_or("").trim();
    let rest = first.split_once(char::is_whitespace).map_or("", |(_, r)| r).trim();
    let plain = rest.replace("[[", "").replace("]]", "");
    let mut out: String = plain.chars().take(100).collect();
    if plain.chars().count() > 100 {
        out.push('…');
    }
    out
}

fn status_of<'a>(content: &str, statuses: &'a [Status]) -> Option<&'a Status> {
    let first = content.split(char::is_whitespace).next().unwrap_or("");
    statuses.iter().find(|s| s.word == first)
}

fn idle(ask: &Ask, items: &mut Vec<Value>) {
    if items.is_empty()
        && let Some(text) = ask.idle.as_deref().map(str::trim).filter(|t| !t.is_empty())
    {
        items.push(json!({ "text": text, "label": "", "line": text }));
    }
}

fn workbook_name(s: &AppState, wb: &Workbook) -> String {
    if wb.id == crate::workbooks::MAIN {
        s.config.read().main_name.clone().unwrap_or_else(|| "Main".into())
    } else {
        s.workbooks.list().into_iter().find(|w| w.id == wb.id).map_or_else(|| wb.id.clone(), |w| w.name)
    }
}

/// GET /api/dashboard: the workbook's totals.
pub async fn dashboard(State(s): Shared, Wb(wb): Wb) -> ApiResult {
    let statuses = s.config.read().statuses.clone();
    let state: Arc<AppState> = s.clone();
    blocking(move || {
        let today = Local::now().date_naive();
        let today_n = day_number(today);
        let week_ago = day_number(today - chrono::Duration::days(7));
        let (counts, tasks) = {
            let conn = wb.read();
            (db::counts(&conn, today_n)?, db::tasks(&conn)?)
        };
        let mut by_status: Vec<(&Status, i64)> = statuses.iter().map(|st| (st, 0)).collect();
        let (mut open, mut done, mut today_open, mut lingering) = (0, 0, 0, 0);
        for t in &tasks {
            let Some(st) = status_of(&t.content, &statuses) else { continue };
            if let Some(slot) = by_status.iter_mut().find(|(x, _)| x.word == st.word) {
                slot.1 += 1;
            }
            if st.done {
                done += 1;
                continue;
            }
            open += 1;
            match t.journal_day {
                Some(d) if d == today_n => today_open += 1,
                Some(d) if d < week_ago => lingering += 1,
                _ => {}
            }
        }
        let now = db::now_ms();
        let mut out = json!({
            "workbook": workbook_name(&state, &wb),
            "pages": counts.pages,
            "journals": counts.journals,
            "blocks": counts.blocks,
            "words": counts.words,
            "favorites": counts.favorites,
            "journal_today": counts.journal_today,
            "tasks_open": open,
            "tasks_done": done,
            "tasks_today": today_open,
            "tasks_lingering": lingering,
            "last_edit": counts.last_edit / 1000,
            "last_edit_ago": (counts.last_edit > 0).then(|| ago(now - counts.last_edit)),
            "last_edit_page": counts.last_edit_page,
            "workbooks": state.workbooks.list().len(),
            "devices": state.devices.list().len(),
            "version": env!("CARGO_PKG_VERSION"),
        });
        // One field per status, named after its word: status_todo,
        // status_in_review… (apart from the totals above, which a status
        // called OPEN or DONE would otherwise overwrite).
        for (st, n) in by_status {
            out[format!("status_{}", st.word.to_lowercase().replace('-', "_"))] = json!(n);
        }
        Ok(Json(out).into_response())
    })
    .await
}

/// GET /api/dashboard/tasks: tasks, journals newest first then pages by name.
pub async fn dashboard_tasks(State(s): Shared, Wb(wb): Wb, Query(ask): Query<Ask>) -> ApiResult {
    let statuses = s.config.read().statuses.clone();
    blocking(move || {
        let today = Local::now().date_naive();
        let tasks = db::tasks(&wb.read())?;
        let want = ask.status.as_deref().map(str::trim).filter(|w| !w.is_empty()).unwrap_or("open").to_string();
        let picked: Vec<(&Status, &db::TaskHit)> = tasks
            .iter()
            .filter_map(|t| status_of(&t.content, &statuses).map(|st| (st, t)))
            .filter(|(st, _)| match want.to_ascii_lowercase().as_str() {
                "open" => !st.done,
                "done" => st.done,
                "all" => true,
                _ => st.word.eq_ignore_ascii_case(&want),
            })
            .collect();
        let mut items: Vec<Value> = picked
            .iter()
            .take(ask.limit())
            .map(|(st, t)| {
                let text = task_text(&t.content);
                let label = t.journal_day.map_or_else(|| t.page_name.clone(), |d| day_name(today, d));
                json!({
                    "status": st.word,
                    "status_label": st.label,
                    "text": text,
                    "page": t.page_name,
                    "journal_day": t.journal_day,
                    "label": label,
                    "line": format!("{} · {}", st.label, text),
                })
            })
            .collect();
        idle(&ask, &mut items);
        Ok(Json(json!({ "count": picked.len(), "items": items })).into_response())
    })
    .await
}

/// GET /api/dashboard/recent: the pages changed most recently.
pub async fn dashboard_recent(Wb(wb): Wb, Query(ask): Query<Ask>) -> ApiResult {
    blocking(move || {
        let pages = db::recent_pages(&wb.read(), i64::try_from(ask.limit()).unwrap_or(10), ask.journals.unwrap_or(true))?;
        let now = db::now_ms();
        let mut items: Vec<Value> = pages
            .iter()
            .map(|p| {
                let when = ago(now - p.updated_at);
                json!({
                    "name": p.name,
                    "journal": p.journal_day.is_some(),
                    "updated": p.updated_at / 1000,
                    "label": when,
                    "blocks": p.block_count,
                    "words": p.words,
                    "line": format!("{} · {when}", p.name),
                })
            })
            .collect();
        idle(&ask, &mut items);
        Ok(Json(json!({ "items": items })).into_response())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_reads_as_one_plain_line() {
        assert_eq!(task_text("TODO Call [[Ada]] about #work"), "Call Ada about #work");
        assert_eq!(task_text("DOING Write it up\nsecond line"), "Write it up");
        assert_eq!(task_text("TODO"), "");
        let long = format!("TODO {}", "x".repeat(150));
        assert_eq!(task_text(&long).chars().count(), 101);
    }

    #[test]
    fn days_and_ages_read_as_a_person_says_them() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        assert_eq!(day_number(today), 20_261_221);
        assert_eq!(day_name(today, 20_261_221), "Today");
        assert_eq!(day_name(today, 20_261_220), "Yesterday");
        assert_eq!(day_name(today, 20_261_217), "Thu");
        assert_eq!(day_name(today, 20_261_201), "Tue 1 Dec");
        assert_eq!((ago(10_000), ago(300_000), ago(7_200_000), ago(3 * 86_400_000)), ("just now".into(), "5 min ago".into(), "2 h ago".into(), "3 days ago".into()));
    }
}
