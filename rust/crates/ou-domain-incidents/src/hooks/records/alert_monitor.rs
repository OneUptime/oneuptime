//! What ties an alert to the monitor that raised it (`AlertService.getMonitorChangesForUpdate`).
//!
//! A monitor finds its open alerts by the monitor each one names: it opens no second one for a
//! criteria that has one open, and resolves them when it recovers. So an alert that was raised
//! automatically keeps the monitor it has, or none, whoever writes it. One that a person made may
//! be moved.

use super::*;

/// An alert's two names of its monitor, the ID column first.
pub(super) const MONITOR_KEYS: [&str; 2] = ["monitorId", "monitor"];

/// What an update is told that moves an alert off the monitor that raised it.
const KEEPS_ITS_MONITOR_MESSAGE: &str = "This alert was raised automatically by its monitor, so its monitor cannot be changed or removed. That monitor resolves the alert when it recovers: moved to another monitor, the alert would stay open, and the monitor would raise a duplicate alert on its next breach.";

/// What an update is told that gives a monitor to an alert that was raised without one, or whose
/// monitor was deleted.
const GETS_NO_MONITOR_MESSAGE: &str = "This alert was raised automatically and has no monitor, so a monitor cannot be attached to it. An alert raised automatically cannot be given a monitor after it is raised.";

/// Refuses an update that writes an alert's monitor where one of the alerts it finds was raised
/// automatically and has another one, or none. `before` holds them as they are, with their
/// `monitorId` and `isCreatedAutomatically`. Writing the monitor an alert has changes nothing.
pub(super) fn keep_monitor_of_raised_alerts(
    written: &PgRow,
    before: &[PgRow],
) -> Result<(), DbError> {
    let monitor = read_consistent(written, &MONITOR_KEYS, "Monitor")?.unwrap_or_default();
    let moved = before
        .iter()
        .filter(|alert| to_stored_boolean(alert.get("isCreatedAutomatically")) == Some(true))
        .map(|alert| id_of(alert, "monitorId"))
        .find(|raised_by| !raised_by.eq_ignore_ascii_case(&monitor));
    match moved {
        None => Ok(()),
        Some(raised_by) if raised_by.is_empty() => refuse(GETS_NO_MONITOR_MESSAGE),
        Some(_) => refuse(KEEPS_ITS_MONITOR_MESSAGE),
    }
}
