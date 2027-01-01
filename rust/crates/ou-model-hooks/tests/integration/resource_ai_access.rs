//! What OneUptime AI may do on a resource or a cluster its agent reaches, and who may say so
//! (`ou_model_hooks::resource_ai_access`, `ou_model_hooks::cloud_account`, #14524), written
//! through the service every write of the Dashboard and the API runs through, over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): letting AI do more takes an admin, doing less is open to
//! whoever may edit the resource, what the agent sets is not changed here, every change is
//! told on the resource's feed, and a delete settles what its agent had in flight.
//!
//! The entries of a command allowlist are held to what the Dashboard's own policy says of each
//! (`fixtures/ai_command_allowlists.json`, which
//! `Scripts/RustCodegen/GenerateCloudOperationCatalog.js` writes).

use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::cloud_account::ONE_CLOUD_AT_A_TIME;
use ou_model_hooks::owner_feeds::OWNED_RESOURCES;
use ou_model_hooks::resource_ai_access::settings::{admin_refusal, Place};
use ou_model_hooks::resource_ai_access::{allowlist, AiResourceType};
use ou_model_hooks::runner::kubernetes_agent_runner_name;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::future::Future;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// A member of the project: they may edit its resources.
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
/// The project's owner.
const BO: &str = "a0000000-0000-4000-8000-000000000002";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
const DASHBOARD: &str = "http://localhost/dashboard";
const YELLOW: &str = "#ffbf53";
const GRAY: &str = "#6b7280";

fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("no table is named {name}").into())
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn execute(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// A database copied from Node's baseline, holding the project and its two people.
async fn database() -> TestResult<Option<(TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{ADA}', 1, 'Ada Lovelace', 'ada@example.com', 'ada')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{BO}', 1, 'Bo Owner', 'bo@example.com', 'bo')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{ADA}', true)"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{BO}', true)"),
    ] {
        execute(&pool, &sql).await?;
    }
    Ok(Some((database, pool)))
}

/// A resource of `kind` named `name`, with every column the schema requires, and its id.
async fn insert_resource(pool: &PgPool, kind: AiResourceType, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let descriptor = table(kind.table())?;
    let mut columns = vec!["_id", "version", "projectId", "name"];
    let mut values = vec![
        format!("'{id}'"),
        "1".to_string(),
        format!("'{PROJECT}'"),
        format!("'{name}'"),
    ];
    if let Some(cloud) = kind.cloud() {
        columns.push("provider");
        values.push(format!("'{cloud}'"));
    }
    for column in descriptor.columns() {
        let is_given = columns.contains(&column.name) || column.primary;
        let is_optional = column.nullable || column.default_value.is_some();
        if is_given || is_optional || ["createdAt", "updatedAt", "deletedAt"].contains(&column.name)
        {
            continue;
        }
        columns.push(column.name);
        values.push(if column.sql_type == "uuid" {
            format!("'{}'", Uuid::new_v4())
        } else {
            format!("'{name}-{}'", column.name)
        });
    }
    let columns: Vec<String> = columns.iter().map(|name| format!("\"{name}\"")).collect();
    let sql = format!(
        "INSERT INTO \"{}\" ({}) VALUES ({})",
        kind.table(),
        columns.join(", "),
        values.join(", ")
    );
    execute(pool, &sql).await?;
    Ok(id)
}

/// The AI agent of `resource`, reporting `ai_settings` of its own when it has any.
async fn insert_agent(
    pool: &PgPool,
    kind: AiResourceType,
    resource: Uuid,
    ai_settings: Option<Value>,
) -> TestResult {
    let mut posture = json!({
        "resourceType": kind.name(), "resourceIdentifier": "web-1", "reachable": true
    });
    if let (Some(posture), Some(ai_settings)) = (posture.as_object_mut(), ai_settings) {
        posture.insert("aiSettings".to_string(), ai_settings);
    }
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", posture)
           VALUES (1, $1::uuid, $2, $3, $4)"#,
    )
    .bind(PROJECT)
    .bind(kind.name())
    .bind(resource)
    .bind(posture)
    .execute(pool)
    .await?;
    Ok(())
}

/// A `PgService` on `pool` running this crate's hooks, as the app registers them.
fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// `user`, holding `permission` in the project, as a request of theirs is made.
fn person(user: &str, permission: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(permission)],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn member() -> InteractionProps {
    person(ADA, "ProjectMember")
}

fn owner() -> InteractionProps {
    person(BO, "ProjectOwner")
}

/// Writes `data` to the resource `id` as `props`.
async fn write(
    service: &PgService,
    kind: AiResourceType,
    id: Uuid,
    data: Value,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let table = find_table(kind.table())
        .ok_or_else(|| DbError::Database(format!("no table is named {}", kind.table())))?;
    service
        .update_by(table, UpdateBy::by_id(id, row(data), props.clone()))
        .await
}

/// A line of a resource's feed: what it says, its colour and whose it is.
#[derive(Debug, PartialEq, Eq)]
struct Line {
    event: String,
    told: String,
    more: Option<String>,
    color: String,
    user: Option<String>,
}

/// The feed of the resource `id`, oldest first.
async fn feed(pool: &PgPool, kind: AiResourceType, id: Uuid) -> TestResult<Vec<Line>> {
    let (feed, record, event) = match OWNED_RESOURCES
        .iter()
        .find(|resource| resource.table == kind.table())
    {
        Some(resource) => (
            resource.feed.table,
            resource.feed.record_column,
            resource.feed.event_type_column,
        ),
        None => (
            "CloudAccountFeed",
            "cloudAccountId",
            "cloudAccountFeedEventType",
        ),
    };
    let sql = format!(
        "SELECT \"{event}\", \"feedInfoInMarkdown\", \"moreInformationInMarkdown\", \"displayColor\", \"userId\"::text FROM \"{feed}\" WHERE \"{record}\" = $1 ORDER BY \"createdAt\""
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(pool)
        .await?
        .iter()
        .map(|row| {
            Ok(Line {
                event: row.try_get(0)?,
                told: row.try_get(1)?,
                more: row.try_get(2)?,
                color: row.try_get(3)?,
                user: row.try_get(4)?,
            })
        })
        .collect()
}

/// The resource's mode, and whether it is marked configured.
async fn stored(pool: &PgPool, kind: AiResourceType, id: Uuid) -> TestResult<(String, bool)> {
    let sql = format!(
        "SELECT \"aiRemediationMode\", \"aiAccessConfiguredAt\" IS NOT NULL FROM \"{}\" WHERE _id = $1",
        kind.table()
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

/// Every kind of resource, once a table.
fn one_kind_a_table() -> impl Iterator<Item = AiResourceType> {
    AiResourceType::ALL
        .into_iter()
        .filter(|kind| kind.cloud().is_none_or(|cloud| cloud == "aws"))
}

#[test]
fn an_allowlist_entry_is_judged_as_the_dashboard_judges_it() -> TestResult {
    let entries: Vec<Value> =
        serde_json::from_str(include_str!("../fixtures/ai_command_allowlists.json"))?;
    assert!(entries.len() > 900, "{} entries", entries.len());
    let mut valid = 0;
    for entry in &entries {
        let kind = entry["resourceType"]
            .as_str()
            .and_then(AiResourceType::from_name)
            .ok_or_else(|| format!("an entry of no kind: {entry}"))?;
        let pattern = entry["pattern"].as_str().ok_or("an entry without one")?;
        let problem = allowlist::pattern_problem(kind, pattern);
        assert_eq!(
            problem.as_deref(),
            entry["problem"].as_str(),
            "{} on {}",
            pattern,
            kind.name()
        );
        valid += usize::from(problem.is_none());
    }
    assert!(valid > 50, "{valid} valid entries");
    Ok(())
}

#[tokio::test]
async fn letting_ai_do_more_takes_an_admin_and_less_is_open_to_whoever_edits_the_resource(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    for kind in one_kind_a_table() {
        let name = kind.name();
        let id = insert_resource(&pool, kind, "web").await?;

        // A member may not turn fixes on, nor allow a command, and nothing is written.
        for more in [
            json!({ "aiRemediationMode": "RequireApproval" }),
            json!({ "aiCommandAllowlist": [kind.allowlist_example()] }),
        ] {
            let refused = write(&service, kind, id, more.clone(), &member()).await;
            assert!(
                matches!(&refused, Err(DbError::NotAuthorized(message)) if *message == admin_refusal(Place::Resource(kind))),
                "{name} {more}: {refused:?}"
            );
        }
        // Nor does anyone set what OneUptime writes itself, a master admin included.
        for props in [owner(), InteractionProps::master_admin(None::<String>)] {
            let refused = write(
                &service,
                kind,
                id,
                json!({ "aiAccessConfiguredAt": "2026-01-01T00:00:00.000Z" }),
                &props,
            )
            .await;
            assert!(refused.is_err(), "{name}: {refused:?}");
        }
        assert_eq!(
            stored(&pool, kind, id).await?,
            ("Disabled".to_string(), false),
            "{name}"
        );
        assert_eq!(feed(&pool, kind, id).await?, [], "{name}");

        // The owner may, and their change is told and the resource marked as configured.
        let more = json!({
            "isAiInvestigationEnabled": true,
            "aiRemediationMode": "Automatic",
            "aiCommandAllowlist": [format!(" {} ", kind.allowlist_example())]
        });
        assert_eq!(
            write(&service, kind, id, more, &owner()).await?,
            1,
            "{name}"
        );
        assert_eq!(
            stored(&pool, kind, id).await?,
            ("Automatic".to_string(), true),
            "{name}"
        );

        // The member posts the form back with investigation off: less, so it is theirs to do.
        let less = json!({
            "isAiInvestigationEnabled": false,
            "aiRemediationMode": "Automatic",
            "aiCommandAllowlist": [kind.allowlist_example()]
        });
        assert_eq!(
            write(&service, kind, id, less, &member()).await?,
            1,
            "{name}"
        );

        let lines = feed(&pool, kind, id).await?;
        let [by_owner, by_member] = lines.as_slice() else {
            return Err(format!("{name}: {lines:?}").into());
        };
        assert_eq!(by_owner.event, format!("{}Updated", kind.table()), "{name}");
        assert_eq!(by_owner.color, YELLOW, "{name}");
        assert_eq!(by_owner.user.as_deref(), Some(BO), "{name}");
        assert!(
            by_owner.told.starts_with(&format!(
                "\u{1F916} **[Bo Owner]({DASHBOARD}/{PROJECT}/users/{BO})** changed what OneUptime AI may do on ["
            )),
            "{name}: {}",
            by_owner.told
        );
        assert!(
            by_owner.told.contains(&format!("{DASHBOARD}/{PROJECT}/"))
                && by_owner.told.ends_with(
                    ":\n\n- AI remediation changed from **Off** to **Automatic**\n- AI command allowlist changed to 1 pattern (was none)"
                ),
            "{name}: {}",
            by_owner.told
        );
        assert!(
            by_owner
                .more
                .as_deref()
                .is_some_and(|more| more.contains("**AI command allowlist**:\n\n- `")),
            "{name}: {:?}",
            by_owner.more
        );
        assert_eq!(by_member.color, GRAY, "{name}");
        assert_eq!(by_member.user.as_deref(), Some(ADA), "{name}");
        assert!(
            by_member
                .told
                .ends_with(":\n\n- AI investigation with read-only commands turned **off**"),
            "{name}: {}",
            by_member.told
        );
    }
    Ok(())
}

/// What AI may do on a resource is said once it is there: a create that says it is refused,
/// whoever makes it, and one of a master admin's holds what a setting may be.
#[tokio::test]
async fn a_new_resource_starts_with_what_ai_may_do_everywhere() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let host = AiResourceType::Host.allowlist_example();
    let cluster = "kubectl rollout restart deployment/web -n web";
    for (name, identifier, allowlist, command) in [
        ("Host", "hostIdentifier", "aiCommandAllowlist", host),
        (
            "KubernetesCluster",
            "clusterIdentifier",
            "aiKubectlCommandAllowlist",
            cluster,
        ),
    ] {
        let table = table(name)?;
        let create = async |column: &str, value: Value, props: InteractionProps| {
            let mut data = row(json!({ "projectId": PROJECT, "name": "web-1" }));
            data.insert(identifier.to_string(), json!("web-1"));
            data.insert(column.to_string(), value);
            service.create(table, data, &props, Vec::new()).await
        };
        for (column, value) in [
            ("isAiInvestigationEnabled", json!(true)),
            ("aiRemediationMode", json!("Automatic")),
            (allowlist, json!([command])),
        ] {
            for props in [member(), owner()] {
                let refused = create(column, value.clone(), props).await;
                assert!(
                    matches!(&refused, Err(DbError::BadData(why)) if why.contains(column)),
                    "{name} {column}: {refused:?}"
                );
            }
        }
        let master_admin = || InteractionProps::master_admin(None::<String>);
        for (column, value) in [
            ("aiAccessConfiguredAt", json!("2026-01-01T00:00:00.000Z")),
            ("aiRemediationMode", json!("Sometimes")),
            (allowlist, json!([format!("{command}\n{command}")])),
        ] {
            let refused = create(column, value, master_admin()).await;
            assert!(refused.is_err(), "{name} {column}: {refused:?}");
        }
        let counted = format!(r#"SELECT count(*) FROM "{name}""#);
        let count = || sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(counted.as_str()));
        assert_eq!(count().fetch_one(&pool).await?, 0, "{name}");
        create("description", json!("The shop"), member()).await?;
        assert_eq!(count().fetch_one(&pool).await?, 1, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn what_is_no_setting_is_refused_and_a_write_of_other_columns_is_not_asked_about(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let kind = AiResourceType::AwsAccount;
    let id = insert_resource(&pool, kind, "prod").await?;

    let refused = write(
        &service,
        kind,
        id,
        json!({ "aiCommandAllowlist": ["cloud delete arn:aws:sqs:us-east-1:123456789012:orders"] }),
        &InteractionProps::root(),
    )
    .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(message)) if message.starts_with("Pattern 1 of the AI command allowlist cannot be used: ") && message.contains("deleting, terminating or purging anything is never available")),
        "{refused:?}"
    );
    let refused = write(
        &service,
        kind,
        id,
        json!({ "aiRemediationMode": "Sometimes" }),
        &owner(),
    )
    .await;
    assert!(matches!(refused, Err(DbError::BadData(_))), "{refused:?}");

    // A description is nobody's AI setting: the account stays as nobody configured it.
    write(
        &service,
        kind,
        id,
        json!({ "description": "The shop" }),
        &member(),
    )
    .await?;
    assert_eq!(
        stored(&pool, kind, id).await?,
        ("Disabled".to_string(), false)
    );
    assert_eq!(feed(&pool, kind, id).await?, []);
    Ok(())
}

#[tokio::test]
async fn an_allowlist_entry_its_agent_never_runs_as_a_change_is_refused_and_nothing_is_stored(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    for (kind, never, said, change) in [
        (
            AiResourceType::DockerHost,
            "docker ps -a",
            "\"docker ps -a\" is a read-only command (lists containers; it changes nothing). Reads never need approval, so an allowlist entry for one pre-approves nothing.",
            "docker restart *",
        ),
        (
            AiResourceType::Host,
            "systemctl status nginx",
            "\"systemctl status nginx\" is a read-only command",
            "systemctl restart nginx",
        ),
        (
            AiResourceType::OpenStackCloud,
            "openstack server evacuate *",
            "which always asks a person, in every mode. An allowlist entry pre-approves nothing here.",
            "openstack server start *",
        ),
        (
            AiResourceType::OpenStackCloud,
            "openstack server delete *",
            "can never match a command that runs: \"openstack server delete placeholder-1\": it deletes, and nothing OneUptime AI runs on a cloud ever deletes.",
            "openstack network agent set --enable *",
        ),
        (
            AiResourceType::DatabaseServer,
            "db drop-table users",
            "can never match a command that runs: \"drop-table\" is not a db operation;",
            "db cancel-query *",
        ),
    ] {
        let name = kind.name();
        let id = insert_resource(&pool, kind, &format!("never-{}", Uuid::new_v4().simple())).await?;
        let refused = write(
            &service,
            kind,
            id,
            json!({ "aiCommandAllowlist": [never] }),
            &owner(),
        )
        .await;
        assert!(
            matches!(&refused, Err(DbError::BadData(message)) if message.starts_with("Pattern 1 of the AI command allowlist cannot be used: ") && message.contains(said)),
            "{name} {never}: {refused:?}"
        );
        let sql = format!(
            "SELECT \"aiCommandAllowlist\"::text FROM \"{}\" WHERE _id = $1",
            kind.table()
        );
        let kept: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
            .bind(id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(kept, None, "{name} {never}");
        // A change the agent runs is kept.
        assert_eq!(
            write(
                &service,
                kind,
                id,
                json!({ "aiCommandAllowlist": [change] }),
                &owner()
            )
            .await?,
            1,
            "{name} {change}"
        );
        let kept: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(kept, Some(json!([change]).to_string()), "{name} {change}");
    }
    Ok(())
}

#[tokio::test]
async fn what_an_agent_sets_is_changed_where_it_runs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let kind = AiResourceType::DockerHost;
    let told = insert_resource(&pool, kind, "told").await?;
    insert_agent(
        &pool,
        kind,
        told,
        Some(json!({ "investigation": true, "fixes": "Disabled", "isConfigured": true })),
    )
    .await?;
    let untold = insert_resource(&pool, kind, "untold").await?;
    insert_agent(&pool, kind, untold, Some(json!({ "isConfigured": false }))).await?;
    let silent = insert_resource(&pool, kind, "silent").await?;
    insert_agent(&pool, kind, silent, None).await?;

    let more = json!({ "aiRemediationMode": "RequireApproval" });
    for (id, words) in [
        (told, "is set by its Docker AI agent's configuration"),
        (untold, "is set by its Docker AI agent (its defaults: "),
    ] {
        for props in [owner(), InteractionProps::master_admin(None::<String>)] {
            let refused = write(&service, kind, id, more.clone(), &props).await;
            assert!(
                matches!(&refused, Err(DbError::BadData(message)) if message.contains(words)),
                "{refused:?}"
            );
        }
        // The allowlist is OneUptime's still, and allowing a command chose neither setting.
        let allowed = json!({ "aiCommandAllowlist": ["docker restart web"], "aiRemediationMode": "Disabled" });
        assert_eq!(write(&service, kind, id, allowed, &owner()).await?, 1);
        assert_eq!(
            stored(&pool, kind, id).await?,
            ("Disabled".to_string(), false)
        );
    }
    // An agent that says nothing of its settings decides nothing.
    assert_eq!(write(&service, kind, silent, more, &owner()).await?, 1);
    assert_eq!(
        stored(&pool, kind, silent).await?,
        ("RequireApproval".to_string(), true)
    );
    Ok(())
}

#[tokio::test]
async fn a_delete_dismisses_the_fixes_in_flight_and_takes_the_agent() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    for kind in [
        AiResourceType::DatabaseServer,
        AiResourceType::GoogleCloudProject,
    ] {
        let gone = insert_resource(&pool, kind, "orders").await?;
        let kept = insert_resource(&pool, kind, "billing").await?;
        for id in [gone, kept] {
            insert_agent(&pool, kind, id, None).await?;
        }
        let fix = |resource: Uuid, status: &'static str, plan: Value| {
            let pool = pool.clone();
            async move {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "AutoRemediationSuggestion"
                       (_id, version, "projectId", status, "executionMode", "rationaleMarkdown",
                        "resourceType", "resourceId", "commandPlan")
                       VALUES ($1, 1, $2::uuid, $3, 'RequireApproval', 'It ran out of connections.',
                               $4, $5, $6)"#,
                )
                .bind(id)
                .bind(PROJECT)
                .bind(status)
                .bind(kind.name())
                .bind(resource)
                .bind(plan)
                .execute(&pool)
                .await
                .map(|_| id)
            }
        };
        let ran = json!({ "commands": [{ "execution": { "status": "Succeeded" } }] });
        let waiting = fix(gone, "Suggested", json!({ "commands": [{}] })).await?;
        let planning = fix(gone, "Planning", ran).await?;
        let done = fix(gone, "Approved", json!(null)).await?;
        let other = fix(kept, "Suggested", json!(null)).await?;

        let delete = DeleteBy::by_id(gone, owner());
        assert_eq!(service.delete_by(table(kind.table())?, delete).await?, 1);

        let read = |id: Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
                    r#"SELECT status, "rationaleMarkdown", "dismissedByUserId"::text
                       FROM "AutoRemediationSuggestion" WHERE _id = $1"#,
                )
                .bind(id)
                .fetch_one(&pool)
                .await
            }
        };
        let noun = kind.sentence_name();
        assert_eq!(
            read(waiting).await?,
            (
                "Dismissed".to_string(),
                Some(format!("**Dismissed: the {noun} \"orders\" this remediation was for was deleted.** None of its commands ran, and none will.\n\nIt ran out of connections.")),
                Some(BO.to_string())
            )
        );
        let (status, rationale, _) = read(planning).await?;
        assert_eq!(status, "Dismissed");
        assert!(rationale.is_some_and(|rationale| rationale
            .contains("1 command(s) had already run on it before; nothing was rolled back")));
        assert_eq!(read(done).await?.0, "Approved");
        assert_eq!(read(other).await?.0, "Suggested");

        let agents: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "resourceId" FROM "ResourceAiAgent" WHERE "resourceType" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(kind.name())
        .fetch_all(&pool)
        .await?;
        assert_eq!(agents, [kept]);
    }
    Ok(())
}

#[tokio::test]
async fn a_cloud_account_s_timeline_starts_with_who_added_it_and_tells_who_lets_ai_read_its_logs(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let account = |provider: &str, name: &str| {
        row(json!({
            "projectId": PROJECT, "name": name, "provider": provider, "accountId": format!("{name}-id")
        }))
    };
    let created = service
        .create(
            table("CloudAccount")?,
            account("aws", "prod"),
            &member(),
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the account has no id")?;
    let id = Uuid::parse_str(id)?;
    let kind = AiResourceType::AwsAccount;
    let link = format!("[AWS account prod]({DASHBOARD}/{PROJECT}/cloud/accounts/{id})");
    let ada = format!("[Ada Lovelace]({DASHBOARD}/{PROJECT}/users/{ADA})");
    assert_eq!(
        feed(&pool, kind, id).await?,
        [Line {
            event: "CloudAccountCreated".to_string(),
            told: format!("\u{2601}\u{FE0F} **{ada}** added {link}."),
            more: None,
            color: "#3b82f6".to_string(),
            user: Some(ADA.to_string()),
        }]
    );

    // Turned on, left on, turned off: told twice.
    for is_on in [true, true, false] {
        let data = json!({ "isAiLogReadEnabled": is_on });
        assert_eq!(write(&service, kind, id, data, &member()).await?, 1);
    }
    let lines = feed(&pool, kind, id).await?;
    let [_, on, off] = lines.as_slice() else {
        return Err(format!("{lines:?}").into());
    };
    assert_eq!(
        on.told,
        format!("\u{1F916} **{ada}** changed what OneUptime AI may do on {link}:\n\n- Reading the account's log lines during investigations turned **on**")
    );
    assert_eq!((on.color.as_str(), off.color.as_str()), (YELLOW, GRAY));
    assert!(off.told.ends_with("turned **off**"), "{}", off.told);
    // Reading logs is no setting of what AI may run: the account is as nobody configured it.
    assert_eq!(
        stored(&pool, kind, id).await?,
        ("Disabled".to_string(), false)
    );

    // Each cloud has changes of its own: one write sets one cloud's accounts.
    service
        .create(
            table("CloudAccount")?,
            account("azure", "lab"),
            &owner(),
            Vec::new(),
        )
        .await?;
    let both = UpdateBy::new(
        row(json!({ "projectId": PROJECT })),
        row(json!({ "aiRemediationMode": "RequireApproval" })),
        owner(),
    );
    let refused = service.update_by(table("CloudAccount")?, both).await;
    assert!(
        matches!(&refused, Err(DbError::BadData(message)) if message == ONE_CLOUD_AT_A_TIME),
        "{refused:?}"
    );
    Ok(())
}

/// The one row of a query, its columns as text.
async fn texts(pool: &PgPool, sql: &str, id: Uuid) -> TestResult<Vec<Option<String>>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await?;
    (0..row.len())
        .map(|column| Ok(row.try_get::<Option<String>, _>(column)?))
        .collect()
}

#[tokio::test]
async fn a_kubernetes_cluster_is_held_to_the_same_rules_in_its_own_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let clusters = table("KubernetesCluster")?;
    let cluster = Uuid::new_v4();
    let runner = Uuid::new_v4();
    for sql in [
        format!("INSERT INTO \"KubernetesCluster\" (_id, version, \"projectId\", name, slug, \"clusterIdentifier\") VALUES ('{cluster}', 1, '{PROJECT}', 'prod', 'prod', 'prod')"),
        format!("INSERT INTO \"Runner\" (_id, version, \"projectId\", name, slug, key) VALUES ('{runner}', 1, '{PROJECT}', 'kubernetes-agent/prod', 'runner', 'not-a-key')"),
    ] {
        execute(&pool, &sql).await?;
    }
    let update = |data: Value, props: InteractionProps| {
        service.update_by(clusters, UpdateBy::by_id(cluster, row(data), props))
    };
    let refusal = admin_refusal(Place::KubernetesCluster);
    for more in [
        json!({ "aiRemediationMode": "BypassApproval" }),
        json!({ "aiKubectlCommandAllowlist": ["kubectl rollout restart deployment/web -n web"] }),
        json!({ "aiAccessRunnerId": runner.to_string() }),
    ] {
        let refused = update(more.clone(), member()).await;
        assert!(
            matches!(&refused, Err(DbError::NotAuthorized(message)) if *message == refusal),
            "{more}: {refused:?}"
        );
    }
    assert!(
        update(json!({ "isAiInvestigationEnabled": false }), member())
            .await
            .is_ok_and(|written| written == 1)
    );
    let more = json!({
        "aiRemediationMode": "RequireApproval",
        "aiKubectlCommandAllowlist": ["kubectl rollout restart deployment/web -n web"],
        "aiAccessRunnerId": runner.to_string()
    });
    assert_eq!(update(more.clone(), owner()).await?, 1);
    // The same again changes nothing, so a member may post it back.
    assert_eq!(update(more, member()).await?, 1);

    let stored = texts(
        &pool,
        r#"SELECT "aiRemediationMode", "aiAccessRunnerId"::text, ("aiAccessConfiguredAt" IS NOT NULL)::text,
                  ("aiAccessRunnerBoundAt" IS NOT NULL)::text
           FROM "KubernetesCluster" WHERE _id = $1"#,
        cluster,
    )
    .await?;
    let stored: Vec<&str> = stored.iter().filter_map(Option::as_deref).collect();
    assert_eq!(
        stored,
        [
            "RequireApproval",
            runner.to_string().as_str(),
            "true",
            "true"
        ]
    );
    let lines: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "KubernetesClusterFeed"
           WHERE "kubernetesClusterId" = $1 ORDER BY "createdAt""#,
    )
    .bind(cluster)
    .fetch_all(&pool)
    .await?;
    let [(looked, gray), (fixed, yellow)] = lines.as_slice() else {
        return Err(format!("{lines:?}").into());
    };
    let link = format!("[Kubernetes Cluster prod]({DASHBOARD}/{PROJECT}/kubernetes/{cluster})");
    assert!(
        looked.ends_with(&format!(
            "{link}:\n\n- AI investigation with kubectl turned **off**"
        )),
        "{looked}"
    );
    assert!(
        fixed.ends_with(&format!("{link}:\n\n- AI remediation changed from **Off** to **Ask for approval**\n- kubectl allowlist changed to 1 pattern (was none)\n- Runner **kubernetes-agent/prod** bound to run kubectl")),
        "{fixed}"
    );
    assert_eq!((gray.as_str(), yellow.as_str()), (GRAY, YELLOW));

    // What its agent was told by the chart is not changed here, by anyone.
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", posture)
           VALUES (1, $1::uuid, $2, $3)"#,
    )
    .bind(PROJECT)
    .bind(cluster)
    .bind(json!({ "clusterIdentifier": "prod", "aiSettings": { "investigation": false, "fixes": "RequireApproval", "isConfigured": true } }))
    .execute(&pool)
    .await?;
    let refused = update(json!({ "aiRemediationMode": "Disabled" }), owner()).await;
    assert!(
        matches!(&refused, Err(DbError::BadData(message)) if message.contains("Set aiAgent.investigation and aiAgent.fixes on the Kubernetes agent chart instead")),
        "{refused:?}"
    );

    // Deleted with a fix waiting on it: the fix is dismissed, saying why.
    let fix: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", status, "executionMode", "kubernetesClusterId")
           VALUES (1, $1::uuid, 'Suggested', 'RequireApproval', $2) RETURNING _id"#,
    )
    .bind(PROJECT)
    .bind(cluster)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        service
            .delete_by(clusters, DeleteBy::by_id(cluster, owner()))
            .await?,
        1
    );
    assert_eq!(
        texts(
            &pool,
            r#"SELECT status, "rationaleMarkdown" FROM "AutoRemediationSuggestion" WHERE _id = $1"#,
            fix,
        )
        .await?,
        [
            Some("Dismissed".to_string()),
            Some("**Dismissed: the Kubernetes cluster \"prod\" this remediation was for was deleted.** None of its kubectl commands ran, and none will.".to_string())
        ]
    );
    Ok(())
}

/// An admin lets AI do less while the save of somebody who may not let it do more is on its way,
/// checked against what the admin is changing: what the admin wrote stands. A save that lets it do
/// no more than that goes through.
#[tokio::test]
async fn a_save_on_its_way_takes_back_nothing_of_what_an_admin_has_just_turned_down() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let runner = insert_runner(&pool, "kubernetes-agent/prod", None).await?;
    let host = insert_resource(&pool, AiResourceType::Host, "web").await?;
    let cluster = insert_cluster(&pool, "prod", Some(runner)).await?;
    let restart = AiResourceType::Host.allowlist_example();
    let rollout = "kubectl rollout restart deployment/web -n web";
    for (place, id, list, command) in [
        (
            Place::Resource(AiResourceType::Host),
            host,
            "aiCommandAllowlist",
            restart,
        ),
        (
            Place::KubernetesCluster,
            cluster,
            "aiKubectlCommandAllowlist",
            rollout,
        ),
    ] {
        let name = place.table();
        for (saved, turned_down, is_refused) in [
            // A form posts what it shows: the setting as it was, with what was changed.
            (
                json!({ "name": "renamed", "aiRemediationMode": "BypassApproval" }),
                ("Disabled", json!([command])),
                true,
            ),
            // Less than it was, and more than the admin made it.
            (
                json!({ "aiRemediationMode": "Automatic" }),
                ("RequireApproval", json!([command])),
                true,
            ),
            (
                json!({ list: [command] }),
                ("BypassApproval", json!([])),
                true,
            ),
            (
                json!({ "aiRemediationMode": "Disabled", list: [] }),
                ("RequireApproval", json!([command])),
                false,
            ),
        ] {
            let case = format!("{name}: {saved} after {turned_down:?}");
            let set = |mode: &'static str, commands: Value| {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE \"{name}\" SET \"aiRemediationMode\" = $2, \"{list}\" = $3, name = 'web' WHERE _id = $1"
                )))
                .bind(id)
                .bind(mode)
                .bind(commands)
            };
            set("BypassApproval", json!([command]))
                .execute(&pool)
                .await?;
            let admin = set(turned_down.0, turned_down.1.clone());
            let update = UpdateBy::by_id(id, row(saved), member());
            let saved =
                written_after(&pool, admin, service.update_by(table(name)?, update)).await?;
            let read = format!(
                "SELECT \"aiRemediationMode\", \"{list}\", name FROM \"{name}\" WHERE _id = $1"
            );
            let stands: (String, Value, String) = sqlx::query_as(sqlx::AssertSqlSafe(read))
                .bind(id)
                .fetch_one(&pool)
                .await?;
            let (mode, commands) = if is_refused {
                assert!(
                    matches!(&saved, Err(DbError::NotAuthorized(why)) if *why == admin_refusal(place)),
                    "{case}: {saved:?}"
                );
                turned_down
            } else {
                assert_eq!(saved?, 1, "{case}");
                ("Disabled", json!([]))
            };
            assert_eq!(stands, (mode.into(), commands, "web".into()), "{case}");
        }
    }

    // Nor is a Runner bound again that an admin has just taken away.
    let unbind = r#"UPDATE "KubernetesCluster" SET "aiAccessRunnerId" = NULL WHERE _id = $1"#;
    let saved = row(json!({ "aiAccessRunnerId": runner.to_string() }));
    let update = UpdateBy::by_id(cluster, saved, member());
    let saved = written_after(
        &pool,
        sqlx::query(unbind).bind(cluster),
        service.update_by(table("KubernetesCluster")?, update),
    )
    .await?;
    assert!(matches!(saved, Err(DbError::NotAuthorized(_))), "{saved:?}");
    assert_eq!(bindings(&pool).await?, [None]);
    Ok(())
}

/// What `save` comes to when `change` is written, and not yet committed, as it is checked: the row
/// that both write is the save's once the change is there.
async fn written_after<T>(
    pool: &PgPool,
    change: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
    save: impl Future<Output = T>,
) -> TestResult<T> {
    let mut first = pool.begin().await?;
    change.execute(&mut *first).await?;
    let (saved, committed) = tokio::join!(save, async {
        ou_testkit::until_a_statement_waits(pool).await?;
        TestResult::Ok(first.commit().await?)
    });
    committed?;
    Ok(saved)
}

/// A Runner of the project, reporting `posture` when it reports one.
async fn insert_runner(pool: &PgPool, name: &str, posture: Option<Value>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" (_id, version, "projectId", name, slug, key, "hostInfo")
           VALUES ($1, 1, $2::uuid, $3, $4, $4, $5)"#,
    )
    .bind(id)
    .bind(PROJECT)
    .bind(name)
    .bind(id.to_string())
    .bind(posture.map(|posture| json!({ "kubernetes": posture })))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Fixes that somebody turns on have what waited for them decided again, in whichever mode: for
/// every kind of resource, for a cloud account and for a cluster, whoever does it. So has a write
/// of the server's own. One that leaves them off, or says nothing of them, does not.
#[tokio::test]
async fn fixes_that_are_turned_on_have_what_waited_for_them_decided_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let service = service(&pool)?;
    let mut places = Vec::new();
    for kind in one_kind_a_table() {
        let id = insert_resource(&pool, kind, "web").await?;
        places.push((kind.table(), id, json!({ "Resource": id })));
    }
    let cluster = insert_cluster(&pool, "production", None).await?;
    let target = json!({ "KubernetesCluster": cluster });
    places.push(("KubernetesCluster", cluster, target));
    for (name, id, target) in places {
        for (data, props, is_decided) in [
            (json!({ "description": "At the edge" }), owner(), false),
            (json!({ "aiRemediationMode": "Disabled" }), owner(), false),
            (
                json!({ "aiRemediationMode": "RequireApproval" }),
                owner(),
                true,
            ),
            // The API and a form that posts every field write what stands there already.
            (
                json!({ "aiRemediationMode": "RequireApproval" }),
                owner(),
                true,
            ),
            (
                json!({ "aiRemediationMode": "Automatic" }),
                InteractionProps::root(),
                true,
            ),
        ] {
            let update = UpdateBy::by_id(id, row(data.clone()), props);
            assert_eq!(service.update_by(table(name)?, update).await?, 1);
            let queued: Vec<Value> = sqlx::query_scalar(
                r#"DELETE FROM "ou_jobs" WHERE payload->>'jobName' = 'AutoRemediation:DecideAgain'
                   RETURNING payload->'data'"#,
            )
            .fetch_all(&pool)
            .await?;
            let expected = json!({ "projectId": PROJECT, "cause": { "FixesTurnedOn": target } });
            let expected: Vec<Value> = is_decided.then_some(expected).into_iter().collect();
            assert_eq!(queued, expected, "{name}: {data}");
        }
    }
    Ok(())
}

/// The project's cluster `identifier`, bound to `runner`.
async fn insert_cluster(pool: &PgPool, identifier: &str, runner: Option<Uuid>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (_id, version, "projectId", name, slug, "clusterIdentifier", "aiAccessRunnerId")
           VALUES ($1, 1, $2::uuid, $3, $4, $3, $5)"#,
    )
    .bind(id)
    .bind(PROJECT)
    .bind(identifier)
    .bind(id.to_string())
    .bind(runner)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The Runners the project's clusters are bound to, by the clusters' names.
async fn bindings(pool: &PgPool) -> TestResult<Vec<Option<Uuid>>> {
    let bound = r#"SELECT "aiAccessRunnerId" FROM "KubernetesCluster" ORDER BY name"#;
    Ok(sqlx::query_scalar(bound).fetch_all(pool).await?)
}

/// What a write was refused with, if it was.
fn refusal<T>(written: Result<T, DbError>) -> Result<Option<String>, DbError> {
    match written {
        Ok(_) => Ok(None),
        Err(DbError::BadData(message)) => Ok(Some(message)),
        Err(error) => Err(error),
    }
}

/// Only the Runner that the Kubernetes agent chart installed in a cluster reaches it, so the API
/// and Terraform bind a cluster to no other (`validateAiAccessBindingPairs`).
#[tokio::test]
async fn a_cluster_is_bound_to_no_runner_but_its_own_in_cluster_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let clusters = table("KubernetesCluster")?;
    let of_another = |runner: &str| {
        Some(format!("Runner \"{runner}\" is the in-cluster Runner the Kubernetes agent chart installed on another cluster. Its ServiceAccount reaches only the cluster its pod runs in, so it cannot run kubectl for this cluster. Leave the Runner empty to use this cluster's Kubernetes AI agent."))
    };
    let outside = |runner: &str| {
        Some(format!("Runner \"{runner}\" runs outside this cluster, so it cannot run OneUptime AI's kubectl here: a Runner outside a cluster reached it only with a Kubernetes runbook credential, and runbook credentials were removed. Leave the Runner empty: OneUptime AI reaches the cluster through its Kubernetes AI agent, which the Kubernetes agent chart installs."))
    };
    let inside = |cluster: &str| Some(json!({ "inCluster": true, "clusterIdentifier": cluster }));
    let near = Some(json!({ "inCluster": false, "clusterIdentifier": "prod-eu" }));
    let long = "k".repeat(100);
    let of_the_long = kubernetes_agent_runner_name(&long);
    let (eus, uss) = ("kubernetes-agent/prod-eu", "kubernetes-agent/prod-us");
    let cases = [
        (eus, None, "prod-eu", None),
        (
            "Kubernetes-Agent/PROD-EU",
            inside("Prod-EU"),
            "prod-eu",
            None,
        ),
        ("in-a-pod", inside(" PROD-eu "), "prod-eu", None),
        (of_the_long.as_str(), None, long.as_str(), None),
        (uss, None, "prod-eu", of_another(uss)),
        (eus, inside("prod-us"), "prod-eu", of_another(eus)),
        (
            "in-a-pod",
            inside("prod-us"),
            "prod-eu",
            of_another("in-a-pod"),
        ),
        ("build-host", None, "prod-eu", outside("build-host")),
        ("build-host", near, "prod-eu", outside("build-host")),
    ];
    for (name, posture, cluster, expected) in cases {
        let case = format!("{name} {posture:?}");
        let runner = insert_runner(&pool, name, posture).await?;
        // Only a master admin may make a cluster that has one.
        let new = json!({
            "projectId": PROJECT, "name": cluster, "clusterIdentifier": cluster,
            "aiAccessRunnerId": runner.to_string(),
        });
        let props = InteractionProps::master_admin(None::<String>);
        let made = service.create(clusters, row(new), &props, Vec::new()).await;
        assert_eq!(refusal(made)?, expected, "a new cluster: {case}");
        execute(&pool, r#"DELETE FROM "KubernetesCluster""#).await?;

        let id = insert_cluster(&pool, cluster, None).await?;
        let bound = row(json!({ "aiAccessRunnerId": runner.to_string() }));
        let written = service
            .update_by(clusters, UpdateBy::by_id(id, bound, owner()))
            .await;
        assert_eq!(refusal(written)?, expected, "{case}");
        let now = expected.is_none().then_some(runner);
        assert_eq!(bindings(&pool).await?, [now], "{case}");
        execute(&pool, r#"DELETE FROM "KubernetesCluster""#).await?;
        execute(&pool, r#"DELETE FROM "Runner""#).await?;
    }

    let build_host = insert_runner(&pool, "build-host", None).await?;
    let own = insert_runner(&pool, eus, None).await?;
    let eu = insert_cluster(&pool, "prod-eu", Some(build_host)).await?;
    let us = insert_cluster(&pool, "prod-us", None).await?;
    let update = |id: Uuid, data: &Value, props: InteractionProps| {
        service.update_by(clusters, UpdateBy::by_id(id, row(data.clone()), props))
    };
    // What a cluster has already may be sent again, as Terraform sends every field: only while
    // the cluster has it.
    let again = json!({ "aiAccessRunnerId": build_host.to_string(), "aiRemediationMode": "RequireApproval" });
    assert_eq!(update(eu, &again, owner()).await?, 1);
    let cleared = json!({ "aiAccessRunnerId": null });
    assert_eq!(update(eu, &cleared, owner()).await?, 1);
    let refused = update(eu, &again, owner()).await;
    assert_eq!(refusal(refused)?, outside("build-host"));
    // A write of two clusters is refused for the one that its Runner cannot reach.
    let both = UpdateBy::new(
        row(json!({ "projectId": PROJECT })),
        row(json!({ "aiAccessRunnerId": own.to_string() })),
        owner(),
    );
    let refused = service.update_by(clusters, both).await;
    assert_eq!(refusal(refused)?, of_another(eus));
    assert_eq!(bindings(&pool).await?, [None, None]);
    // What OneUptime writes itself is no choice of a person's.
    let bound = json!({ "aiAccessRunnerId": build_host.to_string() });
    assert_eq!(update(us, &bound, InteractionProps::root()).await?, 1);
    assert_eq!(bindings(&pool).await?, [None, Some(build_host)]);
    Ok(())
}
