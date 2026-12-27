//! What a scope runs - the version a service reports, the ReplicaSet a Deployment's pods are
//! of - and what it means when another one reports: a deploy, a rollback, or old pods beside
//! the new ones (Node's `detectRollbackTransition`). No cache and no clock: the caller keeps
//! the state and says the time.

use serde::{Deserialize, Serialize};

/// `DEFAULT_ROLLBACK_ACTIVE_SILENCE_WINDOW_MS`: how long the active one must be silent before
/// one that ran earlier can be what runs now.
const ACTIVE_SILENCE_MS: i64 = 5 * 60 * 1000;
/// `DEFAULT_ROLLBACK_MIN_CONSECUTIVE_OBSERVATIONS`: how many reports in a row it takes then.
const CONFIRMING_REPORTS: u32 = 3;
/// `DEFAULT_ROLLBACK_VERSION_RETENTION_MS`: how long one that no longer reports is known.
const KNOWN_FOR_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// `DEFAULT_ROLLBACK_MAX_RECENT_VERSIONS`.
const MAX_KNOWN: usize = 20;

/// One that ran, or runs, in the scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Known {
    version: String,
    first_seen_at_ms: i64,
    last_seen_at_ms: i64,
    /// Its place in the order in which the scope's versions were first seen.
    first_sequence: i64,
}

/// One that ran earlier and reports again while the active one is silent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Returning {
    version: String,
    first_observed_at_ms: i64,
    last_observed_at_ms: i64,
    observation_count: u32,
}

/// What a scope runs, as Node keeps it (`ActiveVersionState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ActiveVersion {
    active_version: String,
    active_since_ms: i64,
    active_last_seen_at_ms: i64,
    /// One more with each change.
    pub(super) sequence: i64,
    recent_versions: Vec<Known>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate: Option<Returning>,
}

/// What a report of a version says of its scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Report {
    /// Nothing new: it is the active one, or one that runs beside it.
    Nothing,
    /// It ran earlier and the active one is silent, but it has not reported often enough yet.
    MayBeBack,
    /// The scope runs it now, and ran `previous` before.
    Runs {
        previous: String,
        /// Whether it is an earlier one than `previous`.
        is_rollback: bool,
    },
}

impl ActiveVersion {
    /// The first version seen of a scope.
    pub(super) fn first(version: &str, at_ms: i64) -> Self {
        Self {
            active_version: version.to_string(),
            active_since_ms: at_ms,
            active_last_seen_at_ms: at_ms,
            sequence: 1,
            recent_versions: vec![Known {
                version: version.to_string(),
                first_seen_at_ms: at_ms,
                last_seen_at_ms: at_ms,
                first_sequence: 1,
            }],
            candidate: None,
        }
    }

    /// The state kept as `raw`. An old Node server kept the version alone.
    pub(super) fn parse(raw: &str, at_ms: i64) -> Option<Self> {
        let raw = raw.trim();
        if raw.starts_with('{') {
            return serde_json::from_str(raw).ok();
        }
        (!raw.is_empty()).then(|| Self::first(raw, at_ms))
    }

    /// `version` reported at `at_ms`: the state moves on, and what that says is told.
    pub(super) fn report(&mut self, version: &str, at_ms: i64) -> Report {
        self.forget_old(at_ms);
        let candidate = self.candidate.take();
        let active = self.index_of_active();
        if version == self.active_version {
            self.active_last_seen_at_ms = self.active_last_seen_at_ms.max(at_ms);
            let known = &mut self.recent_versions[active];
            known.last_seen_at_ms = known.last_seen_at_ms.max(self.active_last_seen_at_ms);
            return Report::Nothing;
        }
        let Some(known) = self
            .recent_versions
            .iter()
            .position(|k| k.version == version)
        else {
            let previous = self.runs(version, at_ms);
            self.recent_versions.push(Known {
                version: version.to_string(),
                first_seen_at_ms: at_ms,
                last_seen_at_ms: at_ms,
                first_sequence: self.sequence,
            });
            self.forget_old(at_ms);
            return Report::Runs {
                previous,
                is_rollback: false,
            };
        };
        let known = &mut self.recent_versions[known];
        known.last_seen_at_ms = known.last_seen_at_ms.max(at_ms);
        let first_sequence = known.first_sequence;
        // The active one still reports: these are its old pods, or a canary's.
        if at_ms - self.active_last_seen_at_ms < ACTIVE_SILENCE_MS {
            return Report::Nothing;
        }
        let back = match candidate.filter(|candidate| candidate.version == version) {
            Some(candidate) => Returning {
                first_observed_at_ms: candidate.first_observed_at_ms.min(at_ms),
                last_observed_at_ms: candidate.last_observed_at_ms.max(at_ms),
                observation_count: candidate.observation_count.saturating_add(1),
                ..candidate
            },
            None => Returning {
                version: version.to_string(),
                first_observed_at_ms: at_ms,
                last_observed_at_ms: at_ms,
                observation_count: 1,
            },
        };
        if back.observation_count < CONFIRMING_REPORTS {
            self.candidate = Some(back);
            return Report::MayBeBack;
        }
        let is_rollback = first_sequence < self.recent_versions[active].first_sequence;
        Report::Runs {
            previous: self.runs(version, at_ms),
            is_rollback,
        }
    }

    /// Makes `version` the active one. The one it was.
    fn runs(&mut self, version: &str, at_ms: i64) -> String {
        self.active_since_ms = at_ms;
        self.active_last_seen_at_ms = at_ms;
        self.sequence += 1;
        std::mem::replace(&mut self.active_version, version.to_string())
    }

    /// Where the active one is among those known, where it always is.
    fn index_of_active(&mut self) -> usize {
        let active = self
            .recent_versions
            .iter()
            .position(|known| known.version == self.active_version);
        active.unwrap_or_else(|| {
            self.recent_versions.push(Known {
                version: self.active_version.clone(),
                first_seen_at_ms: self.active_since_ms,
                last_seen_at_ms: self.active_last_seen_at_ms,
                first_sequence: self.sequence,
            });
            self.recent_versions.len() - 1
        })
    }

    /// Forgets who has not reported for long, and of too many those silent the longest; the
    /// active one never (`pruneRecentVersions`).
    fn forget_old(&mut self, at_ms: i64) {
        let active = &self.active_version;
        self.recent_versions
            .retain(|k| k.version == *active || at_ms - k.last_seen_at_ms <= KNOWN_FOR_MS);
        if self.recent_versions.len() > MAX_KNOWN {
            self.recent_versions
                .sort_by_key(|k| (k.version != *active, std::cmp::Reverse(k.last_seen_at_ms)));
            self.recent_versions.truncate(MAX_KNOWN);
            self.recent_versions.sort_by_key(|k| k.first_sequence);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60 * 1000;
    const DAY: i64 = 24 * 60 * MINUTE;

    fn runs(previous: &str, is_rollback: bool) -> Report {
        Report::Runs {
            previous: previous.to_string(),
            is_rollback,
        }
    }

    #[test]
    fn a_version_never_seen_is_a_deploy_at_once() {
        let mut state = ActiveVersion::first("1.0.0", 0);
        assert_eq!(state.report("1.0.0", MINUTE), Report::Nothing);
        assert_eq!(state.report("2.0.0", 2 * MINUTE), runs("1.0.0", false));
        assert_eq!(state.report("2.0.0", 3 * MINUTE), Report::Nothing);
        assert_eq!(state.report("3.0.0", 3 * MINUTE), runs("2.0.0", false));
    }

    #[test]
    fn old_pods_beside_new_ones_are_no_rollback() {
        let mut state = ActiveVersion::first("1.0.0", 0);
        assert_eq!(state.report("2.0.0", MINUTE), runs("1.0.0", false));
        for minute in 2..120 {
            assert_eq!(state.report("1.0.0", minute * MINUTE), Report::Nothing);
            assert_eq!(state.report("2.0.0", minute * MINUTE), Report::Nothing);
        }
    }

    #[test]
    fn an_old_version_that_reports_three_times_while_the_new_one_is_silent_is_a_rollback() {
        let mut state = ActiveVersion::first("1.0.0", 0);
        assert_eq!(state.report("2.0.0", MINUTE), runs("1.0.0", false));
        assert_eq!(state.report("1.0.0", 6 * MINUTE - 1), Report::Nothing);
        assert_eq!(state.report("1.0.0", 6 * MINUTE), Report::MayBeBack);
        assert_eq!(state.report("1.0.0", 6 * MINUTE + 1), Report::MayBeBack);
        // The new one reports after all: counted from the start again.
        assert_eq!(state.report("2.0.0", 6 * MINUTE + 2), Report::Nothing);
        assert_eq!(state.report("1.0.0", 7 * MINUTE), Report::Nothing);
        for _ in 0..2 {
            assert_eq!(state.report("1.0.0", 12 * MINUTE), Report::MayBeBack);
        }
        assert_eq!(state.report("1.0.0", 12 * MINUTE), runs("2.0.0", true));
        // And forward again: a deploy.
        for _ in 0..2 {
            assert_eq!(state.report("2.0.0", 18 * MINUTE), Report::MayBeBack);
        }
        assert_eq!(state.report("2.0.0", 18 * MINUTE), runs("1.0.0", false));
        assert_eq!(state.sequence, 4);
    }

    #[test]
    fn a_version_not_seen_for_a_month_is_new_again() {
        let mut state = ActiveVersion::first("1.0.0", 0);
        assert_eq!(state.report("2.0.0", MINUTE), runs("1.0.0", false));
        assert_eq!(state.report("2.0.0", 30 * DAY + 1), Report::Nothing);
        assert_eq!(state.report("1.0.0", 30 * DAY + 2), runs("2.0.0", false));
    }

    #[test]
    fn at_most_twenty_versions_are_known_and_the_active_one_always() {
        let mut state = ActiveVersion::first("0", 0);
        for version in 1..=25 {
            state.report(&version.to_string(), version * MINUTE);
        }
        let known: Vec<&str> = state
            .recent_versions
            .iter()
            .map(|known| known.version.as_str())
            .collect();
        let expected: Vec<String> = (6..=25).map(|version| version.to_string()).collect();
        assert_eq!(known, expected);
        assert_eq!(state.active_version, "25");
    }

    #[test]
    fn a_state_is_read_as_node_kept_it() -> Result<(), String> {
        let kept = r#"{"activeVersion":"2.0.0","activeSinceMs":60000,"activeLastSeenAtMs":120000,"sequence":2,"recentVersions":[{"version":"1.0.0","firstSeenAtMs":0,"lastSeenAtMs":60000,"firstSequence":1},{"version":"2.0.0","firstSeenAtMs":60000,"lastSeenAtMs":120000,"firstSequence":2}],"candidate":{"version":"1.0.0","firstObservedAtMs":420000,"lastObservedAtMs":420000,"observationCount":2}}"#;
        let mut state = ActiveVersion::parse(kept, 0).ok_or("the state")?;
        let written = serde_json::to_string(&state).map_err(|err| err.to_string())?;
        assert_eq!(written, kept);
        assert_eq!(state.report("1.0.0", 8 * MINUTE), runs("2.0.0", true));

        let alone = ActiveVersion::parse(" 1.0.0 ", MINUTE);
        assert_eq!(alone, Some(ActiveVersion::first("1.0.0", MINUTE)));
        assert_eq!(ActiveVersion::parse("{\"activeVersion\":", 0), None);
        assert_eq!(ActiveVersion::parse(" ", 0), None);

        // index_of_active re-inserts active_version if missing from recent_versions
        let mut repaired = ActiveVersion::first("3.0.0", MINUTE);
        repaired.recent_versions.clear();
        let idx = repaired.index_of_active();
        assert_eq!(idx, 0);
        assert_eq!(repaired.recent_versions.len(), 1);
        assert_eq!(repaired.recent_versions[0].version, "3.0.0");
        Ok(())
    }
}
