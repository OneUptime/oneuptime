//! Occurrences waiting to know which exception they belong to (#11027): Node's
//! `HeldExceptionOccurrences.ts`.
//!
//! An occurrence's exception is the first that exists under one of its fingerprints
//! ([`crate::exception_store`]). When that cannot be read - the read failed every time it was
//! tried, and nothing this process knew settles it - the occurrence is not counted on a guess: a
//! guess under a fingerprint no exception has would make a new one, a duplicate of an old error
//! that sets off New Exception again. It waits here instead, and goes with a later batch's
//! upsert once the read works: counted on the exception it belongs to, at the time it happened.
//!
//! Held in this process only, as the batch upsert itself is: one that stops first loses what it
//! held, which lags the exceptions' counts as a failed upsert does - the occurrences are in
//! ClickHouse already. Bounded: the occurrences of one exception (by its fingerprints), resource
//! and release are kept as two - the earliest and the latest, the latest counting the ones
//! between - and at most [`MAX_HELD_EXCEPTION_GROUPS`] such pairs are held, the oldest let go
//! first. Each is tried again with the next batch of its project, or after
//! [`HELD_OCCURRENCE_RETRY_MS`] whatever the batch.

use crate::exception_store::{GroupResolutionCandidate, TelemetryExceptionPayload};
use ou_config::oldest_key_map::OldestKeyMap;
use std::collections::HashSet;

/// How many exceptions' held occurrences are kept at most (`MAX_HELD_EXCEPTION_GROUPS`).
pub const MAX_HELD_EXCEPTION_GROUPS: usize = 10_000;

/// How long a held occurrence waits before it is tried again with any batch, in milliseconds
/// (`HELD_OCCURRENCE_RETRY_MS`).
pub const HELD_OCCURRENCE_RETRY_MS: i64 = 5_000;

/// One occurrence held: its fingerprints, to be read again, what it counts, and `context`: the
/// read of its project's exceptions and the database they are in.
#[derive(Debug, Clone)]
pub struct HeldOccurrence<C> {
    /// Its fingerprints, as the read is asked them.
    pub candidate: GroupResolutionCandidate,
    /// What it counts, at the time it happened.
    pub payload: TelemetryExceptionPayload,
    /// What it is read and written with.
    pub context: C,
}

#[derive(Debug, Clone)]
struct HeldGroup<C> {
    project_id: String,
    candidate: GroupResolutionCandidate,
    /// The held occurrence that happened first: counted for itself.
    earliest: TelemetryExceptionPayload,
    /// The one that happened last, counted with every one between the two.
    latest: Option<TelemetryExceptionPayload>,
    /// When it may be tried again with a batch of another project.
    next_try_at_ms: i64,
    context: C,
}

fn time_of(payload: &TelemetryExceptionPayload) -> i64 {
    payload.occurred_at.map_or(0, |at| at.timestamp_millis())
}

fn count_of(payload: &TelemetryExceptionPayload) -> i32 {
    payload.occurrences.max(1)
}

/// `into` taking in what `from` counted, as the upsert adds them up: its occurrences, whether
/// any escaped uncaught, and the texts `into` lacks. Both are of one release (Node's `fold`).
fn fold(
    into: &TelemetryExceptionPayload,
    from: &TelemetryExceptionPayload,
) -> TelemetryExceptionPayload {
    let either = |own: &Option<String>, other: &Option<String>| {
        own.clone()
            .filter(|text| !text.is_empty())
            .or_else(|| other.clone().filter(|text| !text.is_empty()))
    };
    TelemetryExceptionPayload {
        occurrences: count_of(into).saturating_add(count_of(from)),
        unhandled: into.unhandled || from.unhandled,
        message: either(&into.message, &from.message),
        stack_trace: either(&into.stack_trace, &from.stack_trace),
        exception_type: either(&into.exception_type, &from.exception_type),
        environment: either(&into.environment, &from.environment),
        ..into.clone()
    }
}

/// The occurrences held while their exceptions could not be read (Node's
/// `HeldExceptionOccurrences`).
#[derive(Debug)]
pub struct HeldExceptionOccurrences<C> {
    held: OldestKeyMap<String, HeldGroup<C>>,
}

impl<C> Default for HeldExceptionOccurrences<C> {
    fn default() -> Self {
        Self {
            held: OldestKeyMap::default(),
        }
    }
}

impl<C: Clone> HeldExceptionOccurrences<C> {
    /// Holds each occurrence under `key`: its exception's fingerprints as the read would answer
    /// them, so the occurrences of one exception are kept as one.
    pub fn hold(&mut self, occurrences: Vec<(String, HeldOccurrence<C>)>, now_ms: i64) {
        for (key, occurrence) in occurrences {
            let HeldOccurrence {
                candidate,
                payload,
                context,
            } = occurrence;
            let key = format!(
                "{key}|{}|{}",
                payload.primary_entity_id,
                payload.release.as_deref().unwrap_or_default()
            );
            let Some(group) = self.held.get_mut(&key) else {
                self.make_room();
                self.held.insert(
                    key,
                    HeldGroup {
                        project_id: payload.project_id.clone(),
                        candidate,
                        earliest: payload,
                        latest: None,
                        next_try_at_ms: now_ms.saturating_add(HELD_OCCURRENCE_RETRY_MS),
                        context,
                    },
                );
                continue;
            };

            let at = time_of(&payload);
            match group.latest.take() {
                None => {
                    if at < time_of(&group.earliest) {
                        group.latest = Some(std::mem::replace(&mut group.earliest, payload));
                    } else {
                        group.latest = Some(payload);
                    }
                }
                Some(latest) => {
                    if at < time_of(&group.earliest) {
                        // The earliest now: the one before it is counted with the latest.
                        group.latest = Some(fold(&latest, &group.earliest));
                        group.earliest = payload;
                    } else if at > time_of(&latest) {
                        // The latest now, counting the one it follows.
                        group.latest = Some(fold(&payload, &latest));
                    } else {
                        group.latest = Some(fold(&latest, &payload));
                    }
                }
            }
            group.next_try_at_ms = group
                .next_try_at_ms
                .max(now_ms.saturating_add(HELD_OCCURRENCE_RETRY_MS));
            group.context = context;
        }
    }

    /// The held occurrences to try now, taken out: those of the projects named (a batch of
    /// theirs reads their exceptions anyway), and every one that has waited
    /// [`HELD_OCCURRENCE_RETRY_MS`].
    pub fn take(&mut self, now_ms: i64, project_ids: &HashSet<String>) -> Vec<HeldOccurrence<C>> {
        let due: Vec<String> = self
            .held
            .iter()
            .filter(|(_, group)| {
                group.next_try_at_ms <= now_ms || project_ids.contains(&group.project_id)
            })
            .map(|(key, _)| key.to_string())
            .collect();
        let mut taken = Vec::new();
        for key in due {
            let Some(group) = self.held.remove(&key) else {
                continue;
            };
            let HeldGroup {
                candidate,
                earliest,
                latest,
                context,
                ..
            } = group;
            if let Some(latest) = latest {
                taken.push(HeldOccurrence {
                    candidate: candidate.clone(),
                    payload: earliest,
                    context: context.clone(),
                });
                taken.push(HeldOccurrence {
                    candidate,
                    payload: latest,
                    context,
                });
            } else {
                taken.push(HeldOccurrence {
                    candidate,
                    payload: earliest,
                    context,
                });
            }
        }
        taken
    }

    /// How many occurrences are held, all exceptions together.
    pub fn count(&self) -> i64 {
        self.held.values().map(Self::occurrences_of).sum()
    }

    /// How many occurrences of a project's exceptions are held.
    #[cfg(any(test, feature = "testkit"))]
    pub fn count_of_project(&self, project_id: &str) -> i64 {
        self.held
            .values()
            .filter(|group| group.project_id == project_id)
            .map(Self::occurrences_of)
            .sum()
    }

    /// Whether anything is held.
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Forgets everything held.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    fn occurrences_of(group: &HeldGroup<C>) -> i64 {
        i64::from(count_of(&group.earliest))
            + group
                .latest
                .as_ref()
                .map_or(0, |latest| i64::from(count_of(latest)))
    }

    /// Lets the exception held longest go, when as many as allowed are held.
    fn make_room(&mut self) {
        if self.held.len() < MAX_HELD_EXCEPTION_GROUPS {
            return;
        }
        let Some((_, group)) = self.held.pop_oldest() else {
            return;
        };
        tracing::warn!(
            "Let go of {} occurrences of an exception of project {} held while its exceptions could not be read: as many exceptions' occurrences as are held at once are held. Their exception's count lags them; the occurrences are stored.",
            Self::occurrences_of(&group),
            group.project_id
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::compute_occurrence_fingerprints;
    use crate::exception::ExceptionContent;
    use chrono::{DateTime, Utc};

    fn candidate(project_id: &str) -> GroupResolutionCandidate {
        GroupResolutionCandidate {
            project_id: project_id.to_string(),
            primary_entity_id: "entity".to_string(),
            fingerprints: compute_occurrence_fingerprints(
                project_id,
                "entity",
                &ExceptionContent {
                    exception_type: "Error".to_string(),
                    message: "boom".to_string(),
                    stack_trace: String::new(),
                },
                None,
                "secret",
            ),
            stored_only_fingerprints: Vec::new(),
        }
    }

    fn payload(project_id: &str, at_ms: i64, message: Option<&str>) -> TelemetryExceptionPayload {
        TelemetryExceptionPayload {
            project_id: project_id.to_string(),
            primary_entity_id: "entity".to_string(),
            primary_entity_type: None,
            fingerprint: "fp".to_string(),
            message: message.map(str::to_string),
            stack_trace: None,
            exception_type: None,
            release: Some("1.0".to_string()),
            environment: None,
            unhandled: at_ms % 2 == 1,
            occurred_at: DateTime::<Utc>::from_timestamp_millis(at_ms),
            occurrences: 1,
        }
    }

    fn occurrence(
        project_id: &str,
        at_ms: i64,
        message: Option<&str>,
    ) -> (String, HeldOccurrence<()>) {
        (
            format!("{project_id}|key"),
            HeldOccurrence {
                candidate: candidate(project_id),
                payload: payload(project_id, at_ms, message),
                context: (),
            },
        )
    }

    #[test]
    fn one_exception_s_occurrences_are_kept_as_the_earliest_and_the_latest() {
        let mut held = HeldExceptionOccurrences::<()>::default();
        held.hold(vec![occurrence("p-clear", 1_000, Some("tmp"))], 1_000);
        assert_eq!(held.count(), 1);
        held.clear();
        assert!(held.is_empty());
        held.hold(
            vec![
                occurrence("p", 5_000, None),
                occurrence("p", 3_000, Some("first")),
                occurrence("p", 9_000, None),
                // Escaped uncaught: an odd time is unhandled.
                occurrence("p", 7_001, None),
                occurrence("p", 1_000, None),
            ],
            0,
        );
        assert_eq!(held.count(), 5);
        assert_eq!(held.count_of_project("p"), 5);
        assert_eq!(held.count_of_project("q"), 0);

        // Not due yet, and no batch of its project.
        assert!(held.take(1_000, &HashSet::new()).is_empty());
        let taken = held.take(1_000, &HashSet::from(["p".to_string()]));
        assert!(held.is_empty());
        assert_eq!(taken.len(), 2);
        let earliest = &taken[0].payload;
        let latest = &taken[1].payload;
        assert_eq!(time_of(earliest), 1_000);
        assert_eq!(earliest.occurrences, 1);
        // The latest counts every one between, and keeps the texts they had.
        assert_eq!(time_of(latest), 9_000);
        assert_eq!(latest.occurrences, 4);
        assert_eq!(latest.message.as_deref(), Some("first"));
        assert!(latest.unhandled);
    }

    #[test]
    fn a_held_occurrence_is_due_after_the_retry_delay_whatever_the_batch() {
        let mut held = HeldExceptionOccurrences::<()>::default();
        held.hold(vec![occurrence("p", 1_000, None)], 10_000);
        assert!(held
            .take(10_000 + HELD_OCCURRENCE_RETRY_MS - 1, &HashSet::new())
            .is_empty());
        assert_eq!(
            held.take(10_000 + HELD_OCCURRENCE_RETRY_MS, &HashSet::new())
                .len(),
            1
        );
        assert!(held.is_empty());
    }

    #[test]
    fn the_exception_held_longest_is_let_go_when_too_many_are_held() {
        let mut held = HeldExceptionOccurrences::<()>::default();
        for index in 0..=MAX_HELD_EXCEPTION_GROUPS {
            let (key, occurrence) = occurrence("p", 1_000, None);
            held.hold(vec![(format!("{key}{index}"), occurrence)], 0);
        }
        assert_eq!(held.held.len(), MAX_HELD_EXCEPTION_GROUPS);
        assert!(held.held.keys().all(|key| !key.starts_with("p|key0|")));
    }
}
