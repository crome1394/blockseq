//! Quick capture: adds one line to the end of today's journal.
//!
//! A capture box (on a dashboard, a script, a phone shortcut) sends it with a
//! capture key (Settings → Security → Capture keys), as `X-Api-Key: <key>` or
//! `Authorization: Bearer <key>`. The key is checked in
//! `auth::require_password` and opens this one address, which answers with
//! nothing from the notes: a leaked key can add lines, never read, change or
//! remove any. It always writes to Main, so it says nothing about which other
//! workbooks exist. "Today" is the server's day.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use chrono::Local;
use serde::Deserialize;
use serde_json::json;

use super::dashboard::day_number;
use super::{ApiError, ApiResult, Shared, bad, blocking};
use crate::workbooks::MAIN;
use crate::{db, md};

const MAX_CHARS: usize = 2000;
/// The most a request may send: `MAX_CHARS` of any script, escaped in JSON.
pub const MAX_CAPTURE_BYTES: usize = 32 * 1024;

#[derive(Deserialize)]
pub struct CaptureBody {
    text: String,
}

/// One line of text, as a block: line breaks and other control characters
/// become spaces, and a leading bullet goes (the block is already one).
fn one_line(text: &str) -> String {
    let flat: String = text.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    let mut line = flat.trim();
    while let Some(rest) = line.strip_prefix("- ") {
        line = rest.trim_start();
    }
    line.to_string()
}

/// POST /api/capture (JSON `{text}`): 201 with the journal's name.
pub async fn capture(State(s): Shared, Json(body): Json<CaptureBody>) -> ApiResult {
    let text = one_line(&body.text);
    if text.is_empty() || text == "-" {
        return Err(bad("there is nothing to add"));
    }
    if text.chars().count() > MAX_CHARS {
        return Err(bad(format!("that is too long: {MAX_CHARS} characters at most")));
    }
    let s = s.clone();
    blocking(move || {
        let words = s.task_words();
        let wb = s.workbooks.get(MAIN, &words)?.ok_or_else(|| ApiError::coded(StatusCode::NOT_FOUND, "not_found"))?;
        let name = md::journal_name(day_number(Local::now().date_naive()));
        let page = {
            let conn = wb.db.lock();
            let (page, blocks) = db::append_block(&conn, &name, &text, &words)?;
            wb.write_mirror(&page, &blocks);
            page
        };
        s.notify(&wb, json!({ "type": "page", "name": page.name, "version": page.version, "client": "" }));
        Ok((StatusCode::CREATED, Json(json!({ "ok": true, "page": page.name }))).into_response())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_is_one_line() {
        assert_eq!(one_line("  TODO buy milk \n"), "TODO buy milk");
        assert_eq!(one_line("one\r\n- two\ttabs\u{2028}three"), "one  - two tabs three");
        assert_eq!(one_line("- - a bullet"), "a bullet");
        assert_eq!(one_line("-5 degrees"), "-5 degrees");
        assert_eq!(one_line(" \n\t"), "");
    }
}
