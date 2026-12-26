//! An episode a grouping rule opens, and each record a rule adds to one (#14850), over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it): an
//! incident or an alert is created through the service every write of the Dashboard and the API
//! runs through, and its rule's episode gets what Node's `IncidentEpisodeService.create` and
//! `AlertEpisodeService.create` gave it - the audit log and the workflows of the episode and of its
//! members, its first state, the rule's Episode Owners (the project's members and teams only, and
//! not its default assignee), its "Episode Created by grouping rule" entry, its owner rules and its
//! follow-up job - and a record a rule adds to an open episode is announced as a member and named
//! in the one entry its follow-up job writes. An episode a rule reopens within its reopen window is
//! moved back into its created state through its state timeline, as Node's `reopenEpisode` moved
//! it: its timeline's hooks run, its owners are told (an alert episode's only while it does not
//! flap), and an alert episode's reopens are counted, and an alert episode that starts to flap says
//! so in its feed.

use crate::on_call_world::first_responder;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    RecordingAuditEmitter, RecordingRealtimeEmitter, RecordingWorkflowEmitter, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "11111111-1111-4111-8111-111111111112";
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
const BO: &str = "a0000000-0000-4000-8000-000000000002";
const CY: &str = "a0000000-0000-4000-8000-000000000003";
const DEE: &str = "a0000000-0000-4000-8000-000000000004";
const SRE: &str = "33333333-3333-4333-8333-333333333331";
const OTHER_TEAM: &str = "33333333-3333-4333-8333-333333333332";
const LABEL: &str = "99999999-9999-4999-8999-999999999991";
const OTHER_LABEL: &str = "99999999-9999-4999-8999-999999999992";
const INCIDENT_STATE: &str = "55555555-5555-4555-8555-555555555551";
pub(crate) const INCIDENT_SEVERITY: &str = "55555555-5555-4555-8555-555555555552";
const ALERT_STATE: &str = "55555555-5555-4555-8555-555555555553";
pub(crate) const ALERT_SEVERITY: &str = "55555555-5555-4555-8555-555555555554";
const INCIDENT_RULE: &str = "88888888-8888-4888-8888-888888888881";
const ALERT_RULE: &str = "88888888-8888-4888-8888-888888888882";
const OWNER_RULE: &str = "88888888-8888-4888-8888-888888888883";

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

pub(crate) async fn execute(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// The queue the follow-up jobs go to, as the server makes it.
async fn ensure_ou_jobs_table(pool: &PgPool) -> TestResult {
    execute(
        pool,
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               "id" BIGSERIAL PRIMARY KEY NOT NULL,
               "queue" VARCHAR(100) NOT NULL,
               "payload" JSONB NOT NULL,
               "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
               "priority" INT4 NOT NULL DEFAULT 0,
               "attempts" INT4 NOT NULL DEFAULT 0,
               "max_attempts" INT4 NOT NULL DEFAULT 5,
               "idempotency_key" VARCHAR(200) NULL,
               "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "locked_by" VARCHAR(128) NULL,
               "lease_expires_at" TIMESTAMPTZ NULL,
               "last_error" TEXT NULL,
               "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
           )"#,
    )
    .await
}

/// The project, its members Ada, Bo and Dee, Cy who is no member, its team SRE and another
/// project's team, a label of each project, and the states and severities incidents and alerts
/// start in.
pub(crate) async fn seed(pool: &PgPool) -> TestResult {
    let mut statements = vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{OTHER_PROJECT}', 1, 'Other', 'other')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{SRE}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{OTHER_TEAM}', 1, '{OTHER_PROJECT}', 'Theirs', 'theirs')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{LABEL}', 1, '{PROJECT}', 'checkout', 'checkout', '#000000')"),
        format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{OTHER_LABEL}', 1, '{OTHER_PROJECT}', 'theirs', 'theirs', '#000000')"),
        format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\", \"isCreatedState\") VALUES ('{INCIDENT_STATE}', 1, '{PROJECT}', 'Created', 'created', '#ff0000', 1, true)"),
        format!("INSERT INTO \"IncidentSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{INCIDENT_SEVERITY}', 1, '{PROJECT}', 'Sev 1', 'sev-1', '#ff0000', 1)"),
        format!("INSERT INTO \"AlertState\" (_id, version, \"projectId\", name, color, \"order\", \"isCreatedState\") VALUES ('{ALERT_STATE}', 1, '{PROJECT}', 'Created', '#ff0000', 1, true)"),
        format!("INSERT INTO \"AlertSeverity\" (_id, version, \"projectId\", name, slug, color, \"order\") VALUES ('{ALERT_SEVERITY}', 1, '{PROJECT}', 'High', 'high', '#ff0000', 1)"),
    ];
    for (user, name) in [(ADA, "Ada"), (BO, "Bo"), (CY, "Cy"), (DEE, "Dee")] {
        statements.push(format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{user}', 1, '{name}', '{name}@example.com', '{name}')"));
    }
    for user in [ADA, BO, DEE] {
        statements.push(format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{SRE}', '{user}', true)"));
    }
    for sql in statements {
        execute(pool, &sql).await?;
    }
    ensure_ou_jobs_table(pool).await
}

/// A rule of `table` that groups every record of the project together, opens an episode with
/// Bo as its default assignee, names Ada and Cy (who is no member) and the teams SRE and another
/// project's as its Episode Owners, and labels it with a label of each project.
async fn seed_rule(pool: &PgPool, table: &str, rule: &str, rule_column: &str) -> TestResult {
    execute(
        pool,
        &format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "priority", "isEnabled",
                   "enableTimeWindow", "timeWindowMinutes", "defaultAssignToUserId")
               VALUES ('{rule}', 1, '{PROJECT}', 'Checkout *outages*', 1, TRUE, TRUE, 30, '{BO}')"#
        ),
    )
    .await?;
    for user in [ADA, CY] {
        execute(
            pool,
            &format!(r#"INSERT INTO "{table}EpisodeOwnerUser" ("{rule_column}", "userId") VALUES ('{rule}', '{user}')"#),
        )
        .await?;
    }
    for team in [SRE, OTHER_TEAM] {
        execute(
            pool,
            &format!(r#"INSERT INTO "{table}EpisodeOwnerTeam" ("{rule_column}", "teamId") VALUES ('{rule}', '{team}')"#),
        )
        .await?;
    }
    for label in [LABEL, OTHER_LABEL] {
        execute(
            pool,
            &format!(r#"INSERT INTO "{table}EpisodeLabel" ("{rule_column}", "labelId") VALUES ('{rule}', '{label}')"#),
        )
        .await?;
    }
    Ok(())
}

/// The stack these tests run on: a server worker's (tokio's default, 2 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
pub(crate) fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

pub(crate) fn service(
    pool: &PgPool,
    workflows: &Arc<RecordingWorkflowEmitter>,
    audit: &Arc<RecordingAuditEmitter>,
) -> TestResult<PgService> {
    service_with(
        pool,
        PgServiceConfig {
            audit_emitter: Some(Arc::clone(audit) as _),
            workflow_emitter: Some(Arc::clone(workflows) as _),
            ..PgServiceConfig::default()
        },
    )
}

/// The service of `config`, with the hooks of incidents and alerts.
fn service_with(pool: &PgPool, config: PgServiceConfig) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    let deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_first_responder(first_responder());
    register_model_hooks(&mut hooks, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig { hooks, ..config },
    ))
}

pub(crate) async fn create(service: &PgService, table: &str, data: Value) -> TestResult<String> {
    let created = service
        .create(
            find_table(table).ok_or("no table")?,
            obj(data),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_string())
}

async fn texts(pool: &PgPool, sql: &str, id: &str) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(pool)
        .await?)
}

/// The workflow and audit events of creates of `table` for `id`.
fn creates_of(
    workflows: &RecordingWorkflowEmitter,
    audit: &RecordingAuditEmitter,
    table: &str,
    id: &str,
) -> (usize, usize) {
    let started = workflows
        .events()
        .iter()
        .filter(|event| {
            event.table_name == table
                && event.trigger == "on-create"
                && event.record_id.eq_ignore_ascii_case(id)
        })
        .count();
    let audited = audit
        .events()
        .iter()
        .filter(|event| {
            event.table_name == table
                && event.operation == "create"
                && event.record_id.eq_ignore_ascii_case(id)
        })
        .count();
    (started, audited)
}

/// The follow-up jobs queued, as (job name, key or the records they name).
pub(crate) async fn follow_up_jobs(pool: &PgPool) -> TestResult<Vec<(String, Value)>> {
    let rows: Vec<(Value, Option<String>)> = sqlx::query_as(
        r#"SELECT "payload", "idempotency_key" FROM "ou_jobs" WHERE "queue" = 'RecordCreatedFollowUp' ORDER BY "id""#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(payload, key)| {
            let name = payload["jobName"].as_str().unwrap_or_default().to_string();
            let said = if name == "EpisodeMembersAddedPost" {
                payload["data"]["recordIds"].clone()
            } else {
                json!(key)
            };
            (name, said)
        })
        .collect())
}

#[test]
fn an_episode_a_rule_opens_is_created_as_node_created_it() -> TestResult {
    on_a_deep_stack(an_incident_episode_a_rule_opens)
}

async fn an_incident_episode_a_rule_opens() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    seed_rule(
        &pool,
        "IncidentGroupingRule",
        INCIDENT_RULE,
        "incidentGroupingRuleId",
    )
    .await?;
    // An owner rule for every episode makes Dee one of its owners.
    execute(
        &pool,
        &format!(r#"INSERT INTO "IncidentEpisodeOwnerRule" ("_id", "version", "projectId", "name", "isEnabled", "notifyOwners") VALUES ('{OWNER_RULE}', 1, '{PROJECT}', 'Everything', TRUE, FALSE)"#),
    )
    .await?;
    execute(
        &pool,
        &format!(r#"INSERT INTO "IncidentEpisodeOwnerRuleOwnerUser" ("incidentEpisodeOwnerRuleId", "userId") VALUES ('{OWNER_RULE}', '{DEE}')"#),
    )
    .await?;
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(&pool, &workflows, &audit)?;

    let incident = create(
        &service,
        "Incident",
        json!({"projectId": PROJECT, "title": "Checkout down", "incidentSeverityId": INCIDENT_SEVERITY}),
    )
    .await?;

    let episode: String = sqlx::query_scalar(
        r#"SELECT "incidentEpisodeId"::text FROM "IncidentEpisodeMember" WHERE "incidentId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&incident)
    .fetch_one(&pool)
    .await?;
    let member: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "IncidentEpisodeMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_one(&pool)
    .await?;

    // The episode, its member and its owners are in the audit log, and start their workflows.
    assert_eq!(
        creates_of(&workflows, &audit, "IncidentEpisode", &episode),
        (1, 1)
    );
    assert_eq!(
        creates_of(&workflows, &audit, "IncidentEpisodeMember", &member),
        (1, 1)
    );

    // Its owners: Ada and the project's team SRE, the rule's; Dee, its owner rule's. Not Cy, who
    // is no member, nor the other project's team, nor Bo, the rule's default assignee.
    let users = texts(
        &pool,
        r#"SELECT "userId"::text FROM "IncidentEpisodeOwnerUser" WHERE "incidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL ORDER BY 1"#,
        &episode,
    )
    .await?;
    assert_eq!(users, vec![ADA.to_string(), DEE.to_string()]);
    let teams = texts(
        &pool,
        r#"SELECT "teamId"::text FROM "IncidentEpisodeOwnerTeam" WHERE "incidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL"#,
        &episode,
    )
    .await?;
    assert_eq!(teams, vec![SRE.to_string()]);
    let owner_ids = texts(
        &pool,
        r#"SELECT "_id"::text FROM "IncidentEpisodeOwnerUser" WHERE "incidentEpisodeId" = $1::uuid AND "userId" = 'a0000000-0000-4000-8000-000000000001'"#,
        &episode,
    )
    .await?;
    let ada_owner = owner_ids.first().ok_or("Ada is no owner")?;
    assert_eq!(
        creates_of(&workflows, &audit, "IncidentEpisodeOwnerUser", ada_owner),
        (1, 1)
    );
    // Bo is its assignee still, and only the project's label is the episode's.
    let assignee: Option<String> = sqlx::query_scalar(
        r#"SELECT "assignedToUserId"::text FROM "IncidentEpisode" WHERE "_id" = $1::uuid"#,
    )
    .bind(&episode)
    .fetch_one(&pool)
    .await?;
    assert_eq!(assignee.as_deref(), Some(BO));
    let labels = texts(
        &pool,
        r#"SELECT "labelId"::text FROM "IncidentEpisodeLabel" WHERE "incidentEpisodeId" = $1::uuid"#,
        &episode,
    )
    .await?;
    assert_eq!(labels, vec![LABEL.to_string()]);

    // One first state, written as the episode's create writes it.
    let states = texts(
        &pool,
        r#"SELECT "incidentStateId"::text FROM "IncidentEpisodeStateTimeline" WHERE "incidentEpisodeId" = $1::uuid AND "deletedAt" IS NULL"#,
        &episode,
    )
    .await?;
    assert_eq!(states, vec![INCIDENT_STATE.to_string()]);

    // Its feed says the rule opened it, in Node's words.
    let entries: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor" FROM "IncidentEpisodeFeed"
           WHERE "incidentEpisodeId" = $1::uuid AND "incidentEpisodeFeedEventType" = 'EpisodeCreated' AND "feedInfoInMarkdown" LIKE '%grouping rule%'"#,
    )
    .bind(&episode)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        entries,
        vec![(
            "**Episode Created** by grouping rule **Checkout \\*outages\\***".to_string(),
            Some("**Rule:** Checkout \\*outages\\*\n\n**Grouping Key:** default\n\n**Grouping all matching incidents together**\n\n**Time Window:** 30 minutes".to_string()),
            Some("#22c55e".to_string()),
        )]
    );

    // Its follow-up job is queued, which opens its channels, and so is the entry of its incident.
    assert_eq!(
        follow_up_jobs(&pool).await?,
        vec![
            (
                "RecordCreatedFollowUp".to_string(),
                json!(format!("record-created-follow-up:Incident:{incident}")),
            ),
            (
                "RecordCreatedFollowUp".to_string(),
                json!(format!(
                    "record-created-follow-up:IncidentEpisode:{episode}"
                )),
            ),
            ("EpisodeMembersAddedPost".to_string(), json!([incident])),
        ]
    );

    // A second incident the rule puts in the open episode is announced as its member, and named
    // in the entry of the records added.
    let second = create(
        &service,
        "Incident",
        json!({"projectId": PROJECT, "title": "Checkout slow", "incidentSeverityId": INCIDENT_SEVERITY}),
    )
    .await?;
    let second_member: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "IncidentEpisodeMember" WHERE "incidentId" = $1::uuid AND "incidentEpisodeId" = $2::uuid"#,
    )
    .bind(&second)
    .bind(&episode)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        creates_of(&workflows, &audit, "IncidentEpisodeMember", &second_member),
        (1, 1)
    );
    let jobs = follow_up_jobs(&pool).await?;
    assert_eq!(
        jobs.last(),
        Some(&("EpisodeMembersAddedPost".to_string(), json!([second])))
    );
    // Both name the rule that put them in; the episode's owners are told of the second, not of
    // the one it opened with.
    let members: Vec<(String, String, Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "incidentId"::text, "addedBy", "matchedRuleId"::text, "isOwnerNotifiedOfIncidentAdded"
           FROM "IncidentEpisodeMember" WHERE "incidentEpisodeId" = $1::uuid ORDER BY "createdAt""#,
    )
    .bind(&episode)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        members,
        vec![
            (
                incident.clone(),
                "rule".to_string(),
                Some(INCIDENT_RULE.to_string()),
                true
            ),
            (
                second.clone(),
                "rule".to_string(),
                Some(INCIDENT_RULE.to_string()),
                false
            ),
        ]
    );
    let count: i32 = sqlx::query_scalar(
        r#"SELECT "incidentCount" FROM "IncidentEpisode" WHERE "_id" = $1::uuid"#,
    )
    .bind(&episode)
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 2);
    // Only one episode was opened, and it has one entry of the rule that opened it.
    let episodes: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentEpisode""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(episodes, 1);
    Ok(())
}

#[test]
fn an_alert_episode_a_rule_opens_is_created_as_node_created_it() -> TestResult {
    on_a_deep_stack(an_alert_episode_a_rule_opens)
}

async fn an_alert_episode_a_rule_opens() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    seed_rule(
        &pool,
        "AlertGroupingRule",
        ALERT_RULE,
        "alertGroupingRuleId",
    )
    .await?;
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(&pool, &workflows, &audit)?;

    let alert = create(
        &service,
        "Alert",
        json!({"projectId": PROJECT, "title": "Disk full", "alertSeverityId": ALERT_SEVERITY}),
    )
    .await?;
    let (episode, member): (String, String) = sqlx::query_as(
        r#"SELECT "alertEpisodeId"::text, "_id"::text FROM "AlertEpisodeMember" WHERE "alertId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&alert)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        creates_of(&workflows, &audit, "AlertEpisode", &episode),
        (1, 1)
    );
    assert_eq!(
        creates_of(&workflows, &audit, "AlertEpisodeMember", &member),
        (1, 1)
    );
    let users = texts(
        &pool,
        r#"SELECT "userId"::text FROM "AlertEpisodeOwnerUser" WHERE "alertEpisodeId" = $1::uuid AND "deletedAt" IS NULL"#,
        &episode,
    )
    .await?;
    assert_eq!(users, vec![ADA.to_string()]);
    let teams = texts(
        &pool,
        r#"SELECT "teamId"::text FROM "AlertEpisodeOwnerTeam" WHERE "alertEpisodeId" = $1::uuid AND "deletedAt" IS NULL"#,
        &episode,
    )
    .await?;
    assert_eq!(teams, vec![SRE.to_string()]);
    let entries = texts(
        &pool,
        r#"SELECT "feedInfoInMarkdown" FROM "AlertEpisodeFeed" WHERE "alertEpisodeId" = $1::uuid AND "alertEpisodeFeedEventType" = 'EpisodeCreated' AND "feedInfoInMarkdown" LIKE '%grouping rule%'"#,
        &episode,
    )
    .await?;
    assert_eq!(
        entries,
        vec!["🔔 **Episode Created** by grouping rule **Checkout \\*outages\\***".to_string()]
    );
    let jobs = follow_up_jobs(&pool).await?;
    assert!(jobs.contains(&(
        "RecordCreatedFollowUp".to_string(),
        json!(format!("record-created-follow-up:AlertEpisode:{episode}")),
    )));
    assert_eq!(
        jobs.last(),
        Some(&("EpisodeMembersAddedPost".to_string(), json!([alert])))
    );
    Ok(())
}

#[test]
fn a_record_that_joins_an_episode_starts_the_workflows_of_both() -> TestResult {
    on_a_deep_stack(records_that_join_an_episode)
}

/// Each incident and alert a rule puts in an episode starts the workflows that wait for its
/// change, and the episode's when that raised its severity.
async fn records_that_join_an_episode() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let service = service(&pool, &workflows, &Arc::default())?;
    let changes_of = |table: &str, column: &str| -> Vec<(String, Value)> {
        (workflows.events().into_iter())
            .filter(|event| event.table_name == table && event.trigger == "on-update")
            .filter_map(|event| Some((event.record_id, event.data.get(column)?.clone())))
            .collect()
    };
    for (record, rule, severe) in [
        ("Incident", INCIDENT_RULE, INCIDENT_SEVERITY),
        ("Alert", ALERT_RULE, ALERT_SEVERITY),
    ] {
        let kind = record.to_lowercase();
        let (episode_column, severity_column) =
            (format!("{kind}EpisodeId"), format!("{kind}SeverityId"));
        seed_rule(
            &pool,
            &format!("{record}GroupingRule"),
            rule,
            &format!("{kind}GroupingRuleId"),
        )
        .await?;
        let minor: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{record}Severity" ("version", "projectId", "name", "slug", "color", "order")
               VALUES (1, '{PROJECT}', 'Minor', 'minor', '#00ff00', 2) RETURNING "_id"::text"#
        )))
        .fetch_one(&pool)
        .await?;
        let mut records = Vec::new();
        for severity in [&minor, severe, &minor] {
            let data = json!({
                "projectId": PROJECT, "title": "Checkout down", (severity_column.as_str()): severity,
            });
            records.push(create(&service, record, data).await?);
        }
        let episode: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text FROM "{record}Episode""#
        )))
        .fetch_one(&pool)
        .await?;
        let joined: Vec<_> = (records.into_iter())
            .map(|record| (record, json!(episode)))
            .collect();
        assert_eq!(changes_of(record, &episode_column), joined);
        assert_eq!(
            changes_of(&format!("{record}Episode"), &severity_column),
            [(episode, json!(severe))]
        );
    }
    Ok(())
}

const INCIDENT_RESOLVED: &str = "55555555-5555-4555-8555-555555555561";
const ALERT_RESOLVED: &str = "55555555-5555-4555-8555-555555555563";

/// The states incidents and alerts are resolved in, and a rule of `table` that reopens an episode
/// resolved within the last half hour.
async fn seed_reopening(pool: &PgPool, table: &str, rule: &str) -> TestResult {
    execute(
        pool,
        &format!("INSERT INTO \"IncidentState\" (_id, version, \"projectId\", name, slug, color, \"order\", \"isResolvedState\") VALUES ('{INCIDENT_RESOLVED}', 1, '{PROJECT}', 'Resolved', 'resolved', '#00ff00', 3, true)"),
    )
    .await?;
    execute(
        pool,
        &format!("INSERT INTO \"AlertState\" (_id, version, \"projectId\", name, color, \"order\", \"isResolvedState\") VALUES ('{ALERT_RESOLVED}', 1, '{PROJECT}', 'Resolved', '#00ff00', 3, true)"),
    )
    .await?;
    execute(
        pool,
        &format!(r#"UPDATE "{table}" SET "enableReopenWindow" = TRUE, "reopenWindowMinutes" = 30 WHERE "_id" = '{rule}'"#),
    )
    .await
}

/// Resolves an episode as a person does, through its state timeline.
async fn resolve(
    service: &PgService,
    timeline: &str,
    episode_column: &str,
    state_column: &str,
    episode: &str,
    resolved: &str,
) -> TestResult {
    create(
        service,
        timeline,
        json!({"projectId": PROJECT, episode_column: episode, state_column: resolved}),
    )
    .await?;
    Ok(())
}

/// The rows of an episode's state timeline, oldest first: (state, root cause, owners told).
async fn timeline_rows(
    pool: &PgPool,
    timeline: &str,
    episode_column: &str,
    state_column: &str,
    episode: &str,
) -> TestResult<Vec<(String, Option<String>, bool)>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{state_column}"::text, "rootCause", COALESCE("isOwnerNotified", FALSE)
           FROM "{timeline}" WHERE "{episode_column}" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "startsAt", "createdAt""#
    )))
    .bind(episode)
    .fetch_all(pool)
    .await?)
}

const REOPENED_BY_INCIDENT: &str =
    "Reopened because a new incident joined it within its reopen window.";
const REOPENED_BY_ALERT: &str = "Reopened because a new alert joined it within its reopen window.";

#[test]
fn an_episode_a_rule_reopens_is_reopened_through_its_state_timeline() -> TestResult {
    on_a_deep_stack(an_incident_episode_a_rule_reopens)
}

async fn an_incident_episode_a_rule_reopens() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    seed_rule(
        &pool,
        "IncidentGroupingRule",
        INCIDENT_RULE,
        "incidentGroupingRuleId",
    )
    .await?;
    seed_reopening(&pool, "IncidentGroupingRule", INCIDENT_RULE).await?;
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(&pool, &workflows, &audit)?;

    let first = create(
        &service,
        "Incident",
        json!({"projectId": PROJECT, "title": "Checkout down", "incidentSeverityId": INCIDENT_SEVERITY}),
    )
    .await?;
    let episode: String = sqlx::query_scalar(
        r#"SELECT "incidentEpisodeId"::text FROM "IncidentEpisodeMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&first)
    .fetch_one(&pool)
    .await?;
    resolve(
        &service,
        "IncidentEpisodeStateTimeline",
        "incidentEpisodeId",
        "incidentStateId",
        &episode,
        INCIDENT_RESOLVED,
    )
    .await?;

    // A new incident of the group, within the rule's reopen window, reopens the episode.
    let second = create(
        &service,
        "Incident",
        json!({"projectId": PROJECT, "title": "Checkout down again", "incidentSeverityId": INCIDENT_SEVERITY}),
    )
    .await?;
    let joined: String = sqlx::query_scalar(
        r#"SELECT "incidentEpisodeId"::text FROM "IncidentEpisodeMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&second)
    .fetch_one(&pool)
    .await?;
    assert_eq!(joined, episode);

    // Its timeline moved it back into the created state, saying why, with its owners to be told.
    let rows = timeline_rows(
        &pool,
        "IncidentEpisodeStateTimeline",
        "incidentEpisodeId",
        "incidentStateId",
        &episode,
    )
    .await?;
    let states: Vec<&str> = rows.iter().map(|(state, _, _)| state.as_str()).collect();
    assert_eq!(
        states,
        vec![INCIDENT_STATE, INCIDENT_RESOLVED, INCIDENT_STATE]
    );
    assert_eq!(
        rows.last()
            .map(|(_, cause, told)| (cause.as_deref(), *told)),
        Some((Some(REOPENED_BY_INCIDENT), false))
    );
    let reopen: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "IncidentEpisodeStateTimeline" WHERE "incidentEpisodeId" = $1::uuid AND "rootCause" = $2"#,
    )
    .bind(&episode)
    .bind(REOPENED_BY_INCIDENT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        creates_of(&workflows, &audit, "IncidentEpisodeStateTimeline", &reopen),
        (1, 1)
    );

    // The episode is in it and no longer resolved; the incident resolved with it stays resolved.
    let (state, resolved_at, all_resolved_at): (String, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "currentIncidentStateId"::text, "resolvedAt"::text, "allIncidentsResolvedAt"::text
               FROM "IncidentEpisode" WHERE "_id" = $1::uuid"#,
        )
        .bind(&episode)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        (state.as_str(), resolved_at, all_resolved_at),
        (INCIDENT_STATE, None, None)
    );
    let first_state: String = sqlx::query_scalar(
        r#"SELECT "currentIncidentStateId"::text FROM "Incident" WHERE "_id" = $1::uuid"#,
    )
    .bind(&first)
    .fetch_one(&pool)
    .await?;
    assert_eq!(first_state, INCIDENT_RESOLVED);

    // Its feed tells of the move, and why: of its entries of a move into the created state (the
    // first is its own first state), the last, and only it, says the rule reopened it.
    let moves: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown" FROM "IncidentEpisodeFeed"
           WHERE "incidentEpisodeId" = $1::uuid AND "incidentEpisodeFeedEventType" = 'EpisodeStateChanged'
             AND "feedInfoInMarkdown" LIKE '%Created%' ORDER BY "createdAt""#,
    )
    .bind(&episode)
    .fetch_all(&pool)
    .await?;
    let causes: Vec<&str> = moves
        .iter()
        .filter_map(|(_, cause)| cause.as_deref())
        .collect();
    assert_eq!(causes.len(), 1, "{moves:?}");
    assert!(
        moves
            .last()
            .and_then(|(_, cause)| cause.as_deref())
            .is_some_and(|cause| cause.ends_with(REOPENED_BY_INCIDENT)),
        "{moves:?}"
    );

    // Only OneUptime reopens an episode for its rule: a person who asks to is held to the state
    // move rule, which keeps a resolved episode from moving back up the list.
    resolve(
        &service,
        "IncidentEpisodeStateTimeline",
        "incidentEpisodeId",
        "incidentStateId",
        &episode,
        INCIDENT_RESOLVED,
    )
    .await?;
    let mut ada = InteractionProps::for_user(ADA, Some(PROJECT));
    ada.current_plan = Some(PlanType::Enterprise);
    ada.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let mut asked = CreateBy::new(
        obj(
            json!({"projectId": PROJECT, "incidentEpisodeId": episode, "incidentStateId": INCIDENT_STATE}),
        ),
        ada,
    );
    asked
        .misc_data_props
        .insert("isGroupingRuleReopen".to_string(), json!(true));
    let refused = service
        .create_with(
            find_table("IncidentEpisodeStateTimeline").ok_or("no table")?,
            asked,
        )
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(refusal)) if refusal.contains("cannot transition to")),
        "{refused:?}"
    );
    let state: String = sqlx::query_scalar(
        r#"SELECT "currentIncidentStateId"::text FROM "IncidentEpisode" WHERE "_id" = $1::uuid"#,
    )
    .bind(&episode)
    .fetch_one(&pool)
    .await?;
    assert_eq!(state, INCIDENT_RESOLVED);
    Ok(())
}

#[test]
fn an_alert_episode_a_rule_reopens_counts_it_and_tells_its_owners_until_it_flaps() -> TestResult {
    on_a_deep_stack(an_alert_episode_a_rule_reopens)
}

async fn an_alert_episode_a_rule_reopens() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    seed_rule(
        &pool,
        "AlertGroupingRule",
        ALERT_RULE,
        "alertGroupingRuleId",
    )
    .await?;
    seed_reopening(&pool, "AlertGroupingRule", ALERT_RULE).await?;
    // Three alerts within an hour make the episode flap, and hold it 20 minutes.
    execute(
        &pool,
        &format!(r#"UPDATE "AlertGroupingRule" SET "enableFlappingDetection" = TRUE, "flappingAlertCountThreshold" = 3, "flappingWindowMinutes" = 60, "flappingCooldownMinutes" = 20 WHERE "_id" = '{ALERT_RULE}'"#),
    )
    .await?;
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service(&pool, &workflows, &audit)?;
    let alert = |title: &str| json!({"projectId": PROJECT, "title": title, "alertSeverityId": ALERT_SEVERITY});

    let first = create(&service, "Alert", alert("Disk full")).await?;
    let episode: String = sqlx::query_scalar(
        r#"SELECT "alertEpisodeId"::text FROM "AlertEpisodeMember" WHERE "alertId" = $1::uuid"#,
    )
    .bind(&first)
    .fetch_one(&pool)
    .await?;
    // Resolved, then reopened by a second alert and, resolved again, by a third.
    for title in ["Disk full again", "Disk full a third time"] {
        resolve(
            &service,
            "AlertEpisodeStateTimeline",
            "alertEpisodeId",
            "alertStateId",
            &episode,
            ALERT_RESOLVED,
        )
        .await?;
        create(&service, "Alert", alert(title)).await?;
    }
    let rows = timeline_rows(
        &pool,
        "AlertEpisodeStateTimeline",
        "alertEpisodeId",
        "alertStateId",
        &episode,
    )
    .await?;
    let reopens: Vec<(Option<&str>, bool)> = rows
        .iter()
        .filter(|(state, _, _)| state == ALERT_STATE)
        .skip(1)
        .map(|(_, cause, told)| (cause.as_deref(), *told))
        .collect();
    // The first reopen tells its owners; the second, which makes it flap, does not page them again.
    assert_eq!(
        reopens,
        vec![
            (Some(REOPENED_BY_ALERT), false),
            (Some(REOPENED_BY_ALERT), true)
        ]
    );
    // Both reopens are counted, and the episode is open and flapping.
    let episode_now: (String, i32, bool, Option<String>) = sqlx::query_as(
        r#"SELECT "currentAlertStateId"::text, COALESCE("reopenCount", 0), COALESCE("isFlapping", FALSE), "resolvedAt"::text
           FROM "AlertEpisode" WHERE "_id" = $1::uuid"#,
    )
    .bind(&episode)
    .fetch_one(&pool)
    .await?;
    assert_eq!(episode_now, (ALERT_STATE.to_string(), 2, true, None));
    // Its feed says once that it started to flap, in Node's words.
    let flapping: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor" FROM "AlertEpisodeFeed"
           WHERE "alertEpisodeId" = $1::uuid AND "alertEpisodeFeedEventType" = 'EpisodeUpdated'
             AND "feedInfoInMarkdown" LIKE '%Flapping%'"#,
    )
    .bind(&episode)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        flapping,
        vec![(
            "⚠️ **Flapping detected** — 3 alerts arrived within 60 minutes.".to_string(),
            Some("Auto-resolve will wait at least **20 minutes** after all alerts resolve, and extra reopen notifications are dampened until this episode stabilizes.".to_string()),
            Some("#ffbf53".to_string()),
        )]
    );
    Ok(())
}

#[test]
fn records_that_join_and_leave_an_episode_are_told_to_open_pages() -> TestResult {
    on_a_deep_stack(records_join_and_leave_an_episode)
}

/// Open pages hear that an incident or an alert changed when its rule puts it in an episode, and
/// when it is taken out of it (#17123).
async fn records_join_and_leave_an_episode() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let pages = Arc::new(RecordingRealtimeEmitter::default());
    let service = service_with(
        &pool,
        PgServiceConfig {
            realtime_emitter: Some(Arc::clone(&pages) as _),
            ..PgServiceConfig::default()
        },
    )?;
    let incident = json!({
        "projectId": PROJECT, "title": "Checkout down", "incidentSeverityId": INCIDENT_SEVERITY
    });
    let alert = json!({
        "projectId": PROJECT, "title": "Checkout slow", "alertSeverityId": ALERT_SEVERITY
    });
    for (table, record, rules, rule, rule_column) in [
        (
            "Incident",
            incident,
            "IncidentGroupingRule",
            INCIDENT_RULE,
            "incidentGroupingRuleId",
        ),
        (
            "Alert",
            alert,
            "AlertGroupingRule",
            ALERT_RULE,
            "alertGroupingRuleId",
        ),
    ] {
        let updates = |id: &str| {
            let events = pages.events();
            let of_record = events.iter().filter(|event| {
                event.table_name == table && event.event_type == "update" && event.record_id == id
            });
            of_record.count()
        };
        let alone = create(&service, table, record.clone()).await?;
        seed_rule(&pool, rules, rule, rule_column).await?;
        let joined = create(&service, table, record).await?;
        let told = updates(&joined);
        assert_eq!(told, updates(&alone) + 1, "{table} joined an episode");

        let (members, column) = (format!("{table}EpisodeMember"), table.to_lowercase());
        let member: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{members}" WHERE "{column}Id" = $1::uuid"#
        )))
        .bind(&joined)
        .fetch_one(&pool)
        .await?;
        let members = find_table(&members).ok_or("no table")?;
        service
            .delete_one_by_id(members, member, false, &InteractionProps::root())
            .await?;
        assert_eq!(updates(&joined), told + 1, "{table} left it");
        let episode: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}EpisodeId" FROM "{table}" WHERE "_id" = $1::uuid"#
        )))
        .bind(&joined)
        .fetch_one(&pool)
        .await?;
        assert_eq!(episode, None);
    }
    Ok(())
}
