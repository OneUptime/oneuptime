//! Two who put one incident or alert in two episodes at the same moment (#20590). Whoever they
//! are - a person, an API key, a workflow, a new episode with records, a grouping rule - the second
//! waits for the first, and is then decided as if it had come later. Where the project allows
//! several episodes both hold; where it allows one, the second is told which episode keeps the
//! record, and where to change that.

use crate::on_call_world::{
    api_key, member, run_sql, signed_in, Kind, OnCallWorld, Severity, TestResult, ADA, DAN,
    PROJECT, SECRET,
};
use crate::private_records_in_episodes_pg::{grouping_rule, GROUPED};
use crate::two_at_once_pg::wait_until;
use axum::http::{Method, StatusCode};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, DbError, InteractionProps, UserType};
use ou_domain_incidents::grouping::{
    group_record_in_postgres_with_options, GroupingFailure, GroupingOutcome,
};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::state::EpisodeKind;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use uuid::Uuid;

/// Lets each of the project's records of this kind be in one episode, or in several.
async fn allow(w: &OnCallWorld, kind: Kind, one_each: bool) -> TestResult {
    let limit = if kind.is_of_alerts() {
        "limitAlertsToOneEpisode"
    } else {
        "limitIncidentsToOneEpisode"
    };
    run_sql(
        &w.pool,
        format!(r#"UPDATE "Project" SET "{limit}" = {one_each} WHERE "_id" = '{PROJECT}'"#),
    )
    .await
}

/// A record that nobody is paged about, or an episode without any.
async fn open(w: &OnCallWorld, kind: Kind) -> TestResult<Uuid> {
    w.open(kind, Severity::Low, &[]).await
}

/// Puts `record` in `episode`, as the API does for `caller`.
async fn add(
    w: &OnCallWorld,
    kind: Kind,
    [record, episode]: [Uuid; 2],
    caller: &InteractionProps,
) -> Result<(), DbError> {
    let (members, record_column) = kind.membership();
    let (_, episode_column, _) = kind.episode().state_timeline();
    let table = find_table(members).ok_or_else(|| DbError::NotFound(members.to_string()))?;
    let membership = [
        ("projectId", PROJECT),
        (episode_column, episode),
        (record_column, record),
    ];
    let membership = membership.map(|(column, id)| (column.to_string(), json!(id)));
    w.service
        .create(table, Map::from_iter(membership), caller, Vec::new())
        .await?;
    Ok(())
}

/// Has the project's rules group `record`, as they do when it comes.
async fn group(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> Result<GroupingOutcome, GroupingFailure> {
    let kind = if kind.is_of_alerts() {
        EpisodeKind::Alert
    } else {
        EpisodeKind::Incident
    };
    let (outcome, _) =
        group_record_in_postgres_with_options(&w.service, &w.pool, SECRET, kind, PROJECT, record)
            .await?;
    Ok(outcome)
}

/// The episode of a rule that a record went in.
fn joined(outcome: &GroupingOutcome) -> TestResult<Uuid> {
    match outcome {
        GroupingOutcome::CreatedEpisode { episode_id, .. }
        | GroupingOutcome::AddedToExistingEpisode { episode_id, .. } => {
            Ok(Uuid::parse_str(episode_id)?)
        }
        other => Err(format!("the rule put it in no episode: {other:?}").into()),
    }
}

/// What two are told who put `record` in an episode at the same moment. The record's row is held
/// until both wait: the first with its membership written, the second for the first.
async fn at_once<One, Other>(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    first: impl Future<Output = One>,
    second: impl Future<Output = Other>,
) -> TestResult<(One, Other)> {
    on_their_way::finish().await;
    let mut held = w.pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT 1 FROM "{}" WHERE "_id" = $1 FOR UPDATE"#,
        kind.table()
    )))
    .bind(record)
    .execute(&mut *held)
    .await?;
    let until_waiting = async |wanted: i64| {
        wait_until("one more waits for the record", async || {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&w.pool)
            .await?;
            Ok(waiting >= wanted)
        })
        .await
    };
    let (first, second, let_go) = tokio::join!(
        first,
        async {
            until_waiting(1).await?;
            TestResult::Ok(second.await)
        },
        async {
            until_waiting(2).await?;
            held.commit().await?;
            TestResult::Ok(())
        },
    );
    let_go?;
    Ok((first, second?))
}

/// The episodes the record is in, and whether it says of each that it was its first.
async fn memberships(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<BTreeMap<Uuid, bool>> {
    let (members, record_column) = kind.membership();
    let (_, episode_column, _) = kind.episode().state_timeline();
    let memberships: Vec<(Uuid, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{episode_column}", "isFirstMembership" FROM "{members}"
           WHERE "{record_column}" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?;
    Ok(memberships.into_iter().collect())
}

/// What a record or an episode is called.
async fn number(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<String> {
    let column = match kind {
        Kind::Incident => "incidentNumber",
        Kind::Alert => "alertNumber",
        Kind::IncidentEpisode | Kind::AlertEpisode => "episodeNumber",
    };
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r##"SELECT COALESCE("{column}WithPrefix", '#' || "{column}") FROM "{}" WHERE "_id" = $1"##,
        kind.table()
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// What whoever adds `record` is told while `holder` has it and the project allows one episode
/// each.
async fn refusal(w: &OnCallWorld, kind: Kind, record: Uuid, holder: Uuid) -> TestResult<DbError> {
    let episode = number(w, kind.episode(), holder).await?;
    let episode = format!("episode {episode}");
    Ok(refusal_naming(
        kind,
        &number(w, kind, record).await?,
        [&episode, &episode],
    ))
}

fn refusal_naming(kind: Kind, record: &str, [held_in, leave]: [&str; 2]) -> DbError {
    let (subject, rule, switch) = if kind.is_of_alerts() {
        (
            "Alert",
            "an alert",
            "Alerts > Settings > Templates & Fields > Episode Membership",
        )
    } else {
        (
            "Incident",
            "an incident",
            "Incidents > Settings > Fields & Workflow > Episode Membership",
        )
    };
    DbError::BadData(format!(
        "{subject} {record} is already in {held_in}, and {rule} can be in only one episode in this \
         project. Remove it from {leave} first, or turn this off in {switch}."
    ))
}

/// Who puts records in episodes through the API: the Dashboard's people too, and the steps of
/// workflows.
fn callers() -> [(&'static str, InteractionProps); 3] {
    let workflow = InteractionProps {
        user_type: UserType::Workflow,
        user_id: None,
        workflow_id: Some(Uuid::new_v4().to_string()),
        ..signed_in(ADA)
    };
    [
        ("a person", signed_in(ADA)),
        ("an API key", api_key()),
        ("a workflow", workflow),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_adds_at_the_same_moment_the_second_is_decided_as_a_later_one_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for kind in GROUPED {
        let first = open(&w, kind.episode()).await?;
        let second = open(&w, kind.episode()).await?;
        for one_each in [false, true] {
            allow(&w, kind, one_each).await?;
            for (who, caller) in callers() {
                let said = format!("{kind:?}, one episode each: {one_each}, {who}");
                let record = open(&w, kind).await?;
                let (one, other) = at_once(
                    &w,
                    kind,
                    record,
                    add(&w, kind, [record, first], &caller),
                    add(&w, kind, [record, second], &caller),
                )
                .await?;
                assert_eq!(one, Ok(()), "{said}");
                let mut is_in = BTreeMap::from([(first, true)]);
                if one_each {
                    let refusal = refusal(&w, kind, record, first).await?;
                    assert_eq!(other, Err(refusal.clone()), "{said}");
                    let later = add(&w, kind, [record, second], &caller).await;
                    assert_eq!(later, Err(refusal), "{said}");
                } else {
                    assert_eq!(other, Ok(()), "{said}");
                    is_in.insert(second, false);
                }
                assert_eq!(memberships(&w, kind, record).await?, is_in, "{said}");
            }
        }
    }
    Ok(())
}

/// Dan may add to every episode that is not private, and may not know of one that is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_add_names_no_episode_that_its_caller_may_not_see_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let dan = member(DAN, &["ProjectMember"]);
    for kind in GROUPED {
        allow(&w, kind, true).await?;
        let private = open(&w, kind.episode()).await?;
        run_sql(
            &w.pool,
            format!(
                r#"UPDATE "{}" SET "isPrivate" = TRUE WHERE "_id" = '{private}'"#,
                kind.episode().table()
            ),
        )
        .await?;
        let public = open(&w, kind.episode()).await?;
        let record = open(&w, kind).await?;
        let (one, other) = at_once(
            &w,
            kind,
            record,
            add(&w, kind, [record, private], &InteractionProps::root()),
            add(&w, kind, [record, public], &dan),
        )
        .await?;
        assert_eq!(one, Ok(()), "{kind:?}");
        let named = number(&w, kind, record).await?;
        let refusal = refusal_naming(kind, &named, ["another episode", "that episode"]);
        assert_eq!(other, Err(refusal.clone()), "{kind:?}");
        let later = add(&w, kind, [record, public], &dan).await;
        assert_eq!(later, Err(refusal), "{kind:?}");
    }
    Ok(())
}

/// Add Incidents and Add Alerts of an episode's page answer for each record they were asked to add.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episodes_page_answers_for_a_record_that_somebody_else_adds_meanwhile_pg() -> TestResult
{
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (kind, path, records, only_one) in [
        (
            Kind::Incident,
            "/incident-episode-member/add-incidents",
            "incidentIds",
            "Already in another episode. An incident can be in only one episode in this project.",
        ),
        (
            Kind::Alert,
            "/alert-episode-member/add-alerts",
            "alertIds",
            "Already in another episode. An alert can be in only one episode in this project.",
        ),
    ] {
        let (_, episode_column, _) = kind.episode().state_timeline();
        let add = async |record: Uuid, episode: Uuid| -> TestResult<Value> {
            let body = json!({ episode_column: episode, records: [record] });
            let (status, answer) = w.send(ADA, Method::POST, path, Some(&body)).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            Ok(answer)
        };
        let first = open(&w, kind.episode()).await?;
        let second = open(&w, kind.episode()).await?;
        for (one_each, to, answered) in [
            (false, second, "added"),
            (true, second, "notAdded"),
            (false, first, "alreadyInEpisode"),
            (true, first, "alreadyInEpisode"),
        ] {
            let said = format!("{kind:?}, one episode each: {one_each}, {answered}");
            allow(&w, kind, one_each).await?;
            let record = open(&w, kind).await?;
            let (one, other) =
                at_once(&w, kind, record, add(record, first), add(record, to)).await?;
            let answer = |field: &str, said_of_it: Value| {
                let mut answer = json!({ "added": [], "alreadyInEpisode": [], "notAdded": [] });
                answer[field] = json!([said_of_it]);
                answer
            };
            assert_eq!(one?, answer("added", json!(record)), "{said}");
            let said_of_it = if answered == "notAdded" {
                json!({ "id": record, "reason": only_one })
            } else {
                json!(record)
            };
            assert_eq!(other?, answer(answered, said_of_it), "{said}");
            let mut is_in = BTreeMap::from([(first, true)]);
            if answered == "added" {
                is_in.insert(second, false);
            }
            assert_eq!(memberships(&w, kind, record).await?, is_in, "{said}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_and_somebody_who_add_one_record_at_the_same_moment_wait_for_each_other_pg(
) -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let ada = signed_in(ADA);
    for kind in GROUPED {
        let by_hand = open(&w, kind.episode()).await?;
        let mut cases = Vec::new();
        for one_each in [false, true] {
            for is_rule_first in [false, true] {
                cases.push((one_each, is_rule_first, open(&w, kind).await?));
            }
        }
        // It is asked of these records below, and of every other as it comes.
        grouping_rule(&w, kind, [None, None], 1, &[]).await?;
        for (one_each, is_rule_first, record) in cases {
            let said =
                format!("{kind:?}, one episode each: {one_each}, rule first: {is_rule_first}");
            allow(&w, kind, one_each).await?;
            let (add, group) = (
                add(&w, kind, [record, by_hand], &ada),
                group(&w, kind, record),
            );
            let is_in = if is_rule_first {
                let (grouped, added) = at_once(&w, kind, record, group, add).await?;
                let of_rule = joined(&grouped?)?;
                if one_each {
                    let refusal = refusal(&w, kind, record, of_rule).await?;
                    assert_eq!(added, Err(refusal), "{said}");
                    BTreeMap::from([(of_rule, true)])
                } else {
                    assert_eq!(added, Ok(()), "{said}");
                    BTreeMap::from([(of_rule, true), (by_hand, false)])
                }
            } else {
                let (added, grouped) = at_once(&w, kind, record, add, group).await?;
                assert_eq!(added, Ok(()), "{said}");
                if one_each {
                    let episode_id = by_hand.to_string();
                    let held = GroupingOutcome::HeldByEpisode { episode_id };
                    assert_eq!(grouped, Ok(held), "{said}");
                    BTreeMap::from([(by_hand, true)])
                } else {
                    BTreeMap::from([(by_hand, true), (joined(&grouped?)?, false)])
                }
            };
            assert_eq!(memberships(&w, kind, record).await?, is_in, "{said}");
        }
    }
    Ok(())
}

/// A rule that opens an episode for two counts neither what is in an episode nor what somebody puts
/// in one while it counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_put_in_an_episode_waits_for_no_rule_any_more_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for kind in GROUPED {
        let by_hand = open(&w, kind.episode()).await?;
        let comes = open(&w, kind).await?;
        let rule = grouping_rule(&w, kind, [None, None], 2, &[]).await?;
        let waits = open(&w, kind).await?;
        let (added, grouped) = at_once(
            &w,
            kind,
            waits,
            add(&w, kind, [waits, by_hand], &signed_in(ADA)),
            group(&w, kind, comes),
        )
        .await?;
        assert_eq!(added, Ok(()), "{kind:?}");
        let alone = GroupingOutcome::WaitingForMinimumCount {
            rule_id: rule.to_string(),
            buffered_count: 1,
            minimum_count: 2,
        };
        assert_eq!(grouped, Ok(alone), "{kind:?}");
        let is_in = BTreeMap::from([(by_hand, true)]);
        assert_eq!(memberships(&w, kind, waits).await?, is_in, "{kind:?}");
        assert_eq!(memberships(&w, kind, comes).await?, BTreeMap::new());
    }
    Ok(())
}

/// An episode that is made with a record in it, while somebody puts the record in another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_made_with_a_record_has_it_beside_another_made_meanwhile_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let ada = signed_in(ADA);
    for kind in GROUPED {
        let by_hand = open(&w, kind.episode()).await?;
        let to_add = format!("{}IdsToAdd", kind.slug());
        for is_made_first in [false, true] {
            let record = open(&w, kind).await?;
            let make = async {
                let row = json!({ "projectId": PROJECT, "title": "Payments are slow" });
                let mut episode = CreateBy::new(serde_json::from_value(row)?, ada.clone());
                episode
                    .misc_data_props
                    .insert(to_add.clone(), json!([record]));
                let table = find_table(kind.episode().table()).ok_or("no such table")?;
                let made = w.service.create_with(table, episode).await?;
                let id = made.record.get("_id").and_then(Value::as_str);
                TestResult::Ok(Uuid::parse_str(id.ok_or("the episode has no ID")?)?)
            };
            let add = add(&w, kind, [record, by_hand], &ada);
            let (made, added) = if is_made_first {
                at_once(&w, kind, record, make, add).await?
            } else {
                let (added, made) = at_once(&w, kind, record, add, make).await?;
                (made, added)
            };
            let said = format!("{kind:?}, made first: {is_made_first}");
            assert_eq!(added, Ok(()), "{said}");
            let is_in = BTreeMap::from([(made?, is_made_first), (by_hand, !is_made_first)]);
            assert_eq!(memberships(&w, kind, record).await?, is_in, "{said}");
        }
    }
    Ok(())
}
