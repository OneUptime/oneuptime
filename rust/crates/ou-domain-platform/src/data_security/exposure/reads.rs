//! Who could read an exposed store, and whether anyone did (the "who read it" section of Node's
//! `Types/DataSecurity/ExposureAssessment.ts` at `9d77202ce4e`): whether reads were logged at
//! all, who could read it - anyone on the internet, accounts outside the company - and what the
//! store's own access logs say, when OneUptime read them. With reads not logged it says so
//! plainly: treat the data as read. Pure.

use super::log_reads::{log_read_from_outside, LogRead};
use super::window::Window;

/// The checks that find a store open to people outside the company (`EXPOSURE_CHECK_IDS`).
pub const EXPOSURE_CHECK_IDS: [&str; 5] = [
    "public-read",
    "public-write",
    "snapshot-public",
    "snapshot-shared-externally",
    "shared-with-external-accounts",
];

/// `isExposureCheck`.
pub fn is_exposure_check(check_id: Option<&str>) -> bool {
    check_id.is_some_and(|check_id| EXPOSURE_CHECK_IDS.contains(&check_id))
}

/// The checks that find a store open to anyone on the internet (`PUBLIC_EXPOSURE_CHECK_IDS`).
pub const PUBLIC_EXPOSURE_CHECK_IDS: [&str; 3] = ["public-read", "public-write", "snapshot-public"];

/// Whether the store's reads are logged (`ExposureReadsLogged`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadsLogged {
    /// Access logs or data events were on.
    Logged,
    /// They were not.
    NotLogged,
    /// Data Security could not read whether they were.
    Unknown,
}

impl ReadsLogged {
    /// As Node writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Logged => "Logged",
            Self::NotLogged => "NotLogged",
            Self::Unknown => "Unknown",
        }
    }
}

/// A grant of access to the store, as Data Security read it: who, never what they read
/// (`ExposureGrant`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    /// Who.
    pub principal: String,
    /// Outside the company.
    pub is_external: bool,
    /// Anyone on the internet.
    pub is_public: bool,
    /// When they last used it, in milliseconds.
    pub last_used_at: Option<i64>,
}

/// Who could read it, and whether anyone did (`ExposureReads`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reads {
    /// Whether its reads are logged.
    pub logged: ReadsLogged,
    /// Anyone on the internet could read it.
    pub is_public: bool,
    /// Accounts outside the company that could, counted.
    pub outside_accounts: usize,
    /// Of those, how many used their access inside the window.
    pub outside_accounts_used_in_window: usize,
    /// With reads not logged, or not known to be: treat the data as read. With them logged, as
    /// read when the store's logs show reads from outside.
    pub is_treated_as_read: bool,
    /// What the store's own access logs say, when OneUptime read them.
    pub from_logs: Option<LogRead>,
    /// Whether that read was for the window as it is now.
    pub is_from_logs_current: Option<bool>,
    /// What the logs read for this window say of reads from outside the company: yes, no (every
    /// log file read, none found), or none (not read, or read only in part with none found).
    pub is_read_from_outside: Option<bool>,
}

/// What the reads are worked out from (the arguments of `getExposureReads`).
#[derive(Debug, Clone, Copy)]
pub struct ReadsFacts<'a> {
    /// Whether the store logs its reads, as its posture says.
    pub access_logging: Option<bool>,
    /// The checks of the case's exposure issues.
    pub exposure_check_ids: &'a [String],
    /// Whether the store itself is public.
    pub is_store_public: bool,
    /// Who can reach it.
    pub grants: &'a [Grant],
    /// The exposure's window.
    pub window: Option<&'a Window>,
    /// Now, in milliseconds.
    pub now: i64,
    /// What OneUptime read of the store's access logs, as the case keeps it.
    pub log_read: Option<&'a LogRead>,
}

/// `getExposureReads`.
pub fn exposure_reads(facts: &ReadsFacts<'_>) -> Reads {
    let logged = match facts.access_logging {
        Some(true) => ReadsLogged::Logged,
        Some(false) => ReadsLogged::NotLogged,
        None => ReadsLogged::Unknown,
    };
    // Outside, by principal: the last grant of each counts.
    let mut outside: Vec<&Grant> = Vec::new();
    for grant in facts.grants {
        if grant.is_external && !grant.is_public {
            match outside
                .iter_mut()
                .find(|known| known.principal == grant.principal)
            {
                Some(known) => *known = grant,
                None => outside.push(grant),
            }
        }
    }
    let start = facts
        .window
        .and_then(|window| super::window::time_of_text(Some(&window.start)));
    let end = facts
        .window
        .and_then(|window| super::window::time_of_text(window.end.as_deref()))
        .unwrap_or(facts.now);
    // The logs read count only for the store whose reads are logged, and for this window.
    let from_logs = facts
        .log_read
        .filter(|_| logged == ReadsLogged::Logged)
        .cloned();
    let is_from_logs_current = from_logs.as_ref().map(|read| {
        read.is_for_window(
            facts.window.map(|window| window.start.as_str()),
            facts.window.and_then(|window| window.end.as_deref()),
        )
    });
    let is_read_from_outside = if is_from_logs_current == Some(true) {
        log_read_from_outside(from_logs.as_ref())
    } else {
        None
    };
    Reads {
        logged,
        is_public: facts.is_store_public
            || facts.grants.iter().any(|grant| grant.is_public)
            || facts
                .exposure_check_ids
                .iter()
                .any(|check| PUBLIC_EXPOSURE_CHECK_IDS.contains(&check.as_str())),
        outside_accounts: outside.len(),
        outside_accounts_used_in_window: match start {
            None => 0,
            Some(start) => outside
                .iter()
                .filter(|grant| {
                    grant
                        .last_used_at
                        .is_some_and(|used| used >= start && used <= end)
                })
                .count(),
        },
        is_treated_as_read: logged != ReadsLogged::Logged || is_read_from_outside == Some(true),
        from_logs,
        is_from_logs_current,
        is_read_from_outside,
    }
}

#[cfg(test)]
mod tests {
    use super::super::log_reads::read_log_read;
    use super::super::window::{to_iso, WindowEndKind, WindowStartKind};
    use super::*;
    use serde_json::json;

    const HOUR: i64 = 60 * 60 * 1000;
    const T0: i64 = 1_796_083_200_000;

    fn window(start: i64, end: Option<i64>) -> Window {
        Window {
            found_at: to_iso(start),
            start: to_iso(start),
            start_kind: WindowStartKind::FirstSeen,
            start_operation: None,
            end: end.map(to_iso),
            end_kind: WindowEndKind::Scan,
            end_operation: None,
            is_still_open: end.is_none(),
            hours: 0,
            days: 0,
            earlier_periods: Vec::new(),
        }
    }

    fn grant(
        principal: &str,
        is_external: bool,
        is_public: bool,
        last_used_at: Option<i64>,
    ) -> Grant {
        Grant {
            principal: principal.to_string(),
            is_external,
            is_public,
            last_used_at,
        }
    }

    #[test]
    fn reads_not_logged_are_treated_as_read_and_outside_accounts_are_counted_once() {
        let open = window(T0, Some(T0 + 10 * HOUR));
        let grants = [
            grant(
                "arn:aws:iam::000000000000:root",
                true,
                false,
                Some(T0 + HOUR),
            ),
            grant(
                "arn:aws:iam::000000000000:root",
                true,
                false,
                Some(T0 - HOUR),
            ),
            grant(
                "arn:aws:iam::000000000001:root",
                true,
                false,
                Some(T0 + 20 * HOUR),
            ),
            grant("*", true, true, None),
            grant("own", false, false, Some(T0 + HOUR)),
        ];
        let checks = vec!["shared-with-external-accounts".to_string()];
        let reads = exposure_reads(&ReadsFacts {
            access_logging: Some(false),
            exposure_check_ids: &checks,
            is_store_public: false,
            grants: &grants,
            window: Some(&open),
            now: T0 + 30 * HOUR,
            log_read: None,
        });
        assert_eq!(reads.logged, ReadsLogged::NotLogged);
        // A public grant makes it public.
        assert!(reads.is_public);
        assert_eq!(reads.outside_accounts, 2);
        // The last grant of a principal counts: the first account last used it before the window.
        assert_eq!(reads.outside_accounts_used_in_window, 0);
        assert!(reads.is_treated_as_read);
        assert_eq!(reads.from_logs, None);
    }

    #[test]
    fn logs_read_for_the_window_say_whether_anyone_outside_read_it() -> Result<(), String> {
        let open = window(T0, Some(T0 + 10 * HOUR));
        let read = read_log_read(Some(&json!({
            "status": "Read", "readAt": to_iso(T0 + 11 * HOUR),
            "windowStart": to_iso(T0), "windowEnd": to_iso(T0 + 10 * HOUR), "isComplete": true,
            "anonymous": { "reads": 0 }, "outside": { "reads": 0 }, "unknown": { "reads": 0 }
        })))
        .ok_or("a read")?;
        let facts = ReadsFacts {
            access_logging: Some(true),
            exposure_check_ids: &[],
            is_store_public: false,
            grants: &[],
            window: Some(&open),
            now: T0 + 30 * HOUR,
            log_read: Some(&read),
        };
        let reads = exposure_reads(&facts);
        assert_eq!(reads.is_from_logs_current, Some(true));
        assert_eq!(reads.is_read_from_outside, Some(false));
        assert!(!reads.is_treated_as_read);
        assert!(!reads.is_public);
        // A window that changed since: the read says nothing of it.
        let reopened = window(T0 - HOUR, None);
        let reads = exposure_reads(&ReadsFacts {
            window: Some(&reopened),
            ..facts
        });
        assert_eq!(reads.is_from_logs_current, Some(false));
        assert_eq!(reads.is_read_from_outside, None);
        // The logs of a store whose reads are not logged count for nothing.
        let reads = exposure_reads(&ReadsFacts {
            access_logging: None,
            ..facts
        });
        assert_eq!(reads.logged, ReadsLogged::Unknown);
        assert_eq!(reads.from_logs, None);
        assert!(reads.is_treated_as_read);
        Ok(())
    }
}
