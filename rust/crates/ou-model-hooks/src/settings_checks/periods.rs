//! From when until when something holds: an end before its start is refused as it is saved.
//!
//! Such a maintenance event starts and is over a minute later, so its subscribers hear of both
//! and its monitors alert people during the work. Such an announcement is sent to its
//! subscribers and never shown.

use super::{SettingsChecks, Together};
use crate::line_items::read_date;
use ou_db_pg::PgRow;

pub(super) const CHECKS: &[SettingsChecks] =
    &[SettingsChecks::of("StatusPageAnnouncement", |_| Ok(())).and_together(&[ANNOUNCEMENT])];

/// When an announcement is shown.
const ANNOUNCEMENT: Together = Together {
    columns: &["showAnnouncementAt", "endAnnouncementAt"],
    refusal: |announcement| {
        order_refusal(
            announcement,
            ("showAnnouncementAt", "Start Showing Announcement At"),
            ("endAnnouncementAt", "End Showing Announcement At"),
        )
    },
    keeps_stored: true,
};

/// The hours of a maintenance event.
pub(super) const EVENT: Together = Together {
    columns: &["startsAt", "endsAt"],
    refusal: |event| order_refusal(event, ("startsAt", "Starts At"), ("endsAt", "Ends At")),
    keeps_stored: true,
};

/// The hours of the first event a maintenance template makes, which the others follow.
pub(super) const FIRST_EVENT: Together = Together {
    columns: &["firstEventStartsAt", "firstEventEndsAt"],
    refusal: |template| {
        order_refusal(
            template,
            ("firstEventStartsAt", "First Event Starts At"),
            ("firstEventEndsAt", "First Event Ends At"),
        )
    },
    keeps_stored: true,
};

/// What `record` is refused with when it has both moments, each given with its title, and
/// ends before it starts.
fn order_refusal(record: &PgRow, start: (&str, &str), end: (&str, &str)) -> Option<String> {
    let starts_at = read_date(record.get(start.0))?;
    let ends_at = read_date(record.get(end.0))?;
    (ends_at < starts_at).then(|| format!("{} must be after {}.", end.1, start.1))
}

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::super::{recurrences, SettingsChecks};
    use serde_json::json;

    #[test]
    fn nothing_ends_before_it_starts() {
        let refusals: [(&[SettingsChecks], &str, [&str; 2], &str); 3] = [
            (
                recurrences::CHECKS,
                "ScheduledMaintenance",
                ["startsAt", "endsAt"],
                "Ends At must be after Starts At.",
            ),
            (
                recurrences::CHECKS,
                "ScheduledMaintenanceTemplate",
                ["firstEventStartsAt", "firstEventEndsAt"],
                "First Event Ends At must be after First Event Starts At.",
            ),
            (
                super::CHECKS,
                "StatusPageAnnouncement",
                ["showAnnouncementAt", "endAnnouncementAt"],
                "End Showing Announcement At must be after Start Showing Announcement At.",
            ),
        ];
        for (checks, table, [start, end], refusal) in refusals {
            let refused = |record| saved(checks, table, record).err();
            let ten = json!({ "_type": "DateTime", "value": "2026-12-24T10:00:00.000Z" });
            // Half past nine, UTC: later than ten only by its text.
            let earlier = "2026-12-24T10:30:00+01:00";
            let refused_as = refused(json!({ start: ten, end: earlier }));
            assert_eq!(refused_as.as_deref(), Some(refusal), "{table}");
            for good in [
                json!({ start: earlier, end: ten }),
                json!({ start: ten, end: ten }),
                json!({ start: ten }),
                json!({ start: ten, end: null }),
                json!({ end: earlier }),
            ] {
                assert_eq!(refused(good.clone()), None, "{table}: {good}");
            }
        }
    }
}
