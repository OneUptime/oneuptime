//! What OneUptime AI decides again about an open incident or alert that it left as it is, once
//! what kept it from it is there: a link to what the record is about, Fixes, or an AI agent. What
//! queues the job is tested where it happens; here the job runs.

use std::collections::BTreeSet;

use ou_ai::ai_rules::RuleEntity;
use ou_ai::run_queue::hand_off_settled_investigation;
use ou_ai::{
    apply_rules_to_new_record, decide_fixes_again, evaluate_rules_for_alert,
    evaluate_rules_for_incident,
};
use ou_cache::redis_semaphore::Semaphore;
use ou_model_hooks::resource_ai_access::fix_again::{Cause, DecideFixesAgain, FixTarget};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::command_rounds::{seed_cluster, seed_docker_host, seed_second_incident};
use crate::plan::reasons;
use crate::support::{TestResult, World};

const RECORDS: [RuleEntity; 2] = [RuleEntity::Incident, RuleEntity::Alert];

/// A Kubernetes cluster or a Docker host, whose AI agent is online and may change it.
#[derive(Debug, Clone, Copy)]
struct Place {
    is_cluster: bool,
    id: Uuid,
}

impl Place {
    async fn new(world: &World, is_cluster: bool, name: &str, fixes: &str) -> TestResult<Self> {
        let report = json!({
            "inCluster": true, "clusterIdentifier": name, "reachable": true, "allowWrites": true,
        });
        let (id, _) = if is_cluster {
            seed_cluster(world, name, fixes, report).await?
        } else {
            seed_docker_host(world, name, fixes, report).await?
        };
        Ok(Self { is_cluster, id })
    }

    fn target(self) -> FixTarget {
        if self.is_cluster {
            FixTarget::KubernetesCluster(self.id)
        } else {
            FixTarget::Resource(self.id)
        }
    }

    /// Sets how far OneUptime AI may go with fixes there.
    async fn set_fixes(self, world: &World, fixes: &str) -> TestResult {
        let table = if self.is_cluster {
            "KubernetesCluster"
        } else {
            "DockerHost"
        };
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "aiRemediationMode" = $2 WHERE "_id" = $1"#
        )))
        .bind(self.id)
        .bind(fixes)
        .execute(&world.pool)
        .await?;
        Ok(())
    }

    /// Sets `columns` of its agent.
    async fn set_agent(self, world: &World, columns: &str) -> TestResult {
        let (table, its) = if self.is_cluster {
            ("KubernetesAiAgent", "kubernetesClusterId")
        } else {
            ("ResourceAiAgent", "resourceId")
        };
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET {columns} WHERE "{its}" = $1"#
        )))
        .bind(self.id)
        .execute(&world.pool)
        .await?;
        Ok(())
    }

    /// The reason a decision gives for this kind of place: `reason` after the lane's own word.
    fn reason(self, reason: &str) -> String {
        let lane = if self.is_cluster {
            "Cluster"
        } else {
            "Resource"
        };
        format!("{lane}{reason}")
    }
}

/// An incident or an alert of the project.
#[derive(Debug, Clone, Copy)]
struct Record {
    entity: RuleEntity,
    id: Uuid,
}

impl Record {
    /// An open one.
    async fn new(world: &World, entity: RuleEntity) -> TestResult<Self> {
        let id = match entity {
            RuleEntity::Incident => seed_second_incident(world, "Checkout is slow").await?,
            RuleEntity::Alert => {
                sqlx::query_scalar(
                    r#"INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId",
                           "alertSeverityId")
                       SELECT 1, "projectId", 'Checkout is slow', "currentAlertStateId",
                              "alertSeverityId"
                         FROM "Alert" WHERE "_id" = $1 RETURNING "_id""#,
                )
                .bind(world.alert_id)
                .fetch_one(&world.pool)
                .await?
            }
        };
        Ok(Self { entity, id })
    }

    /// The column that names it, which every table about both kinds has.
    fn column(self) -> &'static str {
        match self.entity {
            RuleEntity::Incident => "incidentId",
            RuleEntity::Alert => "alertId",
        }
    }

    async fn link(self, world: &World, place: Place) -> TestResult {
        let (table, column) = if place.is_cluster {
            ("KubernetesCluster", "kubernetesClusterId")
        } else {
            ("DockerHost", "dockerHostId")
        };
        let (record, its) = (self.entity.name(), self.column());
        self.run(
            world,
            &format!(r#"INSERT INTO "{record}{table}" ("{its}", "{column}") VALUES ($1, $2)"#),
            place.id,
        )
        .await
    }

    async fn link_monitor(self, world: &World, monitor: Uuid) -> TestResult {
        let sql = match self.entity {
            RuleEntity::Incident => {
                r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#
            }
            RuleEntity::Alert => r#"UPDATE "Alert" SET "monitorId" = $2 WHERE "_id" = $1"#,
        };
        self.run(world, sql, monitor).await
    }

    /// Resolves it.
    async fn resolve(self, world: &World) -> TestResult {
        let record = self.entity.name();
        let sql = format!(
            r#"UPDATE "{record}" SET "current{record}StateId" =
                   (SELECT "_id" FROM "{record}State" WHERE "projectId" = $2 AND "isResolvedState")
                WHERE "_id" = $1"#
        );
        self.run(world, &sql, world.project_id).await
    }

    /// Runs `sql` about it and `other`.
    async fn run(self, world: &World, sql: &str, other: Uuid) -> TestResult {
        sqlx::query(AssertSqlSafe(sql))
            .bind(self.id)
            .bind(other)
            .execute(&world.pool)
            .await?;
        Ok(())
    }

    /// Asks the rules about it, as when it was created.
    async fn decide(self, world: &World) -> TestResult {
        let (pool, project) = (&world.pool, world.project_id);
        match self.entity {
            RuleEntity::Incident => evaluate_rules_for_incident(pool, project, self.id).await?,
            RuleEntity::Alert => evaluate_rules_for_alert(pool, project, self.id).await?,
        };
        Ok(())
    }

    /// Writes down that Fixes were found off for it at `place`, a day and `minutes` less ago.
    async fn found_off(self, world: &World, place: Place, minutes: i32) -> TestResult {
        let (lane, its_id) = if place.is_cluster {
            ("KubernetesCluster", "kubernetesClusterId")
        } else {
            ("Resource", "resourceId")
        };
        let mut entry =
            json!({ "lane": lane, "reason": place.reason("FixesOff"), its_id: place.id });
        if !place.is_cluster {
            entry["resourceType"] = json!("DockerHost");
        }
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "AutoRemediationDecision" (version, "projectId", "{}", stage, entries,
                   "createdAt")
               VALUES (1, $1, $2, 'Evaluated', $3,
                   now() - interval '1 day' + make_interval(mins => $4))"#,
            self.column()
        )))
        .bind(world.project_id)
        .bind(self.id)
        .bind(json!([entry]))
        .bind(minutes)
        .execute(&world.pool)
        .await?;
        Ok(())
    }

    /// What was decided about it so far, the first first: the reasons, or the stage of a decision
    /// that gives none.
    async fn decisions(self, world: &World) -> TestResult<Vec<Vec<String>>> {
        let rows: Vec<(String, Value)> = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT stage, entries FROM "AutoRemediationDecision" WHERE "{}" = $1
                ORDER BY "createdAt""#,
            self.column()
        )))
        .bind(self.id)
        .fetch_all(&world.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(stage, entries)| {
                let entries = entries.as_array().cloned().unwrap_or_default();
                let reasons = reasons(&entries).into_iter().map(ToString::to_string);
                let reasons: Vec<String> = reasons.collect();
                if reasons.is_empty() {
                    vec![stage]
                } else {
                    reasons
                }
            })
            .collect())
    }

    /// That it was decided about twice: `first`, and then `then`, each among the reasons given.
    async fn is_decided(self, world: &World, first: &str, then: &str) -> TestResult {
        let decisions = self.decisions(world).await?;
        assert_eq!(decisions.len(), 2, "{self:?}: {decisions:?}");
        for (reasons, expected) in decisions.iter().zip([first, then]) {
            let is_given = reasons.iter().any(|reason| reason == expected);
            assert!(is_given, "{self:?}: {expected} is not in {decisions:?}");
        }
        Ok(())
    }
}

/// Runs the job for `cause`; how many records it decided about.
async fn again(world: &World, cause: Cause) -> TestResult<usize> {
    let project_id = world.project_id;
    let job = DecideFixesAgain { project_id, cause };
    Ok(decide_fixes_again(&world.pool, &Semaphore::in_process(), job).await?)
}

/// Switches products off on the server.
async fn switch_off(world: &World, products: &[&str]) -> TestResult {
    let saved = sqlx::query(
        r#"UPDATE "GlobalConfig" SET "serverProducts" = $1
            WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(json!({ "off": products }))
    .execute(&world.pool)
    .await?;
    assert_eq!(saved.rows_affected(), 1);
    Ok(())
}

/// A cluster, a host, or a monitor that watches the cluster.
#[tokio::test]
async fn a_record_linked_to_nothing_is_decided_about_again_once_it_is_linked() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let cluster = Place::new(&world, true, "production", "Automatic").await?;
    let host = Place::new(&world, false, "web-1", "Automatic").await?;
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "value": { "kubernetesMonitor": { "clusterIdentifier": "production" } } }
    ] } });
    let monitor: Uuid = sqlx::query_scalar(
        r##"WITH status AS (
               INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color,
                   "isOperationalState", priority)
               VALUES (1, $1, 'Up', 'up', '#22c55e', TRUE, 1) RETURNING "_id")
           INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "monitorSteps",
               "currentMonitorStatusId")
           SELECT 1, $1, 'Checkout pods', 'checkout-pods', 'Kubernetes', $2, "_id" FROM status
           RETURNING "_id""##,
    )
    .bind(world.project_id)
    .bind(steps)
    .fetch_one(&world.pool)
    .await?;
    for entity in RECORDS {
        for link in [Some(cluster), Some(host), None] {
            let record = Record::new(&world, entity).await?;
            record.decide(&world).await?;
            let cause = match entity {
                RuleEntity::Incident => Cause::IncidentLinked(record.id),
                RuleEntity::Alert => Cause::AlertLinked(record.id),
            };
            assert_eq!(again(&world, cause).await?, 0, "it is linked to nothing");
            match link {
                Some(place) => record.link(&world, place).await?,
                None => record.link_monitor(&world, monitor).await?,
            }
            assert_eq!(again(&world, cause).await?, 1);
            // Its newest decision knows what it is linked to.
            assert_eq!(again(&world, cause).await?, 0);
            let started = link.unwrap_or(cluster).reason("RoundStarted");
            for none in ["ClusterNoneLinked", "ResourceNoneLinked"] {
                record.is_decided(&world, none, &started).await?;
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn fixes_turned_on_are_decided_about_for_the_records_that_found_them_off() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    for is_cluster in [true, false] {
        let place = Place::new(&world, is_cluster, "production", "Disabled").await?;
        let other = Place::new(&world, is_cluster, "staging", "Disabled").await?;
        let mut records = Vec::new();
        for (entity, place) in [
            (RuleEntity::Incident, place),
            (RuleEntity::Alert, place),
            (RuleEntity::Incident, other),
        ] {
            let record = Record::new(&world, entity).await?;
            record.link(&world, place).await?;
            record.decide(&world).await?;
            records.push(record);
        }
        let cause = Cause::FixesTurnedOn(place.target());
        assert_eq!(again(&world, cause).await?, 0, "they are off still");
        place.set_fixes(&world, "RequireApproval").await?;
        assert_eq!(again(&world, cause).await?, 2);
        assert_eq!(again(&world, cause).await?, 0);
        let [incident, alert, elsewhere] = records[..] else {
            return Err("three records".into());
        };
        let (off, started) = (place.reason("FixesOff"), place.reason("RoundStarted"));
        incident.is_decided(&world, &off, &started).await?;
        alert.is_decided(&world, &off, &started).await?;
        assert_eq!(elsewhere.decisions(&world).await?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_that_connects_is_decided_about_for_the_records_that_found_it_missing(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let connected =
        r#""deletedAt" = NULL, "connectionStatus" = 'connected', "lastAliveAt" = now()"#;
    for is_cluster in [true, false] {
        // No agent was ever connected, and one that stopped.
        for (name, missing) in [
            ("production", r#""deletedAt" = now()"#),
            ("staging", r#""connectionStatus" = 'disconnected'"#),
        ] {
            let place = Place::new(&world, is_cluster, name, "Automatic").await?;
            place.set_agent(&world, missing).await?;
            let mut records = Vec::new();
            for entity in RECORDS {
                let record = Record::new(&world, entity).await?;
                record.link(&world, place).await?;
                record.decide(&world).await?;
                records.push(record);
            }
            let cause = Cause::AgentConnected(place.target());
            assert_eq!(again(&world, cause).await?, 0, "it is missing still");
            place.set_agent(&world, connected).await?;
            assert_eq!(again(&world, cause).await?, 2);
            assert_eq!(again(&world, cause).await?, 0);
            for record in records {
                let (missing, started) = (place.reason("NotReady"), place.reason("RoundStarted"));
                record.is_decided(&world, &missing, &started).await?;
            }
        }
        // One that connected and may change nothing is not what these records wait for.
        let reader = Place::new(&world, is_cluster, "reader", "Automatic").await?;
        reader
            .set_agent(&world, r#"posture = posture || '{"allowWrites": false}'"#)
            .await?;
        let record = Record::new(&world, RuleEntity::Incident).await?;
        record.link(&world, reader).await?;
        record.decide(&world).await?;
        let cause = Cause::AgentConnected(reader.target());
        assert_eq!(again(&world, cause).await?, 0);
    }
    Ok(())
}

/// Two causes at the same time decide once, and one that Fixes are on for a hundred records does
/// not start a hundred fixes: the open ones decided about last get theirs.
#[tokio::test]
async fn a_cause_decides_once_about_the_open_records_that_were_decided_about_last() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let host = Place::new(&world, false, "web-1", "Disabled").await?;
    for entity in RECORDS {
        let record = Record::new(&world, entity).await?;
        record.link(&world, host).await?;
        record.found_off(&world, host, 0).await?;
    }
    host.set_fixes(&world, "BypassApproval").await?;
    let turned_on = Cause::FixesTurnedOn(host.target());
    let at_once = tokio::join!(again(&world, turned_on), again(&world, turned_on));
    assert_eq!(at_once.0? + at_once.1?, 2);

    let cluster = Place::new(&world, true, "production", "BypassApproval").await?;
    let mut records = Vec::new();
    for minutes in 0..30 {
        let entity = RECORDS[usize::from(minutes % 2 == 1)];
        let record = Record::new(&world, entity).await?;
        record.link(&world, cluster).await?;
        record.found_off(&world, cluster, minutes).await?;
        records.push(record);
    }
    // The two decided about last are over, and one was decided about since.
    for record in &records[28..] {
        record.resolve(&world).await?;
    }
    records[27].decide(&world).await?;
    let turned_on = Cause::FixesTurnedOn(cluster.target());
    assert_eq!(again(&world, turned_on).await?, 25);
    let mut decided_once = BTreeSet::new();
    for (minutes, record) in records.iter().enumerate() {
        if record.decisions(&world).await?.len() == 1 {
            decided_once.insert(minutes);
        }
    }
    assert_eq!(decided_once, BTreeSet::from([0, 1, 28, 29]));
    Ok(())
}

/// Nothing is written about such a record: no decision, and no line of its feed.
#[tokio::test]
async fn nothing_is_decided_about_a_record_of_a_product_that_is_switched_off() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let (pool, project) = (&world.pool, world.project_id);
    for (off, on, product) in [
        (RuleEntity::Incident, RuleEntity::Alert, "incidents"),
        (RuleEntity::Alert, RuleEntity::Incident, "alerts"),
    ] {
        switch_off(&world, &[]).await?;
        let cluster = Place::new(&world, true, product, "Disabled").await?;
        let waiting = [
            Record::new(&world, off).await?,
            Record::new(&world, on).await?,
        ];
        for record in waiting {
            record.link(&world, cluster).await?;
            record.decide(&world).await?;
        }
        switch_off(&world, &[product]).await?;
        cluster.set_fixes(&world, "Automatic").await?;
        let turned_on = Cause::FixesTurnedOn(cluster.target());
        assert_eq!(again(&world, turned_on).await?, 1, "{product}");
        assert_eq!(waiting[0].decisions(&world).await?.len(), 1, "{product}");
        assert_eq!(waiting[1].decisions(&world).await?.len(), 2, "{product}");

        // A new one, whose fix starts at once or waits for its investigation.
        for is_investigation_queued in [false, true] {
            for (entity, decisions) in [(off, 0), (on, 1)] {
                let record = Record::new(&world, entity).await?;
                apply_rules_to_new_record(
                    pool,
                    project,
                    entity,
                    record.id,
                    is_investigation_queued,
                )
                .await?;
                let decided = record.decisions(&world).await?;
                assert_eq!(decided.len(), decisions, "{product}: {decided:?}");
            }
        }

        // One whose investigation is over, which covered an alert.
        let incident = Record::new(&world, RuleEntity::Incident).await?;
        let covered = Record::new(&world, RuleEntity::Alert).await?;
        let run: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status,
                   "triggeredByIncidentId", "coveredAlertIds", "startedAt")
               VALUES (gen_random_uuid(), 1, $1, 'Investigation', 'Completed', $2, $3, now())
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(incident.id)
        .bind(json!([covered.id]))
        .fetch_one(pool)
        .await?;
        let settled = hand_off_settled_investigation(pool, run).await;
        assert_eq!(settled.is_some(), off == RuleEntity::Alert, "{product}");
        for record in [incident, covered] {
            let decided = record.decisions(&world).await?;
            assert_eq!(decided.is_empty(), record.entity == off, "{product}");
            if record.entity == off {
                let sql = format!(
                    r#"SELECT count(*) FROM "{}Feed" WHERE "{}" = $1"#,
                    off.name(),
                    record.column()
                );
                let told: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
                    .bind(record.id)
                    .fetch_one(pool)
                    .await?;
                assert_eq!(told, 0, "{product}");
            }
        }
    }
    Ok(())
}
