//! An incident, an alert or an episode says who acknowledged it, and since when, as its state
//! timeline does (#21627). Their lists show it and find those of one person by it.

use crate::episodes_with_their_records_pg::settle_episodes;
use crate::on_call_world::{
    api_key, run_sql, signed_in, workflow, Kind, OnCallWorld, Severity, State, TestResult, ADA,
    BOB, CAT, PROJECT,
};
use crate::rules_on_change_pg::object;
use crate::state_moves_pg::{World, PUT_STATES_RIGHT};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_db_pg::{find_table, CreateBy, InteractionProps};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::time::Duration as StdDuration;
use tokio::time::timeout;
use uuid::Uuid;

const NOBODY: &str = "nobody";

/// Longer than anything here takes that nobody holds up.
const SOON: StdDuration = StdDuration::from_secs(60);

/// What the record says: who acknowledged it, and which line of its timeline that was, from 1.
async fn said(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<String> {
    let (table, (timeline, record_column, _)) = (kind.table(), kind.state_timeline());
    type Row = (
        Option<String>,
        Option<Uuid>,
        Option<String>,
        Option<DateTime<Utc>>,
        Vec<DateTime<Utc>>,
    );
    let (name, user_id, actor, at, lines): Row = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT split_part(person."name", ' ', 1), record."acknowledgedByUserId",
                  record."acknowledgedByActorType", record."acknowledgedAt",
                  ARRAY(SELECT line."startsAt" FROM "{timeline}" line
                        WHERE line."{record_column}" = record."_id" AND line."deletedAt" IS NULL
                        ORDER BY line."startsAt")
           FROM "{table}" record
           LEFT JOIN "User" person ON person."_id" = record."acknowledgedByUserId"
           WHERE record."_id" = $1"#
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?;
    let Some(at) = at else {
        assert_eq!((user_id, actor), (None, None), "{kind:?}");
        return Ok(NOBODY.to_string());
    };
    let line = lines.iter().position(|starts_at| *starts_at == at);
    let line = line.ok_or_else(|| format!("{kind:?}: no line starts at {at}: {lines:?}"))? + 1;
    let who = name.or(user_id.map(|id| id.to_string()));
    Ok(format!(
        "{} ({}), line {line}",
        who.as_deref().unwrap_or("no person"),
        actor.as_deref().unwrap_or("?")
    ))
}

/// Asserts what each record says, and that the job writes the same on those that say nothing yet,
/// as the release before this column left them.
async fn assert_said(world: &World, expected: &[(Kind, Uuid, &str)]) -> TestResult {
    let w = &world.0;
    for &(kind, record, by) in expected {
        assert_eq!(said(w, kind, record).await?, by, "{kind:?}");
    }
    for kind in Kind::ALL {
        let forget = format!(
            r#"UPDATE "{}" SET "acknowledgedAt" = NULL, "acknowledgedByUserId" = NULL,
                   "acknowledgedByActorType" = NULL"#,
            kind.table()
        );
        run_sql(&w.pool, forget).await?;
    }
    assert_eq!(world.run_job(PUT_STATES_RIGHT).await?, 0);
    for &(kind, record, by) in expected {
        assert_eq!(said(w, kind, record).await?, by, "{kind:?}: by the job");
    }
    Ok(())
}

async fn open(w: &OnCallWorld, kind: Kind) -> TestResult<Uuid> {
    w.open(kind, Severity::Critical, &[]).await
}

/// The lines of the record's timeline, the first first.
async fn line_ids(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<Uuid>> {
    let (timeline, record_column, _) = kind.state_timeline();
    Ok(sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{timeline}" WHERE "{record_column}" = $1 AND "deletedAt" IS NULL
           ORDER BY "startsAt""#
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// An AI assistant that acts for Ada.
fn assistant() -> InteractionProps {
    InteractionProps {
        mcp_oauth_grant_id: Some(Uuid::new_v4().to_string()),
        mcp_client_name: Some("Claude".to_string()),
        ..signed_in(ADA)
    }
}

/// Whoever moved the record out of its open states acknowledged it. That it moves on, by whomever,
/// is no new acknowledgement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_says_who_acknowledged_it_and_since_when() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let mut records = Vec::new();
    for kind in Kind::ALL {
        let left_open = open(w, kind).await?;
        records.push((kind, left_open, NOBODY));

        let record = open(w, kind).await?;
        assert_eq!(said(w, kind, record).await?, NOBODY, "{kind:?}");
        let by_ada = "Ada (User), line 2";
        for (state, person) in [
            (State::Acknowledged, ADA),
            (State::Investigating, BOB),
            (State::Resolved, CAT),
        ] {
            w.move_to(kind, record, state, &signed_in(person)).await?;
            assert_eq!(said(w, kind, record).await?, by_ada, "{kind:?}: {state:?}");
        }
        records.push((kind, record, by_ada));

        // A state of the project's own, after Acknowledged, counts as that.
        let record = open(w, kind).await?;
        w.move_to(kind, record, State::Investigating, &signed_in(BOB))
            .await?;
        records.push((kind, record, "Bob (User), line 2"));

        for (props, by) in [
            (assistant(), "Ada (McpClient), line 2"),
            (api_key(), "no person (ApiKey), line 2"),
            (workflow(), "no person (Workflow), line 2"),
            (InteractionProps::root(), "no person (System), line 2"),
        ] {
            let record = open(w, kind).await?;
            w.move_to(kind, record, State::Acknowledged, &props).await?;
            records.push((kind, record, by));
        }
    }
    w.settle().await;
    assert_said(&world, &records).await
}

/// A person who resolves a record that nobody had acknowledged has dealt with it. When a monitor, an
/// API key or a workflow resolves it, nobody acknowledged it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_person_acknowledges_a_record_by_resolving_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let mut records = Vec::new();
    for kind in Kind::ALL {
        for (props, by) in [
            (signed_in(ADA), "Ada (User), line 2"),
            (assistant(), "Ada (McpClient), line 2"),
            (api_key(), NOBODY),
            (workflow(), NOBODY),
            (InteractionProps::root(), NOBODY),
        ] {
            let record = open(w, kind).await?;
            w.move_to(kind, record, State::Resolved, &props).await?;
            records.push((kind, record, by));
        }
    }
    w.settle().await;
    assert_said(&world, &records).await
}

/// The API, Terraform and a step of a workflow change the state with the rest of the record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_changes_the_state_with_the_record_acknowledged_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let mut records = Vec::new();
    for kind in Kind::ALL {
        for (props, by) in [
            (signed_in(ADA), "Ada (User), line 2"),
            (api_key(), "no person (ApiKey), line 2"),
            (workflow(), "no person (Workflow), line 2"),
        ] {
            let record = open(w, kind).await?;
            let change = json!({ kind.state_column(): kind.state(State::Acknowledged) });
            let table = find_table(kind.table()).ok_or("no such table")?;
            w.service
                .update_one_by_id(table, record, object(change), None, &props)
                .await?;
            records.push((kind, record, by));
        }
    }
    w.settle().await;
    assert_said(&world, &records).await
}

/// Its first line is OneUptime's own. Whoever declared it acknowledged it with that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_creates_a_record_acknowledged_has_acknowledged_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let mut records = Vec::new();
    for kind in Kind::ALL {
        for (state, props, by) in [
            (State::Acknowledged, signed_in(ADA), "Ada (User), line 1"),
            (State::Resolved, signed_in(ADA), "Ada (User), line 1"),
            (State::Resolved, api_key(), NOBODY),
            (
                State::Acknowledged,
                InteractionProps::root(),
                "no person (System), line 1",
            ),
        ] {
            let record = json!({
                "projectId": PROJECT,
                "title": "Checkout down",
                kind.severity_column(): kind.severity(Severity::Critical),
                kind.state_column(): kind.state(state),
            });
            let record = w.create_row_as(kind.table(), record, &props).await?;
            records.push((kind, record, by));
        }
    }
    w.settle().await;
    assert_said(&world, &records).await
}

/// People add what they did earlier to a State Timeline, correct when it was, and take out what
/// was a mistake. The record says what the timeline does from then on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_corrected_timeline_says_who_it_was() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let mut records = Vec::new();
    for kind in Kind::ALL {
        let (timeline, record_column, state_column) = kind.state_timeline();
        let record = open(w, kind).await?;
        let an_hour_ago = format!(
            r#"UPDATE "{timeline}" SET "startsAt" = "startsAt" - interval '1 hour'
               WHERE "{record_column}" = '{record}'"#
        );
        run_sql(&w.pool, an_hour_ago).await?;
        w.move_to(kind, record, State::Investigating, &signed_in(ADA))
            .await?;
        assert_eq!(said(w, kind, record).await?, "Ada (User), line 2");

        // Bob had acknowledged it before that.
        let earlier = Utc::now().trunc_subsecs(3) - Duration::minutes(30);
        let line = json!({
            "projectId": PROJECT,
            record_column: record,
            state_column: kind.state(State::Acknowledged),
            "startsAt": earlier,
        });
        let line = w.create_row_as(timeline, line, &signed_in(BOB)).await?;
        assert_eq!(said(w, kind, record).await?, "Bob (User), line 2");
        let earlier = json!({ "startsAt": earlier - Duration::minutes(10) });
        w.change(timeline, line, earlier).await?;
        assert_eq!(said(w, kind, record).await?, "Bob (User), line 2");

        // He had not.
        w.delete(timeline, line).await?;
        assert_eq!(said(w, kind, record).await?, "Ada (User), line 2");
        let lines = line_ids(w, kind, record).await?;
        w.delete(timeline, lines[1]).await?;
        assert_eq!(said(w, kind, record).await?, NOBODY, "{kind:?}: open again");
        w.settle().await;

        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        records.push((kind, record, "Cat (User), line 2"));
    }
    w.settle().await;
    assert_said(&world, &records).await
}

/// The records of an episode, and the alerts linked to an incident, move with it: whoever has the
/// one has the others. Nobody is asked for their own pages about these as if they had answered
/// them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_moves_along_with_a_record_names_who_moved_that_one() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    run_sql(
        &w.pool,
        r#"UPDATE "Project" SET "acknowledgeLinkedAlertsWhenIncidentAcknowledged" = true,
               "resolveLinkedAlertsWhenIncidentResolved" = true"#
            .to_string(),
    )
    .await?;
    w.notify(ADA, 0).await?;
    let policy = w.policy("Checkout", &[(&[ADA], 30)]).await?;
    let mut records = Vec::new();
    for member in [Kind::Incident, Kind::Alert] {
        let episode_kind = member.episode();
        for (props, by) in [
            (signed_in(ADA), "Ada (User), line 2"),
            (api_key(), "no person (ApiKey), line 2"),
        ] {
            let paged = w.open(member, Severity::Critical, &[policy]).await?;
            assert_eq!(w.wait_for_people(member, paged, 1).await?, ["Ada"]);
            let members = [paged, open(w, member).await?];
            let episode = w.open_episode_of(member, &members, &[]).await?;
            w.settle().await;
            w.move_to(episode_kind, episode, State::Acknowledged, &props)
                .await?;
            w.settle().await;
            records.push((episode_kind, episode, by));
            records.extend(members.map(|record| (member, record, by)));
            let pages = w.pages(member, paged).await?;
            assert_eq!(pages.len(), 1, "{member:?}: {pages:?}");
            assert_eq!(pages[0].answered_by, None, "{member:?}: {pages:?}");
        }
    }

    let link = |incident: Uuid, alert: Uuid| json!({ "projectId": PROJECT, "incidentId": incident, "alertId": alert });
    let incident = open(w, Kind::Incident).await?;
    let linked = open(w, Kind::Alert).await?;
    w.create_row("IncidentAlert", link(incident, linked))
        .await?;
    w.move_to(
        Kind::Incident,
        incident,
        State::Acknowledged,
        &signed_in(BOB),
    )
    .await?;
    w.settle().await;
    let linked_later = open(w, Kind::Alert).await?;
    w.create_row("IncidentAlert", link(incident, linked_later))
        .await?;
    w.settle().await;
    // Resolving it says nothing new of those that were acknowledged.
    w.move_to(Kind::Incident, incident, State::Resolved, &signed_in(CAT))
        .await?;
    w.settle().await;
    let linked_last = open(w, Kind::Alert).await?;
    w.create_row("IncidentAlert", link(incident, linked_last))
        .await?;
    w.settle().await;
    assert_eq!(
        w.moved_by(Kind::Alert, linked, State::Resolved).await?,
        [Some(CAT)]
    );
    for (alert, by) in [
        (linked, "Bob (User), line 2"),
        (linked_later, "Bob (User), line 2"),
        (linked_last, "Cat (User), line 2"),
    ] {
        records.push((Kind::Alert, alert, by));
    }
    assert_said(&world, &records).await
}

/// OneUptime acknowledges an episode once every record in it is: whoever acknowledged the last of
/// them has it all. Their own page about the episode is none that they answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_episode_names_who_acknowledged_the_last_of_its_records() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    w.notify(BOB, 0).await?;
    let policy = w.policy("Checkout", &[(&[BOB], 30)]).await?;
    let mut records = Vec::new();
    for member in [Kind::Alert, Kind::Incident] {
        let kind = member.episode();
        let members = [open(w, member).await?, open(w, member).await?];
        let episode = w.open_episode_of(member, &members, &[policy]).await?;
        assert_eq!(w.wait_for_people(kind, episode, 1).await?, ["Bob"]);
        w.settle().await;
        for (record, person) in members.into_iter().zip([ADA, BOB]) {
            w.move_to(member, record, State::Acknowledged, &signed_in(person))
                .await?;
            w.settle().await;
        }
        records.push((kind, episode, "Bob (User), line 2"));
        let pages = w.pages(kind, episode).await?;
        assert_eq!(pages.len(), 1, "{kind:?}: {pages:?}");
        assert_eq!(pages[0].answered_by, None, "{kind:?}: {pages:?}");

        // The other one is gone, and the job that runs every minute finds that nothing is left.
        let members = [open(w, member).await?, open(w, member).await?];
        let episode = w.open_episode_of(member, &members, &[]).await?;
        w.move_to(member, members[0], State::Acknowledged, &signed_in(CAT))
            .await?;
        w.settle().await;
        assert_eq!(said(w, kind, episode).await?, NOBODY, "{kind:?}");
        w.delete(member.table(), members[1]).await?;
        settle_episodes(w, member).await?;
        records.push((kind, episode, "Cat (User), line 2"));

        // Its records are resolved, and it is with them: nobody acknowledged it.
        let member_alone = open(w, member).await?;
        let episode = w.open_episode_of(member, &[member_alone], &[]).await?;
        w.move_to(
            member,
            member_alone,
            State::Resolved,
            &InteractionProps::root(),
        )
        .await?;
        w.settle().await;
        settle_episodes(w, member).await?;
        let state = w.state_of(kind, episode).await?;
        assert_eq!(state, Some(kind.state(State::Resolved)), "{kind:?}");
        records.push((kind, episode, NOBODY));
    }
    assert_said(&world, &records).await
}

/// A grouping rule opens an episode again when another alert comes: it waits for somebody anew.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reopened_episode_waits_for_somebody_anew() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let mut records = Vec::new();
    for kind in [Kind::IncidentEpisode, Kind::AlertEpisode] {
        let (timeline, record_column, state_column) = kind.state_timeline();
        let episode = open(w, kind).await?;
        w.move_to(kind, episode, State::Resolved, &signed_in(ADA))
            .await?;
        assert_eq!(said(w, kind, episode).await?, "Ada (User), line 2");
        let line = json!({
            "projectId": PROJECT,
            record_column: episode,
            state_column: kind.state(State::Created),
        });
        let mut create_by = CreateBy::new(object(line), InteractionProps::root());
        create_by.misc_data_props = object(json!({ "isGroupingRuleReopen": true }));
        let timeline = find_table(timeline).ok_or("no such table")?;
        w.service.create_with(timeline, create_by).await?;
        w.settle().await;
        assert_eq!(said(w, kind, episode).await?, NOBODY, "{kind:?}");
        w.move_to(kind, episode, State::Acknowledged, &signed_in(BOB))
            .await?;
        records.push((kind, episode, "Bob (User), line 4"));
    }
    w.settle().await;
    assert_said(&world, &records).await
}

/// The job fills in what the records from before the release lack. It holds nobody up, waits for
/// nobody, and is no change of the record that anybody made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_job_leaves_a_record_that_somebody_is_changing() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let kind = Kind::Alert;
    let [held, other] = [open(w, kind).await?, open(w, kind).await?];
    for alert in [held, other] {
        w.move_to(kind, alert, State::Acknowledged, &signed_in(ADA))
            .await?;
    }
    w.settle().await;
    run_sql(
        &w.pool,
        r#"UPDATE "Alert" SET "acknowledgedAt" = NULL, "acknowledgedByUserId" = NULL,
               "acknowledgedByActorType" = NULL"#
            .to_string(),
    )
    .await?;
    let changed = r#"SELECT "updatedAt", "version" FROM "Alert" ORDER BY "_id""#;
    let before: Vec<(DateTime<Utc>, i32)> = sqlx::query_as(changed).fetch_all(&w.pool).await?;

    let mut somebody = w.pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "Alert" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(held)
        .execute(&mut *somebody)
        .await?;
    timeout(SOON, world.run_job(PUT_STATES_RIGHT)).await??;
    let by_ada = "Ada (User), line 2";
    assert_eq!(said(w, kind, held).await?, NOBODY);
    assert_eq!(said(w, kind, other).await?, by_ada);
    somebody.rollback().await?;
    world.run_job(PUT_STATES_RIGHT).await?;
    assert_eq!(said(w, kind, held).await?, by_ada);
    let after: Vec<(DateTime<Utc>, i32)> = sqlx::query_as(changed).fetch_all(&w.pool).await?;
    assert_eq!(after, before);
    Ok(())
}

/// Who acknowledged a record is not a request's to say, as who created it is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_request_says_who_acknowledged_a_record() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let w = &world.0;
    let ada = signed_in(ADA);
    let claim = json!({
        "acknowledgedAt": "2024-01-15T09:35:00.000Z",
        "acknowledgedByUserId": BOB,
        "acknowledgedByActorType": "User",
    });
    let with_claim = |mut data: Value| {
        for (column, value) in claim.as_object().into_iter().flatten() {
            data[column] = value.clone();
        }
        data
    };
    for kind in Kind::ALL {
        let record = with_claim(json!({
            "projectId": PROJECT,
            "title": "Checkout down",
            kind.severity_column(): kind.severity(Severity::Critical),
        }));
        let record = w.create_row_as(kind.table(), record, &ada).await?;
        assert_eq!(said(w, kind, record).await?, NOBODY, "{kind:?}: created");

        let table = find_table(kind.table()).ok_or("no such table")?;
        let change = object(with_claim(json!({ "title": "Checkout is slow" })));
        w.service
            .update_one_by_id(table, record, change, None, &ada)
            .await?;
        assert_eq!(said(w, kind, record).await?, NOBODY, "{kind:?}: changed");
        let refused = w
            .service
            .update_one_by_id(table, record, object(claim.clone()), None, &ada)
            .await;
        let refusal = refused.err().map(|error| error.to_string());
        let refusal = refusal.unwrap_or_default();
        assert!(
            refusal.contains("are recorded by OneUptime and cannot be changed."),
            "{kind:?}: {refusal}"
        );
    }
    w.settle().await;
    Ok(())
}
