//! Local time and calendar boundaries shared by chat history and UI.
use std::time::{SystemTime, UNIX_EPOCH};
pub fn format_unix_hhmm(ts: i64) -> String {
    let clamped = ts.max(0);
    if let Ok(jts) = jiff::Timestamp::from_second(clamped) {
        let zdt = jts.to_zoned(jiff::tz::TimeZone::system());
        return format!("{:02}:{:02}", zdt.hour(), zdt.minute());
    }
    let secs = clamped as u64;
    let day_secs = secs % 86_400;
    let hours = day_secs / 3600;
    let mins = (day_secs % 3600) / 60;
    format!("{hours:02}:{mins:02}")
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_hhmm() -> String {
    format_unix_hhmm(now_unix_secs())
}

pub fn local_day_key(ts: i64) -> Option<(i32, i32, i32)> {
    if ts <= 0 {
        return None;
    }
    let jts = jiff::Timestamp::from_second(ts).ok()?;
    let zdt = jts.to_zoned(jiff::tz::TimeZone::system());
    Some((zdt.year() as i32, zdt.month() as i32, zdt.day() as i32))
}
