//! Times as people read them: "today 14:32", "yesterday 09:05", "Dec 4 10:00", in the local
//! timezone.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// `at` as read on the day of `now`, both in `tz`.
pub(crate) fn readable(at: Timestamp, now: Timestamp, tz: &TimeZone) -> String {
    let at = at.to_zoned_datetime(tz.clone());
    let today = now.to_zoned_datetime(tz.clone()).date();
    let clock = at.strftime("%H:%M");
    let day = at.date();
    if day == today {
        format!("today {clock}")
    } else if today.yesterday().is_ok_and(|yesterday| yesterday == day) {
        format!("yesterday {clock}")
    } else if day.year() == today.year() {
        format!("{} {clock}", at.strftime("%b %-d"))
    } else {
        format!("{} {clock}", at.strftime("%Y-%m-%d"))
    }
}

#[cfg(test)]
mod tests;
