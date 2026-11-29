//! The time now, and ages as the lists show them.

use super::*;

/// A compact age for lists: "5h", "3d", "2w", "4mo", "1y"; or, with
/// relative times off in Settings, a short date.
pub fn short_age(time: i64, now: i64) -> String {
    if !preferences::relative_dates() {
        return short_date(time, now);
    }
    let seconds = (now - time).max(0);
    match seconds {
        0..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        86_400..1_209_600 => format!("{}d", seconds / 86_400),
        1_209_600..5_184_000 => format!("{}w", seconds / 604_800),
        5_184_000..31_536_000 => format!("{}mo", seconds / 2_592_000),
        _ => format!("{}y", seconds / 31_536_000),
    }
}

/// "3 days ago"; or, with relative times off, the date and time.
pub(super) fn relative_time(time: i64, now: i64) -> String {
    if !preferences::relative_dates() {
        return local_datetime(time);
    }
    let seconds = (now - time).max(0);
    let (count, unit) = match seconds {
        0..60 => return "just now".to_string(),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        86_400..2_592_000 => (seconds / 86_400, "day"),
        2_592_000..31_536_000 => (seconds / 2_592_000, "month"),
        _ => (seconds / 31_536_000, "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

/// When, to go in a sentence: "5h ago", or the date and time.
pub fn ago(time: i64, now: i64) -> String {
    match preferences::relative_dates() {
        true => format!("{} ago", short_age(time, now)),
        false => local_datetime(time),
    }
}

/// A date as short as a list has room for: the time today, the month,
/// day and time this year, the date before.
pub fn short_date(time: i64, now: i64) -> String {
    let (Some(then), Some(today)) = (local_tm(time), local_tm(now)) else {
        return String::new();
    };
    let clock = format!("{:02}:{:02}", then.tm_hour, then.tm_min);
    match (then.tm_year == today.tm_year, then.tm_yday == today.tm_yday) {
        (true, true) => clock,
        (true, false) => format!("{:02}-{:02} {clock}", then.tm_mon + 1, then.tm_mday),
        (false, _) => format!(
            "{:04}-{:02}-{:02}",
            then.tm_year + 1900,
            then.tm_mon + 1,
            then.tm_mday
        ),
    }
}

/// A time as the clock here showed it: `2026-09-14 15:32`.
pub fn local_datetime(time: i64) -> String {
    local_tm(time).map_or_else(String::new, |tm| {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min
        )
    })
}

/// A time in full, as a tooltip over an age shows it:
/// `Mon 2026-09-14 15:32:07`.
pub fn full_datetime(time: i64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    local_tm(time).map_or_else(String::new, |tm| {
        format!(
            "{} {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            DAYS[tm.tm_wday.clamp(0, 6) as usize],
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    })
}

/// A tooltip with `time` in full, for an element showing it.
pub fn time_tip(time: i64) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView + 'static {
    move |_, cx| {
        cx.new(|_| crate::workspace::TabPreview(full_datetime(time)))
            .into()
    }
}

/// The local calendar time of Unix seconds `time`.
fn local_tm(time: i64) -> Option<libc::tm> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let seconds: libc::time_t = time;
    // SAFETY: localtime_r writes only into `tm`, which outlives the call.
    (!unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null()).then_some(tm)
}

/// The time now, in Unix seconds.
pub fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}
