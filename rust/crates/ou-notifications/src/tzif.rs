//! The IANA time zones notification rules read a wall clock in (working and restriction
//! hours, `#14111`) and an instant is written in a person's own zone with (`#14422`): the
//! server's one copy of the tz database, `ou-tz`'s (jiff-tzdb's, which the Time Zone Data
//! workflow checks against IANA's latest release), never the host's zoneinfo, which nothing
//! checked and which a host may not have at all (#14739).

use chrono::{DateTime, NaiveDateTime, Offset, TimeZone, Utc};
use ou_tz::Tz;

/// The zone `timezone` names: an IANA zone by its name, in any case, padding aside, or `"Z"`,
/// read as UTC.
fn zone(timezone: &str) -> Option<Tz> {
    match timezone.trim() {
        "Z" => Some(ou_tz::UTC),
        name => name.parse().ok(),
    }
}

/// Returns `true` if `timezone` names a recognized IANA time zone (e.g. `"America/New_York"`,
/// `"Europe/London"`, `"UTC"`, `"Asia/Kolkata"`).
pub fn is_known_iana_timezone(timezone: &str) -> bool {
    zone(timezone).is_some()
}

/// Returns the UTC offset in seconds east of UTC for `timezone` at `instant`,
/// accounting for historical and future DST transitions.
pub fn utc_offset_seconds(timezone: &str, instant: DateTime<Utc>) -> Option<i32> {
    let offset = zone(timezone)?.offset_from_utc_datetime(&instant.naive_utc());
    Some(offset.fix().local_minus_utc())
}

/// Converts a UTC `instant` into its local wall-clock [`NaiveDateTime`] in `timezone`
/// (with exact DST handling). Returns `None` if `timezone` is unknown.
pub fn to_local_wall_clock(timezone: &str, instant: DateTime<Utc>) -> Option<NaiveDateTime> {
    let offset = zone(timezone)?.offset_from_utc_datetime(&instant.naive_utc());
    instant.naive_utc().checked_add_offset(offset.fix())
}
