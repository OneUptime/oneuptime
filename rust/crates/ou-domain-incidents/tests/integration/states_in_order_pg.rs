//! From its first line to its last a state timeline goes on in the order of the project's states,
//! whatever is added to it at an earlier time, corrected on it or deleted from it, and its record
//! is in the state of its last line (#20727).

use crate::corrected_starts_pg::{
    any_of, at, callers, in_turn, one_after_another, states, timeline_table, went_through,
    write_on, CORRECTED,
};
use crate::on_call_world::{api_key, signed_in, workflow, Kind, State, TestResult, ADA, PROJECT};
use crate::state_moves_pg::{fail_next, has_failed, Record, World, ENDED, RECORDS};
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgRow, UpdateBy};
use ou_domain_incidents::state::StateTimelineRecordKind;
use ou_domain_incidents::state_timeline::only_state_delete_message;
use serde_json::json;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// A state, and its name.
type Named = (Uuid, &'static str);

/// A state of a maintenance event between Ongoing and Ended.
const CHECKING: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6604);

/// A [`World`] whose maintenance events have a state [`between`] the last two, too.
async fn world() -> TestResult<Option<World>> {
    let Some(w) = World::new().await? else {
        return Ok(None);
    };
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"UPDATE "ScheduledMaintenanceState" SET "order" = 4 WHERE "_id" = '{ENDED}';
           INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "isScheduledState", "isOngoingState", "isEndedState")
           VALUES ('{CHECKING}', 1, '{PROJECT}', 'Checking', 'checking', '#dc2626', 3, FALSE, FALSE, FALSE);"#
    )))
    .execute(&w.0.pool)
    .await?;
    Ok(Some(w))
}

/// The state between the second and the last of [`states`].
fn between(of: Record) -> Named {
    match of {
        Record::Of(kind) => (kind.state(State::Investigating), "Investigating"),
        Record::Event => (CHECKING, "Checking"),
    }
}

/// What a sentence calls the record, first in one about its moves and then in one about its
/// timeline, and the list of its states.
fn words(of: Record) -> (&'static str, &'static str, &'static str) {
    match of {
        Record::Of(Kind::Incident) => ("Incident", "incident", "incident states"),
        Record::Of(Kind::Alert) => ("Alert", "alert", "alert states"),
        Record::Of(Kind::IncidentEpisode) => ("Episode", "episode", "incident states"),
        Record::Of(Kind::AlertEpisode) => ("Episode", "episode", "alert states"),
        Record::Event => (
            "Scheduled Maintenance",
            "event",
            "scheduled maintenance states",
        ),
    }
}

/// How a timeline is refused that goes on from the one state to the other, which is before it.
fn goes_back((_, from): Named, (_, to): Named, of: Record) -> DbError {
    let (subject, _, list) = words(of);
    DbError::BadData(format!("{subject} cannot transition to {to} state from {from} state because {to} is before {from} in the order of {list}."))
}

/// How a state is refused that the line on this side of it has already.
fn same_as(side: &str, of: Record) -> DbError {
    let (subject, ..) = words(of);
    DbError::BadData(format!("{subject} state cannot be same as {side} state."))
}

/// How another state is refused on the last line.
fn is_current(of: Record) -> DbError {
    let (_, it, _) = words(of);
    DbError::BadData(format!("The {it}'s current state can't be changed on its timeline. To take it back, delete it: the {it} goes back to the state before. To move the {it} on, add a new state."))
}

/// How the delete of every line of a record is refused.
fn is_only_state(of: Record) -> DbError {
    let kind = match of {
        Record::Of(Kind::Incident) => StateTimelineRecordKind::Incident,
        Record::Of(Kind::Alert) => StateTimelineRecordKind::Alert,
        Record::Of(Kind::IncidentEpisode) => StateTimelineRecordKind::IncidentEpisode,
        Record::Of(Kind::AlertEpisode) => StateTimelineRecordKind::AlertEpisode,
        Record::Event => StateTimelineRecordKind::ScheduledMaintenance,
    };
    DbError::BadData(only_state_delete_message(kind).to_string())
}

/// Adds the state that the record came into at `minutes`.
async fn add(
    w: &World,
    of: Record,
    record: Uuid,
    (state, minutes): (Uuid, i64),
    by: &InteractionProps,
) -> Result<(), DbError> {
    let (_, record_column, state_column) = of.timeline();
    let line = [
        ("projectId", json!(PROJECT)),
        (record_column, json!(record)),
        (state_column, json!(state)),
        ("startsAt", json!(at(minutes))),
    ];
    let line = line.map(|(column, value)| (column.to_string(), value));
    let service = &w.0.service;
    service
        .create(timeline_table(of)?, PgRow::from_iter(line), by, Vec::new())
        .await?;
    Ok(())
}

/// Deletes `lines`, in one delete.
async fn delete(
    w: &World,
    of: Record,
    lines: &[Uuid],
    by: &InteractionProps,
) -> Result<u64, DbError> {
    let delete = match lines {
        [line] => DeleteBy::by_id(*line, by.clone()),
        lines => DeleteBy::new(any_of(lines), by.clone()),
    };
    w.0.service.delete_by(timeline_table(of)?, delete).await
}

/// A state that a record came into earlier goes between those it came into before and after it.
/// Whoever adds one that comes after the next one in the list, or is the next one, is refused as
/// for any change of state, and nothing is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_state_added_at_an_earlier_time_goes_on_to_the_one_after_it() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for of in RECORDS {
        let ([first, second, last], between) = (states(of), between(of));
        for (who, by) in callers() {
            let (record, _) = went_through(&w, of, [0, 30, 60]).await?;
            for (state, minutes, refusal) in [
                (last, -5, goes_back(last, first, of)),
                (last, 15, goes_back(last, second, of)),
                (between, 15, goes_back(between, second, of)),
                (second, 15, same_as("next", of)),
                (second, 45, same_as("previous", of)),
                (first, 45, goes_back(second, first, of)),
            ] {
                let what = format!("{of:?} by {who}: {} at {minutes}", state.1);
                let answer = add(&w, of, record, (state.0, minutes), &by).await;
                assert_eq!(answer, Err(refusal), "{what}");
                let stands = w.stands(of, record).await?;
                assert_eq!(stands, in_turn(of, [0, 30, 60]), "{what}");
            }

            add(&w, of, record, (between.0, 45), &by).await?;
            let lines = [(first.0, 0), (second.0, 30), (between.0, 45), (last.0, 60)];
            let stands = w.stands(of, record).await?;
            assert_eq!(stands, one_after_another(&lines), "{of:?} by {who}");
        }
    }
    Ok(())
}

/// The state of an earlier line is corrected to one that fits between those either side of it, and
/// what is measured of the record is worked out again. No other is taken, nor another one on the
/// last line: the record would not be in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_state_of_an_earlier_line_is_corrected_where_it_fits() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for of in RECORDS {
        let ([first, second, last], between) = (states(of), between(of));
        let state_column = of.timeline().2;
        let relation = state_column.trim_end_matches("Id");
        for (who, by) in callers() {
            let (record, lines) = went_through(&w, of, [0, 30, 60]).await?;
            w.0.settle().await;
            w.0.measured.take();
            // An episode has no measurements.
            let measured = if CORRECTED.contains(&of) {
                vec![record]
            } else {
                Vec::new()
            };
            for (written, state) in [
                ((state_column, json!(between.0)), between),
                ((relation, json!({ "_id": second.0 })), second),
            ] {
                let what = format!("{of:?} by {who}: {written:?}");
                let corrected = write_on(&w, of, &lines[1..2], written, &by).await?;
                assert_eq!(corrected, 1, "{what}");
                let lines = [(first.0, 0), (state.0, 30), (last.0, 60)];
                let stands = w.stands(of, record).await?;
                assert_eq!(stands, one_after_another(&lines), "{what}");
                assert_eq!(w.0.measured.take(), measured, "{what}");
            }

            for (lines, state, refusal) in [
                (&lines[..1], second, same_as("next", of)),
                (&lines[..1], last, goes_back(last, second, of)),
                (&lines[1..2], first, same_as("previous", of)),
                (&lines[1..2], last, same_as("next", of)),
                (&lines[..2], between, same_as("next", of)),
                (&lines[2..], between, is_current(of)),
            ] {
                let what = format!("{of:?} by {who}: {} on {}", state.1, lines.len());
                let written = (state_column, json!(state.0));
                let answer = write_on(&w, of, lines, written, &by).await;
                assert_eq!(answer, Err(refusal), "{what}");
                let stands = w.stands(of, record).await?;
                assert_eq!(stands, in_turn(of, [0, 30, 60]), "{what}");
            }
            // It is in this state already.
            let written = (state_column, json!(last.0));
            assert_eq!(write_on(&w, of, &lines[2..], written, &by).await?, 1);
            let stands = w.stands(of, record).await?;
            assert_eq!(stands, in_turn(of, [0, 30, 60]), "{of:?} by {who}");
        }
    }
    Ok(())
}

/// Asserts how two records stand, each in the last of its states.
async fn assert_both_stand(
    w: &World,
    of: Record,
    records: [Uuid; 2],
    lines: [&[(Uuid, i64)]; 2],
) -> TestResult {
    for (record, lines) in records.into_iter().zip(lines) {
        let stands = w.stands(of, record).await?;
        assert_eq!(stands, one_after_another(lines), "{of:?}");
    }
    Ok(())
}

/// One update of lines of several records corrects all of them, or none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_states_of_several_records_are_corrected_at_once_or_none_is() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for of in RECORDS {
        let [first, second, last] = states(of).map(|(state, _)| state);
        let (one, of_one) = went_through(&w, of, [0, 30, 60]).await?;
        let (other, of_other) = went_through(&w, of, [5, 35, 65]).await?;
        let by = workflow();
        let written = (of.timeline().2, json!(between(of).0));

        // The other record is in the state of its last line.
        let lines = [of_one[1], of_other[2]];
        let answer = write_on(&w, of, &lines, written.clone(), &by).await;
        assert_eq!(answer, Err(is_current(of)), "{of:?}");
        let stood = [
            [(first, 0), (second, 30), (last, 60)],
            [(first, 5), (second, 35), (last, 65)],
        ];
        assert_both_stand(&w, of, [one, other], [&stood[0], &stood[1]]).await?;

        let lines = [of_one[1], of_other[1]];
        assert_eq!(write_on(&w, of, &lines, written, &by).await?, 2, "{of:?}");
        let stand = stood.map(|[first, second, last]| [first, (between(of).0, second.1), last]);
        assert_both_stand(&w, of, [one, other], [&stand[0], &stand[1]]).await?;
    }
    Ok(())
}

/// Whoever deletes a line, the one before it ends where the next one starts from then on. Without
/// its last line the record goes back to the state before, and an episode is open again. It keeps
/// its only one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_delete_leaves_has_no_gap() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for of in RECORDS {
        let [first, second, last] = states(of).map(|(state, _)| state);
        for (who, by) in callers() {
            let (record, lines) = went_through(&w, of, [0, 30, 60]).await?;
            let (other, of_other) = went_through(&w, of, [0, 30, 60]).await?;
            for (record, line, left) in [
                (record, lines[1], vec![(first, 0), (last, 60)]),
                (record, lines[2], vec![(first, 0)]),
                (other, of_other[0], vec![(second, 30), (last, 60)]),
                (other, of_other[2], vec![(second, 30)]),
            ] {
                let what = format!("{of:?} by {who}: {left:?} are left");
                assert_eq!(delete(&w, of, &[line], &by).await?, 1, "{what}");
                let stands = w.stands(of, record).await?;
                assert_eq!(stands, one_after_another(&left), "{what}");
                if let Record::Of(kind @ (Kind::IncidentEpisode | Kind::AlertEpisode)) = of {
                    let is_resolved = w.resolved_at(kind, record).await?.is_some();
                    assert_eq!(is_resolved, stands.0 == last, "{what}");
                }
            }

            let answer = delete(&w, of, &lines[..1], &by).await;
            assert_eq!(answer, Err(is_only_state(of)), "{of:?} by {who}");
            let stands = w.stands(of, record).await?;
            assert_eq!(stands, one_after_another(&[(first, 0)]), "{of:?} by {who}");
        }
    }
    Ok(())
}

/// One delete takes lines of several records, or none where a record would lose its last one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lines_of_several_records_are_deleted_at_once_or_none_is() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for of in RECORDS {
        let [first, second, last] = states(of).map(|(state, _)| state);
        let (one, of_one) = went_through(&w, of, [0, 30, 60]).await?;
        let (other, of_other) = went_through(&w, of, [5, 35, 65]).await?;
        let by = workflow();

        let lines = [of_one[1], of_other[0], of_other[1], of_other[2]];
        let answer = delete(&w, of, &lines, &by).await;
        assert_eq!(answer, Err(is_only_state(of)), "{of:?}");
        let stood = [
            [(first, 0), (second, 30), (last, 60)],
            [(first, 5), (second, 35), (last, 65)],
        ];
        assert_both_stand(&w, of, [one, other], [&stood[0], &stood[1]]).await?;

        let lines = [of_one[1], of_one[2], of_other[0]];
        assert_eq!(delete(&w, of, &lines, &by).await?, 3, "{of:?}");
        assert_both_stand(&w, of, [one, other], [&stood[0][..1], &stood[1][1..]]).await?;
    }
    Ok(())
}

/// Where the end of a line that is left cannot be written, or the state of the record, the line is
/// not deleted either. The same delete goes through at the next try.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delete_is_written_whole_or_not_at_all() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let by = signed_in(ADA);
    for of in RECORDS {
        let [first, second, _] = states(of).map(|(state, _)| state);
        for (table, operation, which) in of.writes().into_iter().skip(1) {
            let what = format!("{of:?}: {operation} {table}");
            let (record, lines) = went_through(&w, of, [0, 30, 60]).await?;
            fail_next(&w.0.pool, table, operation, &which).await?;
            let answer = delete(&w, of, &lines[2..], &by).await;
            assert!(answer.is_err(), "{what}: {answer:?}");
            assert!(has_failed(&w.0.pool).await?, "{what}");
            let stands = w.stands(of, record).await?;
            assert_eq!(stands, in_turn(of, [0, 30, 60]), "{what}");

            assert_eq!(delete(&w, of, &lines[2..], &by).await?, 1, "{what}");
            let left = one_after_another(&[(first, 0), (second, 30)]);
            assert_eq!(w.stands(of, record).await?, left, "{what}");
        }
    }
    Ok(())
}

/// A line is deleted while its record moves on, and the two lines of a record are deleted by two
/// people at once. Each waits for the other: there is no gap, the record is in the state of its
/// last line, and it keeps one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delete_and_another_write_wait_for_each_other() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let (ada, by_api) = (signed_in(ADA), api_key());
    for of in RECORDS {
        let [first, second, last] = states(of).map(|(state, _)| state);
        for round in 0..4 {
            let (record, lines) = went_through(&w, of, [0, 30, 60]).await?;
            delete(&w, of, &lines[2..], &ada).await?;
            let (moved, deleted) = tokio::join!(
                add(&w, of, record, (last, 60), &ada),
                delete(&w, of, &lines[1..2], &by_api),
            );
            let what = format!("{of:?} {round}: {moved:?} {deleted:?}");
            assert_eq!((moved, deleted), (Ok(()), Ok(1)), "{what}");
            let left = one_after_another(&[(first, 0), (last, 60)]);
            assert_eq!(w.stands(of, record).await?, left, "{what}");

            let (record, lines) = went_through(&w, of, [0, 30, 60]).await?;
            delete(&w, of, &lines[2..], &ada).await?;
            let (one, other) = tokio::join!(
                delete(&w, of, &lines[..1], &ada),
                delete(&w, of, &lines[1..2], &by_api),
            );
            let what = format!("{of:?} {round}: {one:?} {other:?}");
            let left = if one.is_ok() {
                (second, 30)
            } else {
                (first, 0)
            };
            let refused = one.and(other);
            assert_eq!(refused, Err(is_only_state(of)), "{what}");
            let stands = w.stands(of, record).await?;
            assert_eq!(stands, one_after_another(&[left]), "{what}");
        }
    }
    Ok(())
}

/// The last line of a timeline is the one that starts last. An update of the record that names the
/// state it is in adds none, though a line of an earlier time was added after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_is_in_the_state_that_starts_last() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    for of in RECORDS {
        let (record, _) = went_through(&w, of, [0, 30, 60]).await?;
        add(&w, of, record, (between(of).0, 45), &signed_in(ADA)).await?;
        let stood = w.stands(of, record).await?;

        let table = find_table(of.table()).ok_or("no such table")?;
        let written = PgRow::from_iter([(of.current().to_string(), json!(stood.0))]);
        let update = UpdateBy::new(any_of(&[record]), written, api_key());
        assert_eq!(w.0.service.update_by(table, update).await?, 1, "{of:?}");
        assert_eq!(w.stands(of, record).await?, stood, "{of:?}");
    }
    Ok(())
}
