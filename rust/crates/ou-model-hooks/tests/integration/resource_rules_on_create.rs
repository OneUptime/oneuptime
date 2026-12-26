//! A resource's label and owner rules, applied as it is created (`ou_model_hooks::resource_rules`,
//! Node's `<Resource>LabelRuleEngineService.applyRulesTo<Resource>` and its owner twin in each
//! `<Resource>Service.onCreateSuccess`, #14664), through the service every create of the
//! Dashboard and the API runs through, over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): which labels and
//! owners every enabled rule of the project gives a new resource of each kind, whom they tell,
//! what each resource's feed says of it in Node's words, and what a database and a queue record
//! as their rules' own.

use async_trait::async_trait;
use ou_db_pg::{
    find_column, find_relation, find_table, join_table_columns, AuditUpdate, CreateBy, DbError,
    HookContext, InteractionProps, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor,
};
use ou_jobs::PgJobQueue;
use ou_model_hooks::resource_rules::{
    apply_queued_rules, kinds_ruled_on_create, ruled_resource, run_resource_pass,
    ResourceRuleAction, ResourceRulePass, RuledResource, APPLY_RULES_JOB, RULED_RESOURCES,
};
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// Another project, whose rules never reach this one's resources.
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
/// A member of the project.
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
/// The project's owner, a member too.
const BO: &str = "a0000000-0000-4000-8000-000000000002";
/// Somebody who is not a member of the project.
const CAL: &str = "a0000000-0000-4000-8000-000000000003";
/// One of the project's teams.
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
/// The monitor status a monitor starts in.
const OPERATIONAL: &str = "44444444-4444-4444-8444-444444444444";
/// Where the dashboard is when nothing is set.
const DASHBOARD: &str = "http://localhost/dashboard";

fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("no table is named {name}").into())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A database copied from Node's baseline, with the project, its members, a person who is not
/// one, its team, another project and the status monitors start in.
async fn database() -> TestResult<Option<(TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    for (project, name) in [(PROJECT, "Acme"), (OTHER_PROJECT, "Other")] {
        seed_in(
            &pool,
            "Project",
            None,
            json!({ "_id": project, "name": name, "slug": name.to_lowercase() }),
        )
        .await?;
    }
    for (user, name) in [
        (ADA, "Ada Lovelace"),
        (BO, "Bo Owner"),
        (CAL, "Cal Stranger"),
    ] {
        let first = name.split(' ').next().unwrap_or(name).to_lowercase();
        let row = json!({ "_id": user, "name": name, "email": format!("{first}@example.com"), "slug": first });
        seed_in(&pool, "User", None, row).await?;
    }
    seed(
        &pool,
        "Team",
        json!({ "_id": TEAM, "name": "SRE", "slug": "sre" }),
    )
    .await?;
    for user in [ADA, BO] {
        let row = json!({ "teamId": TEAM, "userId": user, "hasAcceptedInvitation": true });
        seed(&pool, "TeamMember", row).await?;
    }
    let status = json!({ "_id": OPERATIONAL, "name": "Operational", "color": "#22c55e", "priority": 1, "isOperationalState": true });
    seed(&pool, "MonitorStatus", status).await?;
    Ok(Some((database, pool)))
}

/// Writes `value` into `table_name` with SQL of the test's own, in `project` when one is given,
/// and answers its id: the rules and the people a create finds already there.
async fn seed_in(
    pool: &PgPool,
    table_name: &str,
    project: Option<&str>,
    value: Value,
) -> TestResult<String> {
    let mut row = object(value);
    let id = row
        .entry("_id")
        .or_insert_with(|| json!(Uuid::new_v4().to_string()))
        .as_str()
        .unwrap_or_default()
        .to_string();
    row.entry("version").or_insert(json!(1));
    if let Some(project) = project {
        row.entry("projectId").or_insert(json!(project));
    }
    let name = row.get("name").and_then(Value::as_str).map(str::to_string);
    if let (Some(name), Some(_)) = (name, find_column(table(table_name)?, "slug")) {
        let slug = format!("{}-{}", name.to_lowercase().replace(' ', "-"), &id[..8]);
        row.entry("slug").or_insert(json!(slug));
    }
    let columns: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
    let columns = columns.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table_name}" ({columns})
           SELECT {columns} FROM json_populate_record(NULL::"{table_name}", $1::json)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row))
        .execute(pool)
        .await?;
    Ok(id)
}

/// The same, in the project.
async fn seed(pool: &PgPool, table_name: &str, value: Value) -> TestResult<String> {
    seed_in(pool, table_name, Some(PROJECT), value).await
}

/// Names `ids` in the list `list` of the rule `rule` of `rule_table`, in the list's join table.
async fn link(
    pool: &PgPool,
    (rule_table, rule): (&str, &str),
    list: &str,
    ids: &[&str],
) -> TestResult {
    let rules = table(rule_table)?;
    let relation = find_relation(rules, list).ok_or(format!("{rule_table}.{list}"))?;
    let join = relation.join_table.ok_or(format!("{rule_table}.{list}"))?;
    let (rule_column, item_column) = join_table_columns(rules, relation);
    for id in ids {
        let sql = format!(
            r#"INSERT INTO "{join}" ("{rule_column}", "{item_column}") VALUES ($1::uuid, $2::uuid)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(rule)
            .bind(id)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A rule of `rule_table`: `row`'s columns, the labels it matches on in `matched_on`, and what
/// it adds - labels, or people and teams.
struct Rule<'a> {
    row: Value,
    matched_on: Option<(&'a str, &'a [&'a str])>,
    labels: &'a [&'a str],
    users: &'a [&'a str],
    teams: &'a [&'a str],
}

impl<'a> Rule<'a> {
    fn new(row: Value) -> Self {
        Self {
            row,
            matched_on: None,
            labels: &[],
            users: &[],
            teams: &[],
        }
    }

    fn labels(mut self, labels: &'a [&'a str]) -> Self {
        self.labels = labels;
        self
    }

    fn owners(mut self, users: &'a [&'a str], teams: &'a [&'a str]) -> Self {
        self.users = users;
        self.teams = teams;
        self
    }

    fn matching_labels(mut self, list: &'a str, labels: &'a [&'a str]) -> Self {
        self.matched_on = Some((list, labels));
        self
    }

    async fn seed(self, pool: &PgPool, rule_table: &str) -> TestResult<String> {
        self.seed_in(pool, rule_table, PROJECT).await
    }

    async fn seed_in(self, pool: &PgPool, rule_table: &str, project: &str) -> TestResult<String> {
        let rule = seed_in(pool, rule_table, Some(project), self.row).await?;
        if let Some((list, labels)) = self.matched_on {
            link(pool, (rule_table, &rule), list, labels).await?;
        }
        for (list, ids) in [
            ("labelsToAdd", self.labels),
            ("ownerUsers", self.users),
            ("ownerTeams", self.teams),
        ] {
            if !ids.is_empty() {
                link(pool, (rule_table, &rule), list, ids).await?;
            }
        }
        Ok(rule)
    }
}

/// The service the API creates records with, with the model hooks.
fn service(pool: &PgPool) -> TestResult<PgService> {
    service_telling(pool, Arc::default())
}

/// The same, with the audit log it tells.
fn service_telling(pool: &PgPool, audit: Arc<RecordingAuditEmitter>) -> TestResult<PgService> {
    service_over(PgHookRegistry::new(), pool, audit)
}

/// The same, with the `hooks` a test registered beside.
fn service_over(
    mut hooks: PgHookRegistry,
    pool: &PgPool,
    audit: Arc<RecordingAuditEmitter>,
) -> TestResult<PgService> {
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new().with_postgres(pool.clone()),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            audit_emitter: Some(audit),
            ..PgServiceConfig::default()
        },
    ))
}

/// Creates `data` in `table_name`, as OneUptime, through the service: the id of what it made.
async fn create(service: &PgService, table_name: &str, data: Value) -> TestResult<String> {
    create_with(service, table_name, data, Map::new()).await
}

/// The same, with the create's misc data.
async fn create_with(
    service: &PgService,
    table_name: &str,
    data: Value,
    misc: Map<String, Value>,
) -> TestResult<String> {
    let mut row = object(data);
    row.insert("projectId".to_string(), json!(PROJECT));
    let mut create = CreateBy::new(row, InteractionProps::root());
    create.misc_data_props = misc;
    let created = service.create_with(table(table_name)?, create).await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no _id")?
        .to_string())
}

/// A row of each kind, named `name`, with what its table requires beside.
fn row_of(kind: &RuledResource, name: &str) -> Value {
    let identifier = format!("{name}-id");
    match kind.table {
        "CloudResource" => json!({ "name": name, "resourceIdentifier": identifier }),
        "DataAsset" => json!({ "name": name, "assetKey": identifier }),
        "DataPipeline" => json!({
            "jobNamespace": "airflow://prod",
            "jobName": name,
            "pipelineKey": format!("airflow://prod/{name}"),
        }),
        "DataStore" => json!({ "name": name, "storeKey": identifier, "kind": "postgresql" }),
        "DatabaseServer" => {
            json!({ "name": name, "databaseIdentifier": identifier, "dbSystem": "postgresql" })
        }
        "DockerHost" | "Host" | "PodmanHost" => {
            json!({ "name": name, "hostIdentifier": identifier })
        }
        "KubernetesCluster" => json!({ "name": name, "clusterIdentifier": identifier }),
        "MessageQueue" => json!({
            "name": name, "queueIdentifier": identifier, "messagingSystem": "kafka",
            "destinationName": name,
        }),
        "Monitor" => json!({
            "name": name, "monitorType": "Manual", "currentMonitorStatusId": OPERATIONAL,
        }),
        "NetworkDevice" => json!({ "name": name, "hostname": identifier }),
        "RumApplication" => json!({ "name": name, "appIdentifier": identifier }),
        "ServerlessFunction" => json!({ "name": name, "functionIdentifier": identifier }),
        "ServiceLevelObjective" => json!({ "name": name, "targetPercentage": "99.9" }),
        "XcpNgPool" => json!({ "name": name, "poolIdentifier": identifier }),
        _ => json!({ "name": name }),
    }
}

/// The labels of the resource `id` of `kind`, in their order.
async fn labels_of(pool: &PgPool, kind: &RuledResource, id: &str) -> TestResult<Vec<String>> {
    let resources = table(kind.table)?;
    let relation = find_relation(resources, "labels").ok_or("labels")?;
    let join = relation.join_table.ok_or("labels")?;
    let (record_column, label_column) = join_table_columns(resources, relation);
    let sql = format!(
        r#"SELECT "{label_column}"::text FROM "{join}" WHERE "{record_column}" = $1::uuid
           ORDER BY "{label_column}""#
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(pool)
        .await?)
}

/// The owners of `column` (`userId`, `teamId`) of the resource `id` of `kind`, each with
/// whether it is told already (`isOwnerNotified`) and who wrote it.
async fn owners_of(
    pool: &PgPool,
    kind: &RuledResource,
    column: &str,
    id: &str,
) -> TestResult<Vec<(String, bool, Option<String>)>> {
    let owners = if column == "userId" {
        format!("{}OwnerUser", kind.table)
    } else {
        format!("{}OwnerTeam", kind.table)
    };
    let sql = format!(
        r#"SELECT "{column}"::text, "isOwnerNotified", "createdByUserId"::text FROM "{owners}"
           WHERE "{}" = $1::uuid AND "deletedAt" IS NULL ORDER BY "{column}""#,
        kind.record_column
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(pool)
        .await?)
}

/// The feed items of `event_type` the resource `id` has in `feed`, as its feed reads them.
async fn feed_of(
    pool: &PgPool,
    (feed, record_column, event_column): (&str, &str, &str),
    id: &str,
    event_type: &str,
) -> TestResult<Vec<(String, Option<String>, Option<String>)>> {
    let sql = format!(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor" FROM "{feed}"
           WHERE "{record_column}" = $1::uuid AND "{event_column}" = $2 ORDER BY "createdAt""#
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(event_type)
        .fetch_all(pool)
        .await?)
}

fn kind(table_name: &str) -> TestResult<&'static RuledResource> {
    kinds_ruled_on_create()
        .find(|kind| kind.table == table_name)
        .ok_or_else(|| format!("{table_name} is not ruled on create").into())
}

/// A resource of every kind, created through its table, takes the labels of the project's
/// enabled label rule and the people and teams of its owner rule, told as the rule says - and
/// nothing of a rule another project has or one that is turned off.
#[tokio::test]
async fn every_kind_takes_its_projects_rules_when_it_is_created() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let label = seed(
        &pool,
        "Label",
        json!({ "name": "Auto", "color": "#000000" }),
    )
    .await?;
    let off = seed(&pool, "Label", json!({ "name": "Off", "color": "#000000" })).await?;
    let elsewhere = seed_in(
        &pool,
        "Label",
        Some(OTHER_PROJECT),
        json!({ "name": "Elsewhere", "color": "#000000" }),
    )
    .await?;
    let kinds: Vec<&RuledResource> = kinds_ruled_on_create().collect();
    assert_eq!(kinds.len(), 27);
    for kind in kinds {
        let rules = |action: &str| format!("{}{action}Rule", kind.table);
        if kind.has_label_rules {
            Rule::new(json!({ "name": "Everything" }))
                .labels(&[label.as_str()])
                .seed(&pool, &rules("Label"))
                .await?;
            Rule::new(json!({ "name": "Off", "isEnabled": false }))
                .labels(&[off.as_str()])
                .seed(&pool, &rules("Label"))
                .await?;
            Rule::new(json!({ "name": "Elsewhere" }))
                .labels(&[elsewhere.as_str()])
                .seed_in(&pool, &rules("Label"), OTHER_PROJECT)
                .await?;
        }
        Rule::new(json!({ "name": "Owners" }))
            .owners(&[ADA], &[TEAM])
            .seed(&pool, &rules("Owner"))
            .await?;
        Rule::new(json!({ "name": "Quiet", "notifyOwners": false }))
            .owners(&[BO], &[])
            .seed(&pool, &rules("Owner"))
            .await?;
        Rule::new(json!({ "name": "Elsewhere" }))
            .owners(&[CAL], &[])
            .seed_in(&pool, &rules("Owner"), OTHER_PROJECT)
            .await?;

        let id = create(&service, kind.table, row_of(kind, "checkout")).await?;

        if kind.has_label_rules {
            let labels = labels_of(&pool, kind, &id).await?;
            assert_eq!(labels, vec![label.clone()], "{}", kind.table);
        }
        // Ada and the team are told; Bo, added by a rule that says nothing, is not.
        let mut users = owners_of(&pool, kind, "userId", &id).await?;
        users.sort();
        assert_eq!(
            users,
            vec![(ADA.to_string(), false, None), (BO.to_string(), true, None)],
            "{}",
            kind.table
        );
        let teams = owners_of(&pool, kind, "teamId", &id).await?;
        assert_eq!(
            teams,
            vec![(TEAM.to_string(), false, None)],
            "{}",
            kind.table
        );
    }
    Ok(())
}

/// Every enabled rule of a host's project is applied to it at once: the labels of every rule
/// that matches, each once and only the project's; then the owners of every owner rule that
/// matches what the host has now - a label a label rule added included - each once, told when
/// one of the rules naming them tells, and somebody who is not a member skipped. Its feed says
/// which rules did it.
#[tokio::test]
async fn a_hosts_rules_are_applied_together_when_it_is_created() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let mut labels = Vec::new();
    for name in ["Web", "Prod", "Edge", "Db", "Off"] {
        let row = json!({ "name": name, "color": "#000000" });
        labels.push(seed(&pool, "Label", row).await?);
    }
    let [web, prod, edge, db, off] = labels.as_slice() else {
        return Err("five labels".into());
    };
    // Read newest first, as Node's findBy read them.
    Rule::new(json!({ "name": "Web hosts", "hostNamePattern": "^WEB", "createdAt": "2026-01-03T00:00:00Z" }))
        .labels(&[web.as_str(), prod.as_str()])
        .seed(&pool, "HostLabelRule")
        .await?;
    Rule::new(json!({ "name": "Everything", "createdAt": "2026-01-02T00:00:00Z" }))
        .labels(&[prod.as_str(), edge.as_str()])
        .seed(&pool, "HostLabelRule")
        .await?;
    // Matches, adds nothing: not named.
    Rule::new(json!({ "name": "Adds nothing", "createdAt": "2026-01-01T00:00:00Z" }))
        .seed(&pool, "HostLabelRule")
        .await?;
    Rule::new(json!({ "name": "Databases", "hostNamePattern": "^db" }))
        .labels(&[db.as_str()])
        .seed(&pool, "HostLabelRule")
        .await?;
    Rule::new(json!({ "name": "Off", "isEnabled": false }))
        .labels(&[off.as_str()])
        .seed(&pool, "HostLabelRule")
        .await?;
    // Matches on a label only a label rule gives the host; adds Ada without a word.
    Rule::new(json!({ "name": "Edge owners", "notifyOwners": false, "createdAt": "2026-01-03T00:00:00Z" }))
        .matching_labels("hostLabels", &[edge.as_str()])
        .owners(&[ADA], &[])
        .seed(&pool, "HostOwnerRule")
        .await?;
    // Tells Ada too, so she is told; Cal is no member.
    Rule::new(json!({ "name": "Web owners", "hostNamePattern": "web", "createdAt": "2026-01-02T00:00:00Z" }))
        .owners(&[ADA, CAL], &[TEAM])
        .seed(&pool, "HostOwnerRule")
        .await?;
    // Matches, but its one owner is skipped: it adds nobody, and is not credited.
    Rule::new(json!({ "name": "Strangers", "createdAt": "2026-01-01T00:00:00Z" }))
        .owners(&[CAL], &[])
        .seed(&pool, "HostOwnerRule")
        .await?;
    Rule::new(json!({ "name": "Database owners", "hostNamePattern": "^db" }))
        .owners(&[BO], &[])
        .seed(&pool, "HostOwnerRule")
        .await?;

    let host = kind("Host")?;
    let id = create(
        &service,
        "Host",
        json!({ "name": "web-1", "hostIdentifier": "web-1" }),
    )
    .await?;

    let mut expected = vec![web.clone(), prod.clone(), edge.clone()];
    expected.sort();
    assert_eq!(labels_of(&pool, host, &id).await?, expected);
    assert_eq!(
        owners_of(&pool, host, "userId", &id).await?,
        vec![(ADA.to_string(), false, None)]
    );
    assert_eq!(
        owners_of(&pool, host, "teamId", &id).await?,
        vec![(TEAM.to_string(), false, None)]
    );
    let feed = ("HostFeed", "hostId", "hostFeedEventType");
    let link = format!("[Host web-1]({DASHBOARD}/{PROJECT}/host/{id})");
    assert_eq!(
        feed_of(&pool, feed, &id, "LabelRuleExecuted").await?,
        vec![(
            format!("🏷️ 3 label(s) were attached to {link} by label rules."),
            Some("**Label rules that matched**: `Web hosts`, `Everything`".to_string()),
            Some("#a855f7".to_string()),
        )]
    );
    assert_eq!(
        feed_of(&pool, feed, &id, "OwnerRuleExecuted").await?,
        vec![(
            format!("👥 Owners were added to {link} by 2 owner rules."),
            Some("**Owner rules that matched**: `Edge owners`, `Web owners`".to_string()),
            Some("#a855f7".to_string()),
        )]
    );
    // Each owner added through its table, whose own hooks say so in the host's feed.
    let added = feed_of(&pool, feed, &id, "OwnerUserAdded").await?;
    assert_eq!(added.len(), 1, "{added:?}");
    let added = feed_of(&pool, feed, &id, "OwnerTeamAdded").await?;
    assert_eq!(added.len(), 1, "{added:?}");
    Ok(())
}

/// A monitor's rules, which its own hooks apply, say in its feed every rule that matched and
/// what they did: the labels they added, the owners they assigned - not one its create form
/// picked, which it has already - and the one they could not.
#[tokio::test]
async fn a_monitors_feed_says_what_its_rules_did() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let prod = seed(
        &pool,
        "Label",
        json!({ "name": "Prod", "color": "#000000" }),
    )
    .await?;
    let web = seed(&pool, "Label", json!({ "name": "Web", "color": "#000000" })).await?;
    Rule::new(json!({ "name": "Checkout", "monitorNamePattern": "checkout", "createdAt": "2026-01-03T00:00:00Z" }))
        .labels(&[prod.as_str()])
        .seed(&pool, "MonitorLabelRule")
        .await?;
    Rule::new(json!({ "name": "Web", "createdAt": "2026-01-02T00:00:00Z" }))
        .labels(&[web.as_str(), prod.as_str()])
        .seed(&pool, "MonitorLabelRule")
        .await?;
    // A monitor's feed names every rule that matched, one that adds nothing too.
    Rule::new(json!({ "name": "Watch", "createdAt": "2026-01-01T00:00:00Z" }))
        .seed(&pool, "MonitorLabelRule")
        .await?;
    Rule::new(json!({ "name": "Team", "createdAt": "2026-01-02T00:00:00Z" }))
        .owners(&[BO], &[TEAM])
        .seed(&pool, "MonitorOwnerRule")
        .await?;
    Rule::new(json!({ "name": "People", "createdAt": "2026-01-01T00:00:00Z" }))
        .owners(&[ADA, CAL], &[])
        .seed(&pool, "MonitorOwnerRule")
        .await?;

    let monitor = ruled_resource("Monitor").ok_or("a monitor has no rules")?;
    let misc = object(json!({ "ownerUsers": [BO] }));
    let id = create_with(&service, "Monitor", row_of(monitor, "Checkout API"), misc).await?;

    let mut expected = vec![prod.clone(), web.clone()];
    expected.sort();
    assert_eq!(labels_of(&pool, monitor, &id).await?, expected);
    // Bo, picked on the form, is there once.
    let users: Vec<String> = owners_of(&pool, monitor, "userId", &id)
        .await?
        .into_iter()
        .map(|(user, _, _)| user)
        .collect();
    assert_eq!(users, vec![ADA.to_string(), BO.to_string()]);
    let feed = ("MonitorFeed", "monitorId", "monitorFeedEventType");
    assert_eq!(
        feed_of(&pool, feed, &id, "LabelRuleExecuted").await?,
        vec![(
            "🏷️ **Monitor Label Rules executed:** **Checkout**, **Web**, **Watch**\n\nAdded the following labels to the monitor:\n- Prod\n- Web".to_string(),
            None,
            Some("#6366f1".to_string()),
        )]
    );
    assert_eq!(
        feed_of(&pool, feed, &id, "OwnerRuleExecuted").await?,
        vec![(
            "🛡️ **Monitor Owner Rules executed:** **Team**, **People**\n\nAssigned the following owners to the monitor:\n- 👤 Ada Lovelace\n- 👥 SRE\n\nDid not assign the following owner to the monitor:\n- 👤 Cal Stranger, who is not a member of this project".to_string(),
            None,
            Some("#6366f1".to_string()),
        )]
    );
    Ok(())
}

/// What a database's and a queue's rules add on create is recorded as theirs
/// (`automaticAssignments`), so it does not keep them from being archived; a queue's rule reads
/// its messaging system.
#[tokio::test]
async fn databases_and_queues_record_what_their_rules_add() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let prod = seed(
        &pool,
        "Label",
        json!({ "name": "Prod", "color": "#000000" }),
    )
    .await?;
    for (kind_name, matching) in [
        (
            "DatabaseServer",
            json!({ "name": "Orders", "databaseServerNamePattern": "orders" }),
        ),
        (
            "MessageQueue",
            json!({ "name": "Kafka", "messageQueueSystemPattern": "^Apache Kafka$" }),
        ),
    ] {
        let kind = kind(kind_name)?;
        Rule::new(matching.clone())
            .labels(&[prod.as_str()])
            .seed(&pool, &format!("{kind_name}LabelRule"))
            .await?;
        Rule::new(matching)
            .owners(&[ADA], &[TEAM])
            .seed(&pool, &format!("{kind_name}OwnerRule"))
            .await?;
        let id = create(&service, kind_name, row_of(kind, "orders")).await?;
        assert_eq!(labels_of(&pool, kind, &id).await?, vec![prod.clone()]);
        let sql =
            format!(r#"SELECT "automaticAssignments" FROM "{kind_name}" WHERE "_id" = $1::uuid"#);
        let assigned: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(&id)
            .fetch_one(&pool)
            .await?;
        let assigned = assigned.unwrap_or_default();
        assert_eq!(assigned["labelIds"], json!([prod]), "{kind_name}");
        assert_eq!(assigned["ownerUserIds"], json!([ADA]), "{kind_name}");
        assert_eq!(assigned["ownerTeamIds"], json!([TEAM]), "{kind_name}");
    }
    Ok(())
}

/// The entries of the audit log that tell the labels of the host `id`: who by, and which labels it
/// had and has.
fn labels_told(audit: &RecordingAuditEmitter, id: &str) -> Vec<(Option<String>, Value, Value)> {
    let of_the_host =
        |update: &AuditUpdate| update.event.table_name == "Host" && update.event.record_id == id;
    let mut told = Vec::new();
    for update in audit.updates().into_iter().filter(of_the_host) {
        assert_eq!(update.event.tenant_id.as_deref(), Some(PROJECT));
        let (before, after) = (Value::Object(update.before), Value::Object(update.after));
        told.push((update.event.actor_id, before, after));
    }
    told
}

/// What a label rule adds is one entry of the audit log that holds the labels and nothing else,
/// with their names before and after (#17283): for a new record as OneUptime's own change, and for
/// "Run now" as the change of whoever pressed the button.
#[tokio::test]
async fn labels_a_rule_adds_are_told_to_the_audit_log_before_and_after() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = service_telling(&pool, audit.clone())?;
    let mut labels = Vec::new();
    for name in ["Prod", "Web", "Linux"] {
        let row = json!({ "name": name, "color": "#000000" });
        labels.push(seed(&pool, "Label", row).await?);
    }
    let [prod, web, linux] = labels.as_slice() else {
        return Err("three labels".into());
    };
    let named = |labels: &[(&str, &str)]| {
        let mut labels: Vec<Value> = labels
            .iter()
            .map(|(id, name)| json!({ "_id": id, "name": name }))
            .collect();
        labels.sort_by_key(|label| label["_id"].to_string());
        json!({ "labels": labels })
    };
    Rule::new(json!({ "name": "Web hosts", "hostNamePattern": "web" }))
        .labels(&[web])
        .seed(&pool, "HostLabelRule")
        .await?;
    let host = json!({ "name": "web-1", "hostIdentifier": "web-1", "labels": [prod] });
    let host = create(&service, "Host", host).await?;
    let (one, two) = (
        named(&[(prod, "Prod")]),
        named(&[(prod, "Prod"), (web, "Web")]),
    );
    assert_eq!(
        labels_told(&audit, &host),
        [(None, one.clone(), two.clone())]
    );

    let rule = Rule::new(json!({ "name": "All hosts" }))
        .labels(&[web, linux])
        .seed(&pool, "HostLabelRule")
        .await?;
    let pass = ResourceRulePass {
        kind: kind("Host")?,
        action: ResourceRuleAction::AddLabels,
        rule_id: rule.parse()?,
        project_id: PROJECT.parse()?,
        cursor: None,
        notify_owners: false,
        props: InteractionProps::for_user(ADA, Some(PROJECT.to_string())),
    };
    let dashboard = DashboardUrl::default();
    let done = run_resource_pass(&pool, &service, &dashboard, &pass).await?;
    assert_eq!((done.resources_updated, done.items_added), (1, 1));
    let three = named(&[(prod, "Prod"), (web, "Web"), (linux, "Linux")]);
    let by_ada = (Some(ADA.to_string()), two.clone(), three);
    assert_eq!(labels_told(&audit, &host), [(None, one, two), by_ada]);

    // A rule that adds nothing leaves no entry.
    run_resource_pass(&pool, &service, &dashboard, &pass).await?;
    assert_eq!(labels_told(&audit, &host).len(), 2);
    Ok(())
}

/// Somebody else who adds the owner a rule is about to add, once the rule has read who owns the
/// record.
struct AddsTheOwnerFirst(PgPool);

#[async_trait]
impl ModelHooks for AddsTheOwnerFirst {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let owner = Value::Object(create_by.data.clone());
        seed_in(&self.0, ctx.table.table_name, None, owner)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(OnCreate::new(create_by))
    }
}

/// An owner who was added between the read and the write of a rule is one already (#18108): the
/// rule adds the others, and nothing of it failed.
#[tokio::test]
async fn an_owner_added_while_the_rule_runs_is_no_failure() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    for kind_name in ["Host", "ServiceLevelObjective"] {
        let kind = kind(kind_name)?;
        let mut hooks = PgHookRegistry::new();
        let somebody_else = Arc::new(AddsTheOwnerFirst(pool.clone()));
        hooks.register_additional(&format!("{kind_name}OwnerUser"), somebody_else)?;
        let service = service_over(hooks, &pool, Arc::default())?;
        let id = create(&service, kind_name, row_of(kind, "web")).await?;
        let rule = Rule::new(json!({ "name": "Every one" }))
            .owners(&[ADA], &[TEAM])
            .seed(&pool, &format!("{kind_name}OwnerRule"))
            .await?;
        let pass = ResourceRulePass {
            kind,
            action: ResourceRuleAction::AddOwners,
            rule_id: rule.parse()?,
            project_id: PROJECT.parse()?,
            cursor: None,
            notify_owners: true,
            props: InteractionProps::for_user(BO, Some(PROJECT.to_string())),
        };
        let done = run_resource_pass(&pool, &service, &DashboardUrl::default(), &pass).await?;
        assert_eq!(done.resources_failed, 0, "{kind_name}: {done:?}");
        // The team: Ada was added by somebody else.
        assert_eq!(done.items_added, 1, "{kind_name}: {done:?}");
        for (column, owner) in [("userId", ADA), ("teamId", TEAM)] {
            let owners = owners_of(&pool, kind, column, &id).await?;
            let owners: Vec<&str> = owners.iter().map(|(id, ..)| id.as_str()).collect();
            assert_eq!(owners, [owner], "{kind_name}");
        }
    }
    Ok(())
}

/// An SLO's rules may name it with a wildcard, and its feed credits every owner rule that
/// matched, in bold - an owner two rules name added once.
#[tokio::test]
async fn an_slos_feed_credits_every_rule_that_matched() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let prod = seed(
        &pool,
        "Label",
        json!({ "name": "Prod", "color": "#000000" }),
    )
    .await?;
    Rule::new(
        json!({ "name": "Checkout *SLOs*", "serviceLevelObjectiveNamePattern": "checkout-*" }),
    )
    .labels(&[prod.as_str()])
    .seed(&pool, "ServiceLevelObjectiveLabelRule")
    .await?;
    Rule::new(json!({ "name": "First", "createdAt": "2026-01-02T00:00:00Z" }))
        .owners(&[ADA], &[])
        .seed(&pool, "ServiceLevelObjectiveOwnerRule")
        .await?;
    Rule::new(json!({ "name": "Second", "createdAt": "2026-01-01T00:00:00Z" }))
        .owners(&[ADA], &[])
        .seed(&pool, "ServiceLevelObjectiveOwnerRule")
        .await?;

    let slo = kind("ServiceLevelObjective")?;
    let id = create(
        &service,
        "ServiceLevelObjective",
        row_of(slo, "checkout-api"),
    )
    .await?;

    assert_eq!(labels_of(&pool, slo, &id).await?, vec![prod.clone()]);
    assert_eq!(
        owners_of(&pool, slo, "userId", &id).await?,
        vec![(ADA.to_string(), false, None)]
    );
    let feed = (
        "ServiceLevelObjectiveFeed",
        "serviceLevelObjectiveId",
        "serviceLevelObjectiveFeedEventType",
    );
    let labelled = feed_of(&pool, feed, &id, "LabelRuleExecuted").await?;
    let [(info, more, _)] = labelled.as_slice() else {
        return Err(format!("one label feed item, not {labelled:?}").into());
    };
    assert!(
        info.starts_with("🏷️ 1 label(s) were attached to "),
        "{info}"
    );
    assert!(info.ends_with(" by label rule."), "{info}");
    assert_eq!(
        more.as_deref(),
        Some("**Label rules that matched**: **Checkout \\*SLOs\\***")
    );
    let owned = feed_of(&pool, feed, &id, "OwnerRuleExecuted").await?;
    let [(info, more, _)] = owned.as_slice() else {
        return Err(format!("one owner feed item, not {owned:?}").into());
    };
    assert!(info.ends_with(" by 2 owner rules."), "{info}");
    assert_eq!(
        more.as_deref(),
        Some("**Owner rules that matched**: **First**, **Second**")
    );
    Ok(())
}

/// A cloud rule written for one product is applied to that product's new rows only, by their
/// tags; an OpenStack rule about a project or a domain adds nothing to the cloud.
#[tokio::test]
async fn cloud_and_open_stack_rules_are_for_what_they_name() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let prod = seed(
        &pool,
        "Label",
        json!({ "name": "Prod", "color": "#000000" }),
    )
    .await?;
    let scoped = seed(
        &pool,
        "Label",
        json!({ "name": "Scoped", "color": "#000000" }),
    )
    .await?;
    Rule::new(json!({ "name": "Prod resources", "cloudResourceKind": "resource", "cloudTagPattern": "^env=prod$" }))
        .labels(&[prod.as_str()])
        .seed(&pool, "CloudResourceLabelRule")
        .await?;
    Rule::new(json!({ "name": "Project", "openStackProjectId": "p-1" }))
        .labels(&[scoped.as_str()])
        .seed(&pool, "OpenStackCloudLabelRule")
        .await?;
    Rule::new(json!({ "name": "Clouds" }))
        .labels(&[prod.as_str()])
        .seed(&pool, "OpenStackCloudLabelRule")
        .await?;

    let cloud = kind("CloudResource")?;
    let bucket = create(
        &service,
        "CloudResource",
        json!({
            "name": "logs", "resourceIdentifier": "arn:logs", "cloudResourceKind": "resource",
            "cloudTags": [{ "Key": "env", "Value": "prod" }],
        }),
    )
    .await?;
    let environment = create(
        &service,
        "CloudResource",
        json!({
            "name": "web", "resourceIdentifier": "env:web", "cloudResourceKind": "environment",
            "cloudTags": { "env": "prod" },
        }),
    )
    .await?;
    assert_eq!(labels_of(&pool, cloud, &bucket).await?, vec![prod.clone()]);
    assert!(labels_of(&pool, cloud, &environment).await?.is_empty());

    let open_stack = kind("OpenStackCloud")?;
    let east = create(&service, "OpenStackCloud", json!({ "name": "east" })).await?;
    assert_eq!(
        labels_of(&pool, open_stack, &east).await?,
        vec![prod.clone()]
    );
    Ok(())
}

/// Ends a create as a server that stops does: once the row is written, before its rules are
/// applied.
struct EndsTheCreate;

#[async_trait]
impl ModelHooks for EndsTheCreate {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        _created: PgRow,
    ) -> Result<PgRow, DbError> {
        Err(DbError::Failed("The server stopped.".to_string()))
    }
}

/// The jobs that wait to apply the rules of a new resource: what each is told, and in how many
/// seconds it runs.
async fn waiting_jobs(pool: &PgPool) -> TestResult<Vec<(Value, f64)>> {
    Ok(sqlx::query_as(
        r#"SELECT "payload"->'data', EXTRACT(EPOCH FROM "available_at" - now())::float8
           FROM "ou_jobs" WHERE "payload"->>'jobName' = $1 ORDER BY "id""#,
    )
    .bind(APPLY_RULES_JOB)
    .fetch_all(pool)
    .await?)
}

/// A resource of every kind whose create ended before its rules were applied gets them from the
/// job that was written with it, each once however often it runs. A create that comes to its end
/// leaves no job behind.
#[tokio::test]
async fn a_job_applies_the_rules_of_a_resource_whose_create_ended_early() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let whole = service(&pool)?;
    let label = json!({ "name": "Auto", "color": "#000000" });
    let label = seed(&pool, "Label", label).await?;
    let store = json!({ "name": "orders", "storeKey": "orders", "kind": "postgresql" });
    let store = seed(&pool, "DataStore", store).await?;
    // The rules of a monitor are applied by its own follow-up job.
    for kind in RULED_RESOURCES
        .iter()
        .filter(|kind| kind.table != "Monitor")
    {
        let table = kind.table;
        if kind.has_label_rules {
            Rule::new(json!({ "name": "Everything" }))
                .labels(&[label.as_str()])
                .seed(&pool, &format!("{table}LabelRule"))
                .await?;
        }
        Rule::new(json!({ "name": "Owners" }))
            .owners(&[ADA], &[TEAM])
            .seed(&pool, &format!("{table}OwnerRule"))
            .await?;
        let row = |name: &str| {
            let mut row = row_of(kind, name);
            if table == "DataAsset" {
                row["dataStoreId"] = json!(store);
            }
            row
        };

        let mut hooks = PgHookRegistry::new();
        hooks.register_additional(table, Arc::new(EndsTheCreate))?;
        let cut = service_over(hooks, &pool, Arc::default())?;
        assert!(create(&cut, table, row("cut")).await.is_err(), "{table}");
        let jobs = waiting_jobs(&pool).await?;
        let [(data, waits)] = jobs.as_slice() else {
            return Err(format!("{table}: {jobs:?}").into());
        };
        let id = data["recordId"].as_str().ok_or("no recordId")?;
        assert_eq!(
            data,
            &json!({ "table": table, "projectId": PROJECT, "recordId": id })
        );
        assert!((1.0..=45.0).contains(waits), "{table}: {waits}");
        assert!(owners_of(&pool, kind, "userId", id).await?.is_empty());

        for _ in 0..2 {
            apply_queued_rules(&pool, &whole, &DashboardUrl::default(), data).await?;
            if kind.has_label_rules {
                let labels = labels_of(&pool, kind, id).await?;
                assert_eq!(labels, std::slice::from_ref(&label));
            }
            for (column, owner) in [("userId", ADA), ("teamId", TEAM)] {
                let owners = owners_of(&pool, kind, column, id).await?;
                assert_eq!(owners, [(owner.to_string(), false, None)], "{table}");
            }
        }
        assert!(waiting_jobs(&pool).await?.is_empty(), "{table}");

        // The hooks of these three, which apply their rules, are another crate's.
        if !["DataAsset", "DataStore", "OnCallDutyPolicy"].contains(&table) {
            create(&whole, table, row("whole")).await?;
            assert!(waiting_jobs(&pool).await?.is_empty(), "{table}");
        }
    }
    Ok(())
}

/// Rules that could not be read when a resource was made are applied by its job as soon as they
/// can be, and those that were applied already are not applied again.
#[tokio::test]
async fn rules_that_could_not_be_read_are_applied_later() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let service = service(&pool)?;
    let label = json!({ "name": "Auto", "color": "#000000" });
    let label = seed(&pool, "Label", label).await?;
    Rule::new(json!({ "name": "Everything" }))
        .labels(&[label.as_str()])
        .seed(&pool, "HostLabelRule")
        .await?;
    Rule::new(json!({ "name": "Owners" }))
        .owners(&[ADA], &[])
        .seed(&pool, "HostOwnerRule")
        .await?;
    sqlx::raw_sql(r#"ALTER TABLE "HostLabelRule" RENAME TO "Away""#)
        .execute(&pool)
        .await?;

    let host = kind("Host")?;
    let id = create(&service, "Host", row_of(host, "web")).await?;
    assert!(labels_of(&pool, host, &id).await?.is_empty());
    let owners = owners_of(&pool, host, "userId", &id).await?;
    assert_eq!(owners, [(ADA.to_string(), false, None)]);
    let jobs = waiting_jobs(&pool).await?;
    let [(data, waits)] = jobs.as_slice() else {
        return Err(format!("one job waits: {jobs:?}").into());
    };
    assert_eq!(data["recordId"], json!(id));
    assert!(*waits <= 0.0, "it runs at once, not in {waits} s");

    let dashboard = DashboardUrl::default();
    let while_away = apply_queued_rules(&pool, &service, &dashboard, data).await;
    assert!(while_away.is_err());
    sqlx::raw_sql(r#"ALTER TABLE "Away" RENAME TO "HostLabelRule""#)
        .execute(&pool)
        .await?;
    apply_queued_rules(&pool, &service, &dashboard, data).await?;
    assert_eq!(labels_of(&pool, host, &id).await?, [label]);
    assert_eq!(owners_of(&pool, host, "userId", &id).await?, owners);
    assert!(waiting_jobs(&pool).await?.is_empty());
    Ok(())
}

/// Whoever makes a resource with SQL of its own, and applies its rules then, queues the job with
/// it that applies them otherwise.
#[test]
fn whoever_applies_the_rules_of_what_it_makes_queues_their_job_too() -> TestResult {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut folders = Vec::new();
    for entry in std::fs::read_dir(&crates)? {
        let sources = entry?.path().join("src");
        if sources.is_dir() {
            folders.push(sources);
        }
    }
    let mut makers: Vec<PathBuf> = Vec::new();
    let mut without_a_job: Vec<PathBuf> = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let text = std::fs::read_to_string(&path)?;
                let text = text.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
                let applies = text.contains(" apply_rules_to_discovered_resource(");
                if !applies || text.contains("fn apply_rules_to_discovered_resource(") {
                    continue;
                }
                if !text.contains("queue_rules_of_discovered_resource(") {
                    without_a_job.push(path.clone());
                }
                makers.push(path);
            }
        }
    }
    assert!(makers.len() >= 11, "{makers:?}");
    assert_eq!(without_a_job, Vec::<PathBuf>::new());
    Ok(())
}
