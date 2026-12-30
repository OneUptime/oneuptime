//! An incident and its linked alerts stay in step as the guide "Linked alerts" says (#17650): an
//! alert that another open incident tracks stays open, only an alert that is resolved resolves its
//! incident, nobody waits until all alerts have moved, and no owner is told of a move that
//! OneUptime makes.

use crate::alert_incident_rules_pg::refuse_rows;
use crate::grouping_rule_episodes_pg::{
    create, execute, on_a_deep_stack, seed, service, ALERT_SEVERITY, INCIDENT_SEVERITY, PROJECT,
};
use crate::rule_patterns_pg::row;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgService};
use ou_domain_incidents::on_their_way;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A project whose incidents and alerts are created, acknowledged, resolved and then closed.
struct World {
    pool: PgPool,
    service: PgService,
    project: Uuid,
}

/// The state a record is in now, why, and whether nobody has to tell its owners of it any more.
#[derive(Debug, PartialEq, Eq)]
struct Now {
    state: String,
    root_cause: Option<String>,
    is_owner_notified: bool,
}

/// The columns of a record and of its state in the timeline of its `kind`.
fn columns_of(kind: &str) -> [&'static str; 2] {
    match kind {
        "Incident" => ["incidentId", "incidentStateId"],
        "IncidentEpisode" => ["incidentEpisodeId", "incidentStateId"],
        "Alert" => ["alertId", "alertStateId"],
        _ => ["alertEpisodeId", "alertStateId"],
    }
}

fn state_table(kind: &str) -> &'static str {
    if kind.starts_with("Incident") {
        "IncidentState"
    } else {
        "AlertState"
    }
}

impl World {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        seed(pool).await?;
        execute(
            pool,
            r#"UPDATE "Project" SET "incidentNumberPrefix" = 'INC-'"#,
        )
        .await?;
        let project = PROJECT.parse()?;
        for table in ["IncidentState", "AlertState"] {
            for (order, name) in [(2, "Acknowledged"), (3, "Resolved"), (4, "Closed")] {
                let state = json!({ "name": name, "color": "#00ff00", "order": order,
                    "isAcknowledgedState": name == "Acknowledged",
                    "isResolvedState": name == "Resolved" });
                row(pool, table, Some(&project), state).await?;
            }
        }
        Ok(Self {
            pool: pool.clone(),
            service: service(pool, &Default::default(), &Default::default())?,
            project,
        })
    }

    /// The project's switches: alerts are acknowledged with their incident, are resolved with it,
    /// and resolve it with the last of them.
    async fn switches(
        &self,
        acknowledge: bool,
        resolve: bool,
        resolve_incident: bool,
    ) -> TestResult {
        execute(
            &self.pool,
            &format!(
                r#"UPDATE "Project"
                   SET "acknowledgeLinkedAlertsWhenIncidentAcknowledged" = {acknowledge},
                       "resolveLinkedAlertsWhenIncidentResolved" = {resolve},
                       "resolveIncidentWhenAllLinkedAlertsResolved" = {resolve_incident}"#
            ),
        )
        .await
    }

    async fn incident(&self, more: Value) -> TestResult<Uuid> {
        let mut incident = json!({ "projectId": self.project, "title": "Checkout is down",
            "incidentSeverityId": INCIDENT_SEVERITY });
        for (column, value) in more.as_object().into_iter().flatten() {
            incident[column] = value.clone();
        }
        Ok(create(&self.service, "Incident", incident).await?.parse()?)
    }

    /// An alert that is linked to the incidents, one after the other.
    async fn alert_of(&self, incidents: &[Uuid]) -> TestResult<Uuid> {
        let alert = json!({ "projectId": self.project, "title": "Many errors",
            "alertSeverityId": ALERT_SEVERITY });
        let alert = create(&self.service, "Alert", alert).await?.parse()?;
        for incident in incidents {
            self.link(*incident, alert).await?;
        }
        Ok(alert)
    }

    async fn link(&self, incident: Uuid, alert: Uuid) -> TestResult<Uuid> {
        let link = json!({ "projectId": self.project, "incidentId": incident, "alertId": alert });
        Ok(create(&self.service, "IncidentAlert", link)
            .await?
            .parse()?)
    }

    async fn delete(&self, table: &str, id: Uuid) -> TestResult {
        let table = find_table(table).ok_or("no table")?;
        let root = InteractionProps::root();
        let deleted = self.service.delete_one_by_id(table, id, false, &root);
        assert_eq!(deleted.await?, 1);
        on_their_way::finish().await;
        Ok(())
    }

    /// Moves a record into a state, and answers as soon as whoever moves it gets an answer.
    async fn start_to_move(&self, kind: &str, record: Uuid, state: &str) -> TestResult {
        let states = state_table(kind);
        let state: Uuid = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{states}" WHERE "projectId" = $1 AND "name" = $2"#
        )))
        .bind(self.project)
        .bind(state)
        .fetch_one(&self.pool)
        .await?;
        let [of_record, of_state] = columns_of(kind);
        let change = json!({ "projectId": self.project, of_record: record, of_state: state });
        create(&self.service, &format!("{kind}StateTimeline"), change).await?;
        Ok(())
    }

    /// Moves a record into a state, and waits for what follows it.
    async fn moves(&self, kind: &str, record: Uuid, state: &str) -> TestResult {
        self.start_to_move(kind, record, state).await?;
        on_their_way::finish().await;
        Ok(())
    }

    async fn now(&self, kind: &str, record: Uuid) -> TestResult<Now> {
        let states = state_table(kind);
        let [of_record, of_state] = columns_of(kind);
        let now: (String, Option<String>, bool) = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT state."name", change."rootCause", change."isOwnerNotified"
               FROM "{kind}StateTimeline" change
               JOIN "{states}" state ON state."_id" = change."{of_state}"
               WHERE change."{of_record}" = $1 AND change."endsAt" IS NULL"#
        )))
        .bind(record)
        .fetch_one(&self.pool)
        .await?;
        let (state, root_cause, is_owner_notified) = now;
        Ok(Now {
            state,
            root_cause,
            is_owner_notified,
        })
    }

    async fn state(&self, kind: &str, record: Uuid) -> TestResult<String> {
        Ok(self.now(kind, record).await?.state)
    }

    /// How many alerts moved with an incident, as its feed says it.
    async fn told_of_alerts(&self, incident: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
               WHERE "incidentId" = $1 AND "feedInfoInMarkdown" LIKE '%linked alert%'
               ORDER BY "createdAt""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[test]
fn an_alert_of_two_open_incidents_is_resolved_with_the_last_of_them_pg() -> TestResult {
    on_a_deep_stack(an_alert_of_two_open_incidents)
}

async fn an_alert_of_two_open_incidents() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    for (acknowledges, held, [first_number, second_number]) in [
        (true, "Acknowledged", ["INC-1", "INC-2"]),
        (false, "Created", ["INC-3", "INC-4"]),
    ] {
        world.switches(acknowledges, true, true).await?;
        let first = world.incident(json!({})).await?;
        let second = world.incident(json!({})).await?;
        let alert = world.alert_of(&[first, second]).await?;
        let of_first = format!("Acknowledged because linked Incident {first_number} was resolved.");

        // The second one still tracks it, and is not resolved by it either.
        world.moves("Incident", first, "Resolved").await?;
        let now = world.now("Alert", alert).await?;
        assert_eq!(now.state, held);
        assert_eq!(world.state("Incident", second).await?, "Created");
        if acknowledges {
            assert_eq!(now.root_cause.as_deref(), Some(of_first.as_str()));
        }

        // Neither is an alert of the second resolved that is linked to the first now.
        let later = world.alert_of(&[second, first]).await?;
        assert_eq!(world.state("Alert", later).await?, held);
        // One that nobody else tracks is.
        let alone = world.alert_of(&[first]).await?;
        assert_eq!(world.state("Alert", alone).await?, "Resolved");

        world.moves("Incident", second, "Resolved").await?;
        for alert in [alert, later] {
            let expected = Now {
                state: "Resolved".to_string(),
                root_cause: Some(format!(
                    "Resolved because linked Incident {second_number} was resolved."
                )),
                is_owner_notified: true,
            };
            assert_eq!(world.now("Alert", alert).await?, expected);
        }
    }

    // Both are resolved at once.
    let first = world.incident(json!({})).await?;
    let second = world.incident(json!({})).await?;
    let alert = world.alert_of(&[first, second]).await?;
    tokio::try_join!(
        world.start_to_move("Incident", first, "Resolved"),
        world.start_to_move("Incident", second, "Resolved"),
    )?;
    on_their_way::finish().await;
    assert_eq!(world.state("Alert", alert).await?, "Resolved");
    Ok(())
}

#[test]
fn only_an_alert_that_is_resolved_resolves_its_incident_pg() -> TestResult {
    on_a_deep_stack(only_an_alert_that_is_resolved)
}

async fn only_an_alert_that_is_resolved() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    world.switches(true, true, true).await?;
    for (more, subscribers) in [
        (json!({}), "Pending"),
        // Nobody was told of these.
        (json!({ "isPrivate": true }), "Skipped"),
        (
            json!({ "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": false }),
            "Skipped",
        ),
    ] {
        let incident = world.incident(more).await?;
        let resolved = world.alert_of(&[incident]).await?;
        let deleted = world.alert_of(&[incident]).await?;
        let open = world.alert_of(&[]).await?;
        let link = world.link(incident, open).await?;
        world.moves("Alert", resolved, "Resolved").await?;

        // Every alert that it has left is resolved, but none was just now.
        world.delete("Alert", deleted).await?;
        world.delete("IncidentAlert", link).await?;
        assert_eq!(world.state("Incident", incident).await?, "Created");
        world.moves("Alert", resolved, "Closed").await?;
        assert_eq!(world.state("Incident", incident).await?, "Created");

        world.link(incident, open).await?;
        world.moves("Alert", open, "Resolved").await?;
        let because = "Resolved automatically because all linked alerts were resolved.";
        let expected = Now {
            state: "Resolved".to_string(),
            root_cause: Some(because.to_string()),
            is_owner_notified: false,
        };
        assert_eq!(world.now("Incident", incident).await?, expected);
        let told: Option<String> = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatus" FROM "IncidentStateTimeline"
               WHERE "incidentId" = $1 AND "endsAt" IS NULL"#,
        )
        .bind(incident)
        .fetch_one(&pool)
        .await?;
        assert_eq!(told.as_deref(), Some(subscribers));
    }
    Ok(())
}

#[test]
fn owners_are_told_of_the_move_somebody_made_and_of_none_that_follows_pg() -> TestResult {
    on_a_deep_stack(owners_are_told_of_the_move_somebody_made)
}

async fn owners_are_told_of_the_move_somebody_made() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    world.switches(true, true, false).await?;
    let alone = world.incident(json!({})).await?;
    let its_alert = world.alert_of(&[alone]).await?;
    let incident = world.incident(json!({})).await?;
    let linked = world.alert_of(&[incident]).await?;
    let member = world.alert_of(&[]).await?;
    let mut episodes = Vec::new();
    for (kind, column, record) in [
        ("IncidentEpisode", "incidentId", incident),
        ("AlertEpisode", "alertId", member),
    ] {
        let episode = json!({ "projectId": world.project, "title": "Region down" });
        let episode: Uuid = create(&world.service, kind, episode).await?.parse()?;
        let [of_episode, _] = columns_of(kind);
        let joins = json!({ "projectId": world.project, of_episode: episode, column: record });
        create(&world.service, &format!("{kind}Member"), joins).await?;
        episodes.push(episode);
    }
    for state in ["Acknowledged", "Resolved"] {
        world.moves("Incident", alone, state).await?;
        world.moves("IncidentEpisode", episodes[0], state).await?;
        world.moves("AlertEpisode", episodes[1], state).await?;
        for (kind, record, somebody_moved_it) in [
            ("Incident", alone, true),
            ("Alert", its_alert, false),
            ("IncidentEpisode", episodes[0], true),
            ("Incident", incident, false),
            ("Alert", linked, false),
            ("AlertEpisode", episodes[1], true),
            ("Alert", member, false),
        ] {
            let now = world.now(kind, record).await?;
            assert_eq!(now.state, state, "{kind} {now:?}");
            assert_eq!(now.is_owner_notified, !somebody_moved_it, "{kind} {now:?}");
        }
    }
    // Each incident says how many alerts moved with it, also when its episode took it along.
    for incident in [alone, incident] {
        let told = world.told_of_alerts(incident).await?;
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[1].contains("**1 linked alert** moved to **Resolved** with **[Incident INC-"));
    }
    Ok(())
}

#[test]
fn an_incident_moves_without_waiting_for_its_alerts_pg() -> TestResult {
    on_a_deep_stack(an_incident_moves_without_waiting)
}

async fn an_incident_moves_without_waiting() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    world.switches(true, true, false).await?;
    let incident = world.incident(json!({})).await?;
    let other = world.incident(json!({})).await?;
    let mut alerts = Vec::new();
    for _ in 0..6 {
        alerts.push(world.alert_of(&[incident]).await?);
    }
    let held = world.alert_of(&[incident, other]).await?;
    let refused = world.alert_of(&[incident]).await?;
    let only = format!(r#"NEW."alertId" = '{refused}'"#);
    refuse_rows(&pool, "AlertStateTimeline", &only).await?;

    // Somebody else changes one of the alerts and is not done with it.
    let mut somebody = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "Alert" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(alerts[0])
        .execute(&mut *somebody)
        .await?;
    let answer = world.start_to_move("Incident", incident, "Resolved");
    timeout(Duration::from_secs(30), answer).await??;
    assert_eq!(world.state("Incident", incident).await?, "Resolved");
    assert_eq!(world.state("Alert", alerts[0]).await?, "Created");

    somebody.rollback().await?;
    on_their_way::finish().await;
    for alert in alerts {
        assert_eq!(world.state("Alert", alert).await?, "Resolved");
    }
    assert_eq!(world.state("Alert", held).await?, "Acknowledged");
    assert_eq!(world.state("Alert", refused).await?, "Created");
    let told = world.told_of_alerts(incident).await?;
    let [said] = told.as_slice() else {
        return Err(format!("{told:?}").into());
    };
    let expected = "✅ **6 linked alerts** moved to **Resolved**, and **1** to **Acknowledged**, \
                    with **[Incident INC-1](";
    assert!(said.starts_with(expected), "{said}");
    Ok(())
}
