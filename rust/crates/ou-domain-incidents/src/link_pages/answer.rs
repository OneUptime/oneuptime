//! Whether the pages behind a page's links still ask for an answer, and else who ended the page,
//! and when (Node's `OnCallAcknowledgePage` and `OnCallAcknowledgePageAnswer`): whoever answered
//! it, or whoever acknowledged or resolved its record, in the Dashboard, an app or a chat.

use crate::call_keypad::is_half_acknowledged;
use crate::escalation::{
    ExecutionLogRecord, PassOnWords, TakenBefore, UserOnCallLogTimelineRecord,
};
use crate::policy_runs::acknowledgement_clocks::{read_last_moves, LastMoves, Moved};
use crate::policy_runs::execute_pending::PendingRecordKind;
use crate::policy_runs::page_endings::PAGE_ANSWERED_MESSAGE_START;
use crate::state::{DomainError, IncidentsDomainState};
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Who ended a page, as the page tells the person it went to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum By {
    You,
    /// Somebody else, by name.
    Somebody(String),
    /// A workflow or an API key, or somebody whose name is not known.
    Unnamed,
}

/// What ended a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// Its record was acknowledged, by its answer or another way.
    Acknowledged,
    /// Its record was resolved.
    Resolved,
    /// It was answered, about a record that was acknowledged before.
    Answered,
}

/// How a page ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ended {
    ending: Ending,
    by: By,
    at: Option<DateTime<Utc>>,
}

/// Where a page's record stands.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Standing {
    pub(super) is_acknowledged: bool,
    pub(super) is_resolved: bool,
}

/// What a page is about, at the start of a sentence and inside one: "This incident" and "this
/// incident", or "Incident INC-42" both times.
#[derive(Debug, Clone, Copy)]
pub(super) struct RecordLabels<'a> {
    pub(super) at_start: &'a str,
    pub(super) inside: &'a str,
}

impl Ended {
    const fn by_you(ending: Ending, at: DateTime<Utc>) -> Self {
        Self {
            ending,
            by: By::You,
            at: Some(at),
        }
    }

    /// The heading over a page that is over.
    pub(super) const fn heading(&self, is_observer: bool) -> &'static str {
        match (self.ending, is_observer) {
            (Ending::Resolved, _) => "Already resolved",
            (_, true) => "Already marked as seen",
            (Ending::Acknowledged, false) => "Already acknowledged",
            (Ending::Answered, false) => "Already answered",
        }
    }

    /// Who ended it, and when, as far as that is known, for the start of a sentence: "Incident
    /// INC-42 was already acknowledged by Ana Lopez at 5:28 AM UTC". An observer's page is marked
    /// as seen, never acknowledged.
    pub(super) fn words(
        &self,
        record: RecordLabels<'_>,
        is_observer: bool,
        clock: &PassOnWords<'_>,
    ) -> String {
        let when = self
            .at
            .map(|at| format!(" {}", clock.moment(at)))
            .unwrap_or_default();
        if is_observer && self.ending != Ending::Resolved {
            return format!("You already marked this page as seen{when}");
        }
        let RecordLabels { at_start, inside } = record;
        let (at_start, inside, done) = match self.ending {
            Ending::Acknowledged => (at_start, inside, "acknowledged"),
            Ending::Resolved => (at_start, inside, "resolved"),
            Ending::Answered => ("This page", "this page", "answered"),
        };
        match &self.by {
            By::You => format!("You already {done} {inside}{when}"),
            By::Somebody(name) => format!("{at_start} was already {done} by {name}{when}"),
            By::Unnamed if when.is_empty() => format!("{at_start} is already {done}"),
            By::Unnamed => format!("{at_start} was already {done}{when}"),
        }
    }
}

/// Who acknowledged and who resolved the record of `run` last. Nobody when it cannot be read: the
/// page says what is so without who made it so.
async fn read_moves(state: &IncidentsDomainState, run: Option<&ExecutionLogRecord>) -> LastMoves {
    let Some((pool, run)) = state.incidents_store.pg_pool().zip(run) else {
        return LastMoves::default();
    };
    let (Some(kind), Ok(project_id), Ok(record_id)) = (
        PendingRecordKind::of(run.record_kind),
        Uuid::parse_str(&run.project_id),
        Uuid::parse_str(&run.record_id),
    ) else {
        return LastMoves::default();
    };
    match read_last_moves(pool, project_id, kind, record_id).await {
        Ok(moves) => moves,
        Err(error) => {
            tracing::warn!(%record_id, %error, "Could not read who acknowledged or resolved the record of a page: its page does not say.");
            LastMoves::default()
        }
    }
}

/// How a page of `person` ended: by what `moved` says, when that is known.
async fn ended_by(
    state: &IncidentsDomainState,
    person: &str,
    ending: Ending,
    moved: Option<Moved>,
) -> Ended {
    let who = moved.and_then(|moved| moved.by_user_id);
    let by = match who.map(|who| who.to_string()) {
        None => By::Unnamed,
        Some(who) if who.eq_ignore_ascii_case(person) => By::You,
        Some(who) => match state
            .oncall_store
            .read_people(std::slice::from_ref(&who))
            .await
        {
            Ok(mut people) => people
                .remove(&who)
                .and_then(|person| person.name)
                .map_or(By::Unnamed, By::Somebody),
            Err(error) => {
                tracing::warn!(user_id = %who, %error, "Could not read who ended a page: its page does not say.");
                By::Unnamed
            }
        },
    };
    Ended {
        ending,
        by,
        at: moved.map(|moved| moved.at),
    }
}

/// Who had made the record of `run` what it was `taken` as before `person` answered their page
/// about it, and when. None for a record that is gone.
pub(super) async fn read_taken_before(
    state: &IncidentsDomainState,
    person: &str,
    run: &ExecutionLogRecord,
    taken: &TakenBefore,
) -> Option<Ended> {
    let moves = read_moves(state, Some(run)).await;
    let (ending, moved) = match taken {
        TakenBefore::Acknowledged { .. } => (Ending::Acknowledged, moves.acknowledgement),
        TakenBefore::Resolved => (Ending::Resolved, moves.resolution),
        TakenBefore::Deleted => return None,
    };
    Some(ended_by(state, person, ending, moved).await)
}

/// How the page that `item` is a message of ended, whose record stands as `record` says. None
/// while it waits for an answer.
pub(super) async fn read_ending(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    run: Option<&ExecutionLogRecord>,
    record: Standing,
) -> Result<Option<Ended>, DomainError> {
    let person = &item.user_id;
    if record.is_resolved {
        let resolution = read_moves(state, run).await.resolution;
        let ended = ended_by(state, person, Ending::Resolved, resolution);
        return Ok(Some(ended.await));
    }
    let is_test_page = run.is_some_and(|run| run.is_test_page);
    if is_test_page || item.is_observer || run.is_some_and(|run| run.is_observer_page) {
        let page = state
            .oncall_store
            .get_user_on_call_log(&item.user_on_call_log_id)
            .await?;
        let answered_at = if is_test_page {
            item.acknowledged_at
                .or_else(|| run.and_then(|run| run.acknowledged_at))
                .or_else(|| page.and_then(|page| page.acknowledged_at))
        } else {
            page.and_then(|page| page.seen_at).or(item.acknowledged_at)
        };
        return Ok(answered_at.map(|at| Ended::by_you(Ending::Acknowledged, at)));
    }

    let answer = run.and_then(|run| {
        let who = run.acknowledged_by_user_id.as_deref();
        Some(Moved {
            at: run.acknowledged_at?,
            by_user_id: who.and_then(|who| Uuid::parse_str(who).ok()),
        })
    });
    // Somebody acknowledging the record ends no page that goes on until it is answered.
    let is_over_with_record =
        record.is_acknowledged && !run.is_some_and(ExecutionLogRecord::ends_only_by_answer);
    if !is_over_with_record {
        // An answer in the Dashboard, an app or a chat is the run's, and no message of it says so.
        let Some(answered_at) = item.acknowledged_at.or(answer.map(|answer| answer.at)) else {
            return Ok(None);
        };
        // One whose answer got no further than the page is not over: it can be answered again.
        if let Some(run) = run {
            if is_half_acknowledged(state, run, answered_at).await? {
                return Ok(None);
            }
        }
    }
    let is_own = |answer: &Moved| {
        let who = answer.by_user_id.map(|who| who.to_string());
        who.is_some_and(|who| who.eq_ignore_ascii_case(person))
    };
    // Whose the record is comes before that they answered their page: they may have done so after.
    let acknowledgement = if is_over_with_record {
        read_moves(state, run).await.acknowledgement
    } else {
        None
    };
    let ending_told_by = |message: &str| {
        if message.starts_with(PAGE_ANSWERED_MESSAGE_START) {
            Ending::Answered
        } else {
            Ending::Acknowledged
        }
    };
    if let Some(at) = item.acknowledged_at {
        if acknowledgement.as_ref().is_none_or(is_own) {
            let page = state
                .oncall_store
                .get_user_on_call_log(&item.user_on_call_log_id)
                .await?;
            let message = page.and_then(|page| page.status_message);
            let ending = ending_told_by(message.as_deref().unwrap_or_default());
            return Ok(Some(Ended::by_you(ending, at)));
        }
    }
    let ending = match run.filter(|_| !is_over_with_record) {
        Some(run) => ending_told_by(&run.status_message),
        None => Ending::Acknowledged,
    };
    let moved = answer.filter(is_own).or(acknowledgement).or(answer);
    Ok(Some(ended_by(state, person, ending, moved).await))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::escalation::PassOnReader;
    use chrono::TimeZone;

    fn at(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, day, hour, minute, 0)
            .single()
            .unwrap_or_default()
    }

    /// What the page tells of a page that ended this way, read at noon of October 17.
    fn told(ended: &Ended, is_observer: bool, timezone: Option<&str>) -> String {
        let clock = PassOnWords::on_screen(PassOnReader {
            timezone,
            clock_format: None,
            now: at(17, 12, 0),
        });
        let record = RecordLabels {
            at_start: "This incident",
            inside: "this incident",
        };
        let words = ended.words(record, is_observer, &clock);
        format!("{}: {words}.", ended.heading(is_observer))
    }

    #[test]
    fn a_page_that_is_over_says_who_ended_it_and_when() {
        let ana = || By::Somebody("Ana Lopez".to_string());
        let morning = Some(at(17, 5, 28));
        let cases = [
            (
                Ending::Acknowledged,
                ana(),
                morning,
                "Already acknowledged: This incident was already acknowledged by Ana Lopez at 5:28 AM UTC.",
            ),
            (
                Ending::Acknowledged,
                By::Unnamed,
                morning,
                "Already acknowledged: This incident was already acknowledged at 5:28 AM UTC.",
            ),
            (
                Ending::Acknowledged,
                By::Unnamed,
                None,
                "Already acknowledged: This incident is already acknowledged.",
            ),
            (
                Ending::Acknowledged,
                By::You,
                morning,
                "Already acknowledged: You already acknowledged this incident at 5:28 AM UTC.",
            ),
            (
                Ending::Resolved,
                ana(),
                Some(at(16, 18, 10)),
                "Already resolved: This incident was already resolved by Ana Lopez on Oct 16, 2026, 6:10 PM UTC.",
            ),
            (
                Ending::Resolved,
                By::Unnamed,
                None,
                "Already resolved: This incident is already resolved.",
            ),
            (
                Ending::Resolved,
                By::You,
                morning,
                "Already resolved: You already resolved this incident at 5:28 AM UTC.",
            ),
            (
                Ending::Answered,
                ana(),
                morning,
                "Already answered: This page was already answered by Ana Lopez at 5:28 AM UTC.",
            ),
            (
                Ending::Answered,
                By::You,
                morning,
                "Already answered: You already answered this page at 5:28 AM UTC.",
            ),
        ];
        for (ending, by, at, expected) in cases {
            let ended = Ended { ending, by, at };
            let told = told(&ended, false, None);
            assert_eq!(told.replace('\u{a0}', " "), expected);
        }
    }

    /// Whoever only watches acknowledges nothing, and is not told that they did.
    #[test]
    fn an_observer_is_told_that_they_have_seen_it() {
        let seen = Ended::by_you(Ending::Acknowledged, at(17, 5, 28));
        assert_eq!(
            told(&seen, true, None).replace('\u{a0}', " "),
            "Already marked as seen: You already marked this page as seen at 5:28 AM UTC."
        );
        let resolved = Ended {
            ending: Ending::Resolved,
            ..seen
        };
        assert_eq!(
            told(&resolved, true, None).replace('\u{a0}', " "),
            "Already resolved: You already resolved this incident at 5:28 AM UTC."
        );
    }

    /// Today in UTC can be yesterday on the reader's clock. A time stays on one line of a phone,
    /// and a zone that nobody knows is told in UTC.
    #[test]
    fn a_time_is_told_on_the_readers_clock() {
        let ended = Ended::by_you(Ending::Acknowledged, at(17, 3, 28));
        for (timezone, expected) in [
            (
                Some("America/New_York"),
                "on Oct\u{a0}16,\u{a0}2026,\u{a0}11:28\u{a0}PM\u{a0}EDT.",
            ),
            (Some("Asia/Tokyo"), "at 12:28\u{a0}PM\u{a0}JST."),
            (Some("Mars/Olympus"), "at 3:28\u{a0}AM\u{a0}UTC."),
        ] {
            let told = told(&ended, false, timezone);
            assert!(told.ends_with(expected), "{timezone:?}: {told}");
        }
    }
}
