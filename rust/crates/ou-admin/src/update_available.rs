//! A newer release, as OneUptime Health says it (#14399, Node's
//! `UpdateAvailableHealth.ts`).
//!
//! OneUptime ships several releases a week, and a minor release can carry a
//! breaking change as well as a major one: each release's notes list them, and
//! the update check reads the releases between this server's and the latest.
//! So the finding says how much the update matters: worth knowing (info) when
//! there is nothing to read before taking it; a warning, naming each breaking
//! change, when the releases in between list any; a warning when a published
//! security advisory affects this version, when a newer release has been out
//! for more than 30 days, or when what lies in between is not known.
//!
//! What lies in between is the update check's (`ou_workers::update_check`),
//! which this crate does not depend on: the server hands it an
//! [`UpdateSource`].

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// Behind by more than this many days, an update is worth a warning: the
/// words say 30 (`UPDATE_BEHIND_DAYS`).
pub const UPDATE_BEHIND_DAYS: i64 = 30;

/// The most breaking changes a finding lists; its words count them all
/// (`MAX_UPDATE_DETAILS`).
pub const MAX_UPDATE_DETAILS: usize = 30;

/// A release in between that lists breaking changes (`ReleaseBreakingChanges`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseChanges {
    /// Its version: "18.4.0".
    pub version: String,
    /// Its breaking changes, as its notes word them.
    pub changes: Vec<String>,
}

/// What lies between the release this server runs and the latest
/// (`InstallationHealthUpdate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationHealthUpdate {
    /// The releases in between that list a breaking change, newest first.
    pub breaking_changes: Vec<ReleaseChanges>,
    /// How many breaking changes in all.
    pub breaking_change_count: usize,
    /// Whether every release in between was read, so none listed means none.
    pub are_breaking_changes_known: bool,
    /// A published security advisory affects the version this server runs.
    pub is_security_update: bool,
    /// When a newer release came out: the first above this version, else the
    /// latest. `None` when neither is known.
    pub newer_since: Option<DateTime<Utc>>,
}

impl InstallationHealthUpdate {
    /// Whole days since a newer release came out, at `now`.
    pub fn days_behind(&self, now: DateTime<Utc>) -> Option<i64> {
        self.newer_since
            .map(|since| now.signed_duration_since(since).num_days().max(0))
    }
}

/// What the update check stored, as OneUptime Health reads it.
#[async_trait]
pub trait UpdateSource: Debug + Send + Sync {
    /// What lies between this server's release and the latest of the channel
    /// it follows (`UpdateAvailableHealthUtil.fromUpdateStatus`): `None` when
    /// there is no update to take - or the check is off, or this is OneUptime
    /// Cloud, where the update status says none.
    async fn update(&self) -> Result<Option<InstallationHealthUpdate>, String>;
}

/// Why the finding is what it is (`UpdateAvailableReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAvailableReason {
    /// Nothing in between to read first: info.
    Routine,
    /// The releases in between list breaking changes.
    BreakingChanges,
    /// A published security advisory affects this version.
    SecurityAdvisory,
    /// A newer release has been out for more than [`UPDATE_BEHIND_DAYS`] days.
    Behind,
    /// Nothing is known about what lies in between: a warning, as before.
    Unknown,
}

/// Why the finding is what it is: a security advisory first, then the
/// breaking changes, then how long this server is behind (`getReason`).
pub fn reason(
    update: Option<&InstallationHealthUpdate>,
    now: DateTime<Utc>,
) -> UpdateAvailableReason {
    let Some(update) = update else {
        return UpdateAvailableReason::Unknown;
    };
    if update.is_security_update {
        return UpdateAvailableReason::SecurityAdvisory;
    }
    if update.breaking_change_count > 0 {
        return UpdateAvailableReason::BreakingChanges;
    }
    if update
        .days_behind(now)
        .is_some_and(|days| days > UPDATE_BEHIND_DAYS)
    {
        return UpdateAvailableReason::Behind;
    }
    if update.are_breaking_changes_known {
        UpdateAvailableReason::Routine
    } else {
        UpdateAvailableReason::Unknown
    }
}

/// The breaking changes, one line each, newest release first, under the
/// finding: "18.4.0: Helm: ...". The release notes' own words, never
/// translated. At most [`MAX_UPDATE_DETAILS`] (`getDetails`).
pub fn details(update: Option<&InstallationHealthUpdate>) -> Vec<String> {
    update
        .into_iter()
        .flat_map(|update| &update.breaking_changes)
        .flat_map(|release| {
            release
                .changes
                .iter()
                .map(move |change| format!("{}: {change}", release.version))
        })
        .take(MAX_UPDATE_DETAILS)
        .collect()
}

/// The finding of a newer release, `latest`, than the `current` one this
/// server runs (`versionFindings`).
pub fn update_available_finding(
    current: &str,
    latest: &str,
    update: Option<&InstallationHealthUpdate>,
    install_kind: InstallKind,
    now: DateTime<Utc>,
) -> HealthFinding {
    let catalogue = catalogue();
    let reason = reason(update, now);
    let changes = update
        .filter(|update| update.breaking_change_count > 0)
        .map(|update| {
            catalogue.plural(
                "breakingChanges",
                u64::try_from(update.breaking_change_count).unwrap_or(u64::MAX),
            )
        });
    let level = if reason == UpdateAvailableReason::Routine {
        InstallationHealthLevel::Info
    } else {
        InstallationHealthLevel::Warn
    };
    let words = match reason {
        UpdateAvailableReason::Routine => Some("update.routine"),
        UpdateAvailableReason::BreakingChanges => Some("update.breakingChanges"),
        UpdateAvailableReason::SecurityAdvisory if changes.is_some() => {
            Some("update.securityAdvisoryAndBreakingChanges")
        }
        UpdateAvailableReason::SecurityAdvisory => Some("update.securityAdvisory"),
        UpdateAvailableReason::Behind => Some("update.behind"),
        // The catalogue's own words.
        UpdateAvailableReason::Unknown => None,
    };
    let mut built = finding("update-available", level, install_kind)
        .value("current", current)
        .value("latest", latest);
    if let Some(key) = words {
        built = built.words(catalogue.word(key));
    }
    if let Some(changes) = changes {
        built = built.plural("changes", changes);
    }
    if reason == UpdateAvailableReason::Behind {
        if let Some(since) = update.and_then(|update| update.newer_since) {
            built = built.time("time", since);
        }
    }
    for line in details(update) {
        built = built.detail(line);
    }
    built.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-17T12:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn update(days_behind: i64) -> InstallationHealthUpdate {
        InstallationHealthUpdate {
            breaking_changes: Vec::new(),
            breaking_change_count: 0,
            are_breaking_changes_known: true,
            is_security_update: false,
            newer_since: Some(now() - Duration::days(days_behind)),
        }
    }

    fn with_changes(mut update: InstallationHealthUpdate) -> InstallationHealthUpdate {
        update.breaking_changes = vec![
            ReleaseChanges {
                version: "18.10.0".to_string(),
                changes: vec!["Helm: the ingress moved to its own chart.".to_string()],
            },
            ReleaseChanges {
                version: "18.9.0".to_string(),
                changes: vec![
                    "Docker Compose: PostgreSQL 17.".to_string(),
                    "The API drops /api/v1.".to_string(),
                ],
            },
        ];
        update.breaking_change_count = 3;
        update
    }

    /// Node's order: an advisory, then breaking changes, then how far
    /// behind, then whether what lies in between is known.
    #[test]
    fn the_reason_is_the_one_that_matters_most() {
        use UpdateAvailableReason as Reason;
        assert_eq!(reason(None, now()), Reason::Unknown);
        assert_eq!(reason(Some(&update(3)), now()), Reason::Routine);
        assert_eq!(reason(Some(&update(30)), now()), Reason::Routine);
        assert_eq!(reason(Some(&update(31)), now()), Reason::Behind);
        assert_eq!(
            reason(Some(&with_changes(update(90))), now()),
            Reason::BreakingChanges
        );
        let mut advisory = with_changes(update(90));
        advisory.is_security_update = true;
        assert_eq!(reason(Some(&advisory), now()), Reason::SecurityAdvisory);
        let mut unread = update(3);
        unread.are_breaking_changes_known = false;
        assert_eq!(reason(Some(&unread), now()), Reason::Unknown);
        unread.newer_since = None;
        assert_eq!(reason(Some(&unread), now()), Reason::Unknown);
    }

    #[test]
    fn each_reason_is_said_in_its_own_words_and_level() {
        let said = |update: Option<&InstallationHealthUpdate>| {
            update_available_finding(
                "18.8.0",
                "18.10.0",
                update,
                InstallKind::DockerCompose,
                now(),
            )
        };

        let routine = said(Some(&update(3)));
        assert_eq!(routine.level, InstallationHealthLevel::Info);
        assert_eq!(
            routine.sentence,
            "This server runs OneUptime 18.8.0. 18.10.0 is out, and no release in between lists a breaking change."
        );

        let changes = said(Some(&with_changes(update(3))));
        assert_eq!(changes.level, InstallationHealthLevel::Warn);
        assert_eq!(
            changes.sentence,
            "This server runs OneUptime 18.8.0. 18.10.0 is out, with 3 breaking changes in between. Read them before you update."
        );
        assert_eq!(
            changes.details,
            Some(vec![
                "18.10.0: Helm: the ingress moved to its own chart.".to_string(),
                "18.9.0: Docker Compose: PostgreSQL 17.".to_string(),
                "18.9.0: The API drops /api/v1.".to_string(),
            ])
        );

        let mut advisory = update(3);
        advisory.is_security_update = true;
        assert_eq!(
            said(Some(&advisory)).sentence,
            "A published security advisory affects OneUptime 18.8.0, which this server runs. 18.10.0 is out."
        );
        let mut both = with_changes(update(3));
        both.is_security_update = true;
        assert_eq!(
            said(Some(&both)).sentence,
            "A published security advisory affects OneUptime 18.8.0, which this server runs. 18.10.0 is out, with 3 breaking changes in between. Read them before you update."
        );

        let behind = said(Some(&update(45)));
        assert_eq!(behind.level, InstallationHealthLevel::Warn);
        assert!(
            behind.sentence.starts_with(
                "This server runs OneUptime 18.8.0, more than 30 days behind: a newer release came out on "
            ),
            "{}",
            behind.sentence
        );
        assert!(behind.times.is_some_and(|times| times.contains_key("time")));

        // Nothing known: the catalogue's words, a warning, as before.
        let unknown = said(None);
        assert_eq!(unknown.level, InstallationHealthLevel::Warn);
        assert_eq!(
            unknown.words,
            catalogue()
                .finding("update-available")
                .map(|entry| entry.words.clone())
                .unwrap_or_default()
        );
        assert!(unknown.details.is_none());
    }

    #[test]
    fn at_most_thirty_breaking_changes_are_listed_and_all_are_counted() {
        let mut many = update(3);
        many.breaking_changes = vec![ReleaseChanges {
            version: "19.0.0".to_string(),
            changes: (0..40).map(|n| format!("Change {n}.")).collect(),
        }];
        many.breaking_change_count = 40;
        let lines = details(Some(&many));
        assert_eq!(lines.len(), MAX_UPDATE_DETAILS);
        assert_eq!(lines.first().map(String::as_str), Some("19.0.0: Change 0."));
        let found =
            update_available_finding("18.8.0", "19.0.0", Some(&many), InstallKind::Unknown, now());
        assert!(found
            .sentence
            .contains("with 40 breaking changes in between"));
    }
}
