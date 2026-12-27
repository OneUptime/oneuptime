//! When an incident, an alert or a maintenance event came into a state can be corrected on the line
//! of its timeline (#20582). The line before ends there from then on, the lines stay in their
//! order, and what is measured follows. What was corrected before that is put right by the job.

use crate::on_call_world::{api_key, signed_in, workflow, Kind, State, TestResult, ADA, PROJECT};
use crate::state_moves_pg::{
    fail_next, has_failed, Record, StateLine, World, ENDED, ONGOING, PUT_STATES_RIGHT, RECORDS,
    SCHEDULED,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// The records whose lines can start at another time. They are those with measurements, too.
pub(crate) const CORRECTED: [Record; 3] = [
    Record::Of(Kind::Incident),
    Record::Of(Kind::Alert),
    Record::Event,
];

/// So many minutes after 09:00 on 2 March 2026.
pub(crate) fn at(minutes: i64) -> DateTime<Utc> {
    DateTime::UNIX_EPOCH + Duration::seconds(1_772_442_000) + Duration::minutes(minutes)
}

/// Everybody who corrects a line.
pub(crate) fn callers() -> [(&'static str, InteractionProps); 4] {
    [
        ("a person", signed_in(ADA)),
        ("an API key", api_key()),
        ("a workflow", workflow()),
        ("OneUptime", InteractionProps::root()),
    ]
}

/// The three states that the records of the tests go through, with their names.
pub(crate) fn states(of: Record) -> [(Uuid, &'static str); 3] {
    match of {
        Record::Of(kind) => [
            (kind.state(State::Created), "Created"),
            (kind.state(State::Acknowledged), "Acknowledged"),
            (kind.state(State::Resolved), "Resolved"),
        ],
        Record::Event => [
            (SCHEDULED, "Scheduled"),
            (ONGOING, "Ongoing"),
            (ENDED, "Ended"),
        ],
    }
}

/// A record in the last of `states`, each with when it began, and its timeline: each state ends
/// where the next begins.
pub(crate) fn one_after_another(states: &[(Uuid, i64)]) -> (Uuid, Vec<StateLine>) {
    let ends = states.iter().skip(1).map(|(_, next)| Some(at(*next)));
    let lines = states
        .iter()
        .zip(ends.chain([None]))
        .map(|((state, start), end)| (*state, Some(at(*start)), end))
        .collect();
    let current = states.last().map(|(state, _)| *state);
    (current.unwrap_or_default(), lines)
}

/// A record that went through its states, which began at `starts`, and its timeline.
pub(crate) fn in_turn(of: Record, starts: [i64; 3]) -> (Uuid, Vec<StateLine>) {
    let [first, second, third] = states(of).map(|(state, _)| state);
    let [began, next, last] = starts;
    one_after_another(&[(first, began), (second, next), (third, last)])
}

/// Writes when each of the lines starts and ends, past the server.
async fn lay_out(
    w: &World,
    of: Record,
    lines: [Uuid; 3],
    times: [(i64, Option<i64>); 3],
) -> TestResult {
    let timeline = of.timeline().0;
    for (line, (start, end)) in lines.into_iter().zip(times) {
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{timeline}" SET "startsAt" = $2, "createdAt" = $2, "endsAt" = $3
               WHERE "_id" = $1"#
        )))
        .bind(line)
        .bind(at(start))
        .bind(end.map(at))
        .execute(&w.0.pool)
        .await?;
    }
    Ok(())
}

/// A record that went through its states, which began at `starts`, and the lines of its timeline.
pub(crate) async fn went_through(
    w: &World,
    of: Record,
    starts: [i64; 3],
) -> TestResult<(Uuid, [Uuid; 3])> {
    let record = w.open(of, &[]).await?;
    let [_, second, third] = states(of);
    for (state, _) in [second, third] {
        w.move_to(of, record, state).await?;
    }
    let (timeline, record_column, _) = of.timeline();
    let lines: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{timeline}" WHERE "{record_column}" = $1 ORDER BY "startsAt""#
    )))
    .bind(record)
    .fetch_all(&w.0.pool)
    .await?;
    let lines: [Uuid; 3] = lines
        .try_into()
        .map_err(|lines: Vec<Uuid>| format!("not three lines: {lines:?}"))?;
    let [began, next, last] = starts;
    let times = [(began, Some(next)), (next, Some(last)), (last, None)];
    lay_out(w, of, lines, times).await?;
    assert_eq!(w.stands(of, record).await?, in_turn(of, starts), "{of:?}");
    Ok((record, lines))
}

/// The table of the timelines of `of`.
pub(crate) fn timeline_table(of: Record) -> Result<&'static PgTableDescriptor, DbError> {
    let timeline = of.timeline().0;
    find_table(timeline).ok_or_else(|| DbError::BadData(timeline.to_string()))
}

/// The query that names `lines`.
pub(crate) fn any_of(lines: &[Uuid]) -> PgRow {
    let lines = json!({ "_type": "Includes", "value": lines });
    PgRow::from_iter([("_id".to_string(), lines)])
}

/// Writes `value` into `column` of `lines`, in one update.
pub(crate) async fn write_on(
    w: &World,
    of: Record,
    lines: &[Uuid],
    (column, value): (&str, Value),
    by: &InteractionProps,
) -> Result<u64, DbError> {
    let written = PgRow::from_iter([(column.to_string(), value)]);
    let update = UpdateBy::new(any_of(lines), written, by.clone());
    w.0.service.update_by(timeline_table(of)?, update).await
}

/// Has the states of `lines` begin at `starts_at`, in one update.
async fn correct(
    w: &World,
    of: Record,
    lines: &[Uuid],
    starts_at: Value,
    by: &InteractionProps,
) -> Result<u64, DbError> {
    write_on(w, of, lines, ("startsAt", starts_at), by).await
}

/// Whoever corrects a line, the one before it ends where it starts now. The record stays in its
/// state, and is measured again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_line_before_ends_where_a_corrected_one_starts() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in CORRECTED {
        for (who, by) in callers() {
            let mut starts = [0, 29, 75];
            let (record, lines) = went_through(&w, of, starts).await?;
            w.0.settle().await;
            // Earlier than it said, and later. The first and the last line, too.
            for (line, start) in [(1, 12), (1, 40), (0, -10), (2, 60)] {
                starts[line] = start;
                let what = format!("{of:?} by {who}: {starts:?}");
                w.0.measured.take();
                let corrected = correct(&w, of, &[lines[line]], json!(at(start)), &by).await?;
                assert_eq!(corrected, 1, "{what}");
                assert_eq!(w.stands(of, record).await?, in_turn(of, starts), "{what}");
                assert_eq!(w.0.measured.take(), [record], "{what}");
            }
        }
    }
    Ok(())
}

/// The workflows that wait for a change of a line start for the one that was corrected, and for
/// the one that ends with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workflows_are_told_of_both_lines() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let told = ToldWorkflows::install(&w.0.pool);
    for of in CORRECTED {
        let (_, lines) = went_through(&w, of, [0, 29, 75]).await?;
        w.0.settle().await;
        let timeline = of.timeline().0;
        let before = told.updated(timeline).len();
        correct(&w, of, &[lines[1]], json!(at(12)), &signed_in(ADA)).await?;
        let mut news: Vec<(String, bool, bool)> = told
            .updated(timeline)
            .split_off(before)
            .into_iter()
            .map(|(line, columns)| {
                let has = |column: &str| columns.get(column).is_some();
                (line, has("startsAt"), has("endsAt"))
            })
            .collect();
        news.sort();
        let [ended, corrected, _] = lines.map(|line| line.to_string());
        let mut expected = [(corrected, true, false), (ended, false, true)];
        expected.sort();
        assert_eq!(news, expected, "{of:?}");
    }
    Ok(())
}

/// A start stays between those of the lines either side: the sentence names the two, and nothing
/// is written. Neither is it taken away.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_outside_those_of_the_lines_either_side_is_refused() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in CORRECTED {
        let (record, lines) = went_through(&w, of, [0, 29, 75]).await?;
        let stood = w.stands(of, record).await?;
        let [first, second, third] = states(of).map(|(_, name)| name);
        let after_first = format!(r#"after "{first}" (2026-03-02T09:00:00.000Z)"#);
        let around_second = "(2026-03-02T09:29:00.000Z)";
        let before_third = format!(r#"before "{third}" (2026-03-02T10:15:00.000Z)"#);
        let second_has_to = format!(r#""{second}" has to start {after_first} and {before_third}."#);
        let first_has_to = format!(r#""{first}" has to start before "{second}" {around_second}."#);
        let third_has_to = format!(r#""{third}" has to start after "{second}" {around_second}."#);
        let is_required = "startsAt is required. Fill in Starts At, then try again.".to_string();
        for (who, by) in callers() {
            for (line, start, refusal) in [
                (1, json!(at(-1)), &second_has_to),
                (1, json!(at(0)), &second_has_to),
                (1, json!(at(75)), &second_has_to),
                (1, json!(at(90)), &second_has_to),
                (0, json!(at(29)), &first_has_to),
                (0, json!(at(30)), &first_has_to),
                (2, json!(at(29)), &third_has_to),
                (2, json!(at(28)), &third_has_to),
                (1, Value::Null, &is_required),
            ] {
                let what = format!("{of:?} by {who}: {start}");
                let answer = correct(&w, of, &[lines[line]], start, &by).await;
                let refusal = DbError::BadData(refusal.clone());
                assert_eq!(answer, Err(refusal), "{what}");
                assert_eq!(w.stands(of, record).await?, stood, "{what}");
            }
        }
    }
    Ok(())
}

/// How two records stand.
async fn both_stand(
    w: &World,
    of: Record,
    [one, other]: [Uuid; 2],
) -> TestResult<[(Uuid, Vec<StateLine>); 2]> {
    Ok([w.stands(of, one).await?, w.stands(of, other).await?])
}

/// One update of several lines: the line before each ends with it, two states of one record never
/// begin at once, and where one line is refused, none is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn several_lines_are_corrected_at_once_or_none_is() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    let ada = signed_in(ADA);
    for of in CORRECTED {
        let (one, of_one) = went_through(&w, of, [0, 29, 75]).await?;
        let (other, of_other) = went_through(&w, of, [5, 35, 80]).await?;
        w.0.settle().await;
        w.0.measured.take();
        let (records, lines) = ([one, other], [of_one[1], of_other[1]]);
        assert_eq!(correct(&w, of, &lines, json!(at(12)), &ada).await?, 2);
        let expected = [in_turn(of, [0, 12, 75]), in_turn(of, [5, 12, 80])];
        assert_eq!(both_stand(&w, of, records).await?, expected, "{of:?}");
        let mut measured = w.0.measured.take();
        measured.sort();
        assert_eq!(measured, [one.min(other), one.max(other)], "{of:?}");

        // The other record was not in its first state yet.
        let answer = correct(&w, of, &lines, json!(at(3)), &ada).await;
        assert!(
            matches!(answer, Err(DbError::BadData(_))),
            "{of:?}: {answer:?}"
        );
        let answer = correct(&w, of, &of_one[..2], json!(at(6)), &ada).await;
        let refusal = "Two states of a record cannot start at the same time. Correct when they start one at a time.";
        let refusal = DbError::BadData(refusal.to_string());
        assert_eq!(answer, Err(refusal), "{of:?}");
        assert_eq!(both_stand(&w, of, records).await?, expected, "{of:?}");
        assert!(w.0.measured.take().is_empty(), "{of:?}");
    }
    Ok(())
}

/// Where the end of the line before cannot be written, the correction is not either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_correction_is_written_whole_or_not_at_all() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in CORRECTED {
        let (record, lines) = went_through(&w, of, [0, 29, 75]).await?;
        let [_, (timeline, update, ends_elsewhere), _] = of.writes();
        fail_next(&w.0.pool, timeline, update, &ends_elsewhere).await?;
        let ada = signed_in(ADA);
        let answer = correct(&w, of, &[lines[1]], json!(at(12)), &ada).await;
        assert!(answer.is_err(), "{of:?}: {answer:?}");
        assert!(has_failed(&w.0.pool).await?, "{of:?}");
        assert_eq!(w.stands(of, record).await?, in_turn(of, [0, 29, 75]));

        correct(&w, of, &[lines[1]], json!(at(12)), &ada).await?;
        assert_eq!(w.stands(of, record).await?, in_turn(of, [0, 12, 75]));
    }
    Ok(())
}

/// The end of a line, `milliseconds` before the next one starts, as versions up to March 2025
/// wrote it.
async fn end_a_little_before(w: &World, of: Record, line: Uuid, milliseconds: i64) -> TestResult {
    let timeline = of.timeline().0;
    sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "{timeline}" SET "endsAt" = "endsAt" - INTERVAL '{milliseconds} milliseconds'
           WHERE "_id" = $1"#
    )))
    .bind(line)
    .execute(&w.0.pool)
    .await?;
    Ok(())
}

/// An update that names the start a line has already changes no other line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_that_stays_as_it_is_changes_no_other_line() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in CORRECTED {
        let (record, lines) = went_through(&w, of, [0, 29, 75]).await?;
        end_a_little_before(&w, of, lines[0], 5).await?;
        let stood = w.stands(of, record).await?;
        for (line, start) in lines.into_iter().zip([0, 29, 75]) {
            correct(&w, of, &[line], json!(at(start)), &api_key()).await?;
            assert_eq!(w.stands(of, record).await?, stood, "{of:?}: {start}");
        }
    }
    Ok(())
}

/// A record comes into its next state while somebody corrects when it came into the one before, to
/// a later time than that. The two wait for each other, so whoever is first, each state ends where
/// the next begins, and the record is in the last.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_correction_and_a_new_line_wait_for_each_other() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in CORRECTED {
        for round in 0..6 {
            let (record, lines) = went_through(&w, of, [0, 29, 75]).await?;
            let (timeline, record_column, state_column) = of.timeline();
            w.0.delete(timeline, lines[2]).await?;
            let next = json!({
                "projectId": PROJECT,
                record_column: record,
                state_column: states(of)[2].0,
                "startsAt": at(75),
            });
            let (ada, by_api) = (signed_in(ADA), api_key());
            let (moved, corrected) = tokio::join!(
                w.0.create_row_as(timeline, next, &ada),
                correct(&w, of, &lines[1..2], json!(at(80)), &by_api),
            );
            let what = format!("{of:?} {round}: {moved:?} {corrected:?}");
            assert!(moved.is_ok() || corrected.is_ok(), "{what}");
            let (state, lines) = w.stands(of, record).await?;
            let ends = lines.iter().map(|line| line.2);
            let starts = lines.iter().map(|line| line.1);
            assert!(ends.eq(starts.skip(1).chain([None])), "{what}: {lines:?}");
            let last = lines.last().map(|line| line.0);
            assert_eq!(last, Some(state), "{what}: {lines:?}");
        }
    }
    Ok(())
}

/// Timelines with an overlap and a gap, as a correction left them that did not move the end of the
/// line before, and with a line that never ended. The job has each line end where the next one
/// starts. It leaves alone what is right but for some milliseconds, what may still be on its way,
/// and the lines that a correction put past the last one: nobody can tell when those began.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_corrected_before_is_put_right_by_the_job() -> TestResult {
    let w = ou_testkit::or_skip!(World::new().await?);
    for of in RECORDS {
        let (torn, of_torn) = went_through(&w, of, [0, 12, 75]).await?;
        let torn_times = [(0, Some(29)), (12, Some(60)), (75, None)];
        lay_out(&w, of, of_torn, torn_times).await?;
        let (never_ended, of_never_ended) = went_through(&w, of, [0, 12, 75]).await?;
        let times = [(0, None), (12, Some(75)), (75, None)];
        lay_out(&w, of, of_never_ended, times).await?;

        let (fine, of_fine) = went_through(&w, of, [0, 12, 75]).await?;
        end_a_little_before(&w, of, of_fine[0], 900).await?;
        let (out_of_turn, of_out_of_turn) = went_through(&w, of, [0, 12, 75]).await?;
        let times = [(0, Some(29)), (100, Some(75)), (75, None)];
        lay_out(&w, of, of_out_of_turn, times).await?;
        let (new, of_new) = went_through(&w, of, [0, 12, 75]).await?;
        lay_out(&w, of, of_new, torn_times).await?;
        let written = async |when: &str| {
            let timeline = of.timeline().0;
            sqlx::query(AssertSqlSafe(format!(
                r#"UPDATE "{timeline}" SET "createdAt" = {when} WHERE "_id" = $1"#
            )))
            .bind(of_new[2])
            .execute(&w.0.pool)
            .await
        };
        written("now()").await?;
        let mut as_left = Vec::new();
        for record in [fine, out_of_turn, new] {
            as_left.push(w.stands(of, record).await?);
        }

        w.0.settle().await;
        w.0.measured.take();
        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 2, "{of:?}");
        for record in [torn, never_ended] {
            assert_eq!(w.stands(of, record).await?, in_turn(of, [0, 12, 75]));
        }
        for (record, stood) in [fine, out_of_turn, new].into_iter().zip(as_left) {
            assert_eq!(w.stands(of, record).await?, stood, "{of:?}");
        }
        let measured = w.0.measured.take();
        // An episode has no measurements.
        if CORRECTED.contains(&of) {
            assert!(measured.contains(&torn), "{of:?}: {measured:?}");
            assert!(measured.contains(&never_ended), "{of:?}: {measured:?}");
        }
        assert!(!measured.contains(&fine), "{of:?}: {measured:?}");

        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 0, "{of:?}: once");
        written("now() - interval '3 minutes'").await?;
        assert_eq!(w.run_job(PUT_STATES_RIGHT).await?, 1, "{of:?}: later");
        assert_eq!(w.stands(of, new).await?, in_turn(of, [0, 12, 75]));
    }
    Ok(())
}
