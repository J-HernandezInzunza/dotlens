use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::readable;

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[test]
fn times_read_relative_to_now() {
    let now = at("2026-12-18T15:00:00Z");
    let utc = TimeZone::UTC;
    assert_eq!(
        readable(at("2026-12-18T14:32:10Z"), now, &utc),
        "today 14:32"
    );
    assert_eq!(
        readable(at("2026-12-17T09:05:00Z"), now, &utc),
        "yesterday 09:05"
    );
    assert_eq!(
        readable(at("2026-12-04T10:00:00Z"), now, &utc),
        "Dec 4 10:00"
    );
    assert_eq!(
        readable(at("2025-12-04T10:00:00Z"), now, &utc),
        "2025-12-04 10:00"
    );
}

#[test]
fn today_is_the_local_day() {
    // 01:30 UTC on the 18th is still the 17th in New York.
    let ny = TimeZone::get("America/New_York").unwrap();
    let now = at("2026-12-18T01:30:00Z");
    assert_eq!(
        readable(at("2026-12-17T23:00:00Z"), now, &ny),
        "today 18:00"
    );
}
