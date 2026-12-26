//! The lines a discovered resource's feed gets when one is added, edited, archived or restored
//! (`ou_model_hooks::resource_feeds`, #14885), written through the service every write of the
//! Dashboard and the API runs through, over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): the lines Node's
//! `write<Resource>CreatedFeed` and `write<Resource>UpdatedFeed` wrote, in their words, colours
//! and event types, crediting whoever made the write.

use chrono::{DateTime, Utc};
use ou_db_pg::testing::{owed_notices, Outage};
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_jobs::PgJobQueue;
use ou_model_hooks::owed_lines::RECORD_LINE_OWED_JOB;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::resource_feeds::RESOURCE_FEEDS;
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// The project's owner, who adds and changes the resources.
const BO: &str = "a0000000-0000-4000-8000-000000000002";
/// The Kubernetes cluster a discovered database runs on.
const CLUSTER: &str = "22222222-2222-4222-8222-222222222222";
/// Where the dashboard is when nothing is set.
const DASHBOARD: &str = "http://localhost/dashboard";

const GREEN: &str = "#22c55e";
const YELLOW: &str = "#ffbf53";
const BLUE: &str = "#3b82f6";
const GRAY: &str = "#6b7280";

/// The identifier an "added" line shows: its label and its column.
type Identifier = Option<(&'static str, &'static str)>;

/// How Node's lines name a resource: its link's label and route, the kind as a sentence names
/// it, and the identifier the "added" line shows.
type Words = (&'static str, &'static str, &'static str, Identifier);

/// Each resource's table, and how Node's lines name it.
const NODE_WORDS: &[(&str, &str, &str, &str, Identifier)] = &[
    ("CephCluster", "Ceph Cluster", "ceph", "Ceph cluster", None),
    // A cloud environment: the only kind a person adds, as its kind and a resource's provider
    // id are the server's to set, linked under App Platforms by its kind's noun. A cloud
    // resource is ingest's alone (below).
    (
        "CloudResource",
        "Cloud Environment",
        "app-platforms",
        "cloud environment",
        Some(("Resource identifier", "resourceIdentifier")),
    ),
    (
        "DatabaseServer",
        "Database",
        "databases",
        "database",
        Some(("Database identifier", "databaseIdentifier")),
    ),
    (
        "DockerHost",
        "Docker Host",
        "docker",
        "Docker host",
        Some(("Host identifier", "hostIdentifier")),
    ),
    (
        "DockerSwarmCluster",
        "Docker Swarm Cluster",
        "docker-swarm",
        "Docker Swarm cluster",
        None,
    ),
    (
        "Host",
        "Host",
        "host",
        "host",
        Some(("Host identifier", "hostIdentifier")),
    ),
    (
        "KubernetesCluster",
        "Kubernetes Cluster",
        "kubernetes",
        "Kubernetes cluster",
        Some(("Cluster identifier", "clusterIdentifier")),
    ),
    (
        "OpenStackCloud",
        "OpenStack Cloud",
        "openstack",
        "OpenStack cloud",
        None,
    ),
    (
        "PodmanHost",
        "Podman Host",
        "podman",
        "Podman host",
        Some(("Host identifier", "hostIdentifier")),
    ),
    (
        "ProxmoxCluster",
        "Proxmox Cluster",
        "proxmox",
        "Proxmox cluster",
        None,
    ),
    ("Service", "Service", "service", "service", None),
    (
        "StorageArray",
        "Storage Array",
        "storage-arrays",
        "storage array",
        None,
    ),
    ("VMwareVCenter", "vCenter", "vmware", "vCenter", None),
    ("XcpNgPool", "XCP-ng Pool", "xcp-ng", "XCP-ng pool", None),
];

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

/// A database copied from Node's baseline, holding the project, its owner Bo and a cluster.
async fn database() -> TestResult<Option<(ou_testkit::TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{BO}', 1, 'Bo Owner', 'bo@example.com', 'bo')"),
        format!("INSERT INTO \"KubernetesCluster\" (_id, version, \"projectId\", name, slug, \"clusterIdentifier\") VALUES ('{CLUSTER}', 1, '{PROJECT}', ' prod ', 'prod', 'prod')"),
    ] {
        execute(&pool, &sql).await?;
    }
    Ok(Some((database, pool)))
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

/// Bo, the project's owner, as a request of theirs is made.
fn bo() -> InteractionProps {
    let mut props = InteractionProps::for_user(BO, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The data of a resource of `table_name` named `name`, with `extra`'s columns and a value for
/// every other column the schema requires.
fn resource_data(
    table_name: &str,
    name: &str,
    extra: &Map<String, Value>,
) -> TestResult<Map<String, Value>> {
    let descriptor = table(table_name)?;
    let mut data = extra.clone();
    data.insert("projectId".to_string(), json!(PROJECT));
    data.insert("name".to_string(), json!(name));
    for column in descriptor.columns() {
        if column.nullable
            || column.default_value.is_some()
            || column.primary
            || data.contains_key(column.name)
            || ["createdAt", "updatedAt", "deletedAt", "version", "slug"].contains(&column.name)
        {
            continue;
        }
        let value = if column.sql_type == "uuid" {
            json!(Uuid::new_v4().to_string())
        } else {
            json!(format!("{name}-{}", column.name))
        };
        data.insert(column.name.to_string(), value);
    }
    Ok(data)
}

/// Adds a resource of `table_name`, as `props`; its id.
async fn add(
    service: &PgService,
    table_name: &str,
    data: Map<String, Value>,
    props: &InteractionProps,
) -> TestResult<String> {
    let created = service
        .create(table(table_name)?, data, props, Vec::new())
        .await
        .map_err(|error| format!("{table_name}: {error}"))?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the row has no id")?
        .to_string())
}

/// Writes `data` to the resource `id` of `table_name`, as `props`.
async fn change(
    service: &PgService,
    table_name: &str,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> TestResult {
    service
        .update_by(
            table(table_name)?,
            UpdateBy::by_id(Uuid::parse_str(id)?, row(data), props.clone()),
        )
        .await
        .map_err(|error| format!("{table_name}: {error}"))?;
    Ok(())
}

/// One of a resource's feed lines.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    event_type: String,
    markdown: String,
    more: Option<String>,
    color: String,
    user_id: Option<String>,
}

/// The lines of `table_name`'s feed about `record_id`, oldest first, but those of its owners.
async fn lines(pool: &PgPool, table_name: &str, record_id: &str) -> TestResult<Vec<Line>> {
    let record = {
        let mut name = table_name.to_string();
        if let Some(first) = name.get(..1) {
            let lowered = first.to_lowercase();
            name.replace_range(..1, &lowered);
        }
        if table_name == "VMwareVCenter" {
            "vmwareVCenter".to_string()
        } else {
            name
        }
    };
    let sql = format!(
        "SELECT \"{record}FeedEventType\" AS event_type, \"feedInfoInMarkdown\" AS markdown, \"moreInformationInMarkdown\" AS more, \"displayColor\" AS color, \"userId\"::text AS user_id FROM \"{table_name}Feed\" WHERE \"{record}Id\" = '{record_id}' AND \"projectId\" = '{PROJECT}' AND \"{record}FeedEventType\" NOT LIKE 'Owner%' ORDER BY \"postedAt\", \"createdAt\""
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_all(pool)
        .await?;
    let mut lines = Vec::new();
    for row in rows {
        lines.push(Line {
            event_type: row.try_get("event_type")?,
            markdown: row.try_get("markdown")?,
            more: row.try_get("more")?,
            color: row.try_get("color")?,
            user_id: row.try_get("user_id")?,
        });
    }
    Ok(lines)
}

/// Bo, as every line names a member: a link to his page in the project.
fn bo_link() -> String {
    format!("[Bo Owner]({DASHBOARD}/{PROJECT}/users/{BO})")
}

/// The words Node gave `table_name`.
fn words_of(table_name: &str) -> TestResult<Words> {
    NODE_WORDS
        .iter()
        .find(|(table, ..)| *table == table_name)
        .map(|(_, label, route, type_name, identifier)| (*label, *route, *type_name, *identifier))
        .ok_or_else(|| format!("Node wrote no line for {table_name}").into())
}

#[tokio::test]
async fn a_resource_a_person_adds_is_told_on_its_feed_as_node_told_it() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    assert_eq!(
        RESOURCE_FEEDS.len(),
        NODE_WORDS.len(),
        "every resource Node's services wrote these lines of, and no other"
    );
    for words in RESOURCE_FEEDS {
        let (label, route, _, identifier) = words_of(words.table)?;
        let name = format!("{}-one", words.table.to_lowercase());
        let mut extra = row(json!({ "description": "Serves *checkout*." }));
        if let Some((_, column)) = identifier {
            extra.insert(column.to_string(), json!(format!("{name}-id")));
        }
        if words.table == "DatabaseServer" {
            extra.insert("serverAddress".to_string(), json!("orders-db.example.com"));
        }
        let id = add(
            &service,
            words.table,
            resource_data(words.table, &name, &extra)?,
            &bo(),
        )
        .await?;
        let found = lines(&pool, words.table, &id).await?;
        let link = format!("[{label} {name}]({DASHBOARD}/{PROJECT}/{route}/{id})");
        let mut more = vec![
            format!("**Created by**: {}", bo_link()),
            "**How it was created**: Added by a user, from the OneUptime dashboard or through the OneUptime API.".to_string(),
            "**Automatically created from telemetry**: No.".to_string(),
        ];
        if let Some((identifier_label, column)) = identifier {
            // As stored: a database's is the server's own, read from its engine and address.
            let sql = format!(
                r#"SELECT "{column}"::text FROM "{}" WHERE "_id" = $1::uuid"#,
                words.table
            );
            let stored: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(&id)
                .fetch_one(&pool)
                .await?;
            more.push(format!(
                "**{identifier_label}**: `{}`",
                stored.unwrap_or_default()
            ));
        }
        more.push("**Description**: Serves *checkout*.".to_string());
        if words.table == "DatabaseServer" {
            more.push("**Discovered from**: Added manually".to_string());
        }
        assert_eq!(
            found,
            vec![Line {
                event_type: format!("{}Created", words.table),
                markdown: format!("🚀 {link} was created by **{}**.", bo_link()),
                more: Some(more.join("\n\n")),
                color: GREEN.to_string(),
                user_id: Some(BO.to_string()),
            }],
            "{}",
            words.table
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_resource_nobody_adds_was_created_automatically() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    for table_name in ["Host", "CephCluster"] {
        let (label, route, type_name, identifier) = words_of(table_name)?;
        let mut extra = Map::new();
        if let Some((_, column)) = identifier {
            extra.insert(column.to_string(), json!("web-01"));
        }
        let id = add(
            &service,
            table_name,
            resource_data(table_name, "web-01", &extra)?,
            &InteractionProps::root(),
        )
        .await?;
        let mut more = vec![
            format!("**Created by**: No user. OneUptime created this {type_name} on its own."),
            format!("**How it was created**: A OneUptime agent or OpenTelemetry collector reported data for a {type_name} that did not exist in this project yet, so it was registered automatically so the data had somewhere to land."),
            "**Automatically created from telemetry**: Yes.".to_string(),
        ];
        if let Some((identifier_label, _)) = identifier {
            more.push(format!("**{identifier_label}**: `web-01`"));
        }
        assert_eq!(
            lines(&pool, table_name, &id).await?,
            vec![Line {
                event_type: format!("{table_name}Created"),
                markdown: format!(
                    "🤖 [{label} web-01]({DASHBOARD}/{PROJECT}/{route}/{id}) was created automatically by OneUptime the first time telemetry for it arrived."
                ),
                more: Some(more.join("\n\n")),
                color: GREEN.to_string(),
                user_id: None,
            }],
            "{table_name}"
        );
    }

    // A cloud environment is one by its identifier.
    let id = add(
        &service,
        "CloudResource",
        resource_data(
            "CloudResource",
            "AWS ECS · us-east-1",
            &row(json!({"cloudResourceKind": "environment", "resourceIdentifier": "aws_ecs|1|us-east-1"})),
        )?,
        &InteractionProps::root(),
    )
    .await?;
    let found = lines(&pool, "CloudResource", &id).await?;
    let more = found
        .first()
        .and_then(|line| line.more.clone())
        .unwrap_or_default();
    assert!(
        more.contains("OneUptime created this cloud environment on its own.")
            && more.contains("**Resource identifier**: `aws_ecs|1|us-east-1`"),
        "{more}"
    );

    // A cloud resource is one by its provider's id: its identifier is a hash of its identity.
    let id = add(
        &service,
        "CloudResource",
        resource_data(
            "CloudResource",
            "vm-web-01",
            &row(json!({
                "cloudResourceKind": "resource",
                "resourceIdentifier": "4f1c2b",
                "providerResourceId": "/subscriptions/1/virtualMachines/vm-web-01",
            })),
        )?,
        &InteractionProps::root(),
    )
    .await?;
    let found = lines(&pool, "CloudResource", &id).await?;
    let more = found
        .first()
        .and_then(|line| line.more.clone())
        .unwrap_or_default();
    assert!(
        more.contains("OneUptime created this cloud resource on its own.")
            && more
                .contains("**Provider resource ID**: `/subscriptions/1/virtualMachines/vm-web-01`")
            && !more.contains("4f1c2b"),
        "{more}"
    );
    Ok(())
}

/// A line as the test reads it: its event type, what it says and beside, its colour and who.
type Told<'a> = (&'a str, &'a str, Option<&'a str>, &'a str, Option<&'a str>);

#[tokio::test]
async fn an_edit_an_archive_and_a_restore_are_each_told_and_a_heartbeat_is_not() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let id = add(
        &service,
        "Host",
        resource_data("Host", "web-1", &row(json!({"hostIdentifier": "web-1"})))?,
        &bo(),
    )
    .await?;
    let link = |name: &str| format!("[Host {name}]({DASHBOARD}/{PROJECT}/host/{id})");

    // What every heartbeat writes earns no line.
    change(
        &service,
        "Host",
        &id,
        json!({"lastSeenAt": "2026-12-17T10:00:00.000Z", "otelCollectorStatus": "connected"}),
        &InteractionProps::root(),
    )
    .await?;
    change(
        &service,
        "Host",
        &id,
        json!({"description": "The web tier", "name": "web-2"}),
        &bo(),
    )
    .await?;
    change(&service, "Host", &id, json!({"isArchived": true}), &bo()).await?;
    change(
        &service,
        "Host",
        &id,
        json!({"isArchived": false, "retainTelemetryDataForDays": 30}),
        &bo(),
    )
    .await?;

    let found = lines(&pool, "Host", &id).await?;
    let told: Vec<Told<'_>> = found
        .iter()
        .map(|line| {
            (
                line.event_type.as_str(),
                line.markdown.as_str(),
                line.more.as_deref(),
                line.color.as_str(),
                line.user_id.as_deref(),
            )
        })
        .skip(1)
        .collect();
    let updated = format!("📝 {} was updated.", link("web-2"));
    let archived = format!("🗄️ {} was archived.", link("web-2"));
    let restored = format!("♻️ {} was restored from the archive.", link("web-2"));
    assert_eq!(
        told,
        vec![
            (
                "HostUpdated",
                updated.as_str(),
                Some("**Updated fields**: `name`, `description`"),
                GRAY,
                Some(BO)
            ),
            ("HostArchived", archived.as_str(), None, YELLOW, Some(BO)),
            ("HostRestored", restored.as_str(), None, BLUE, Some(BO)),
            (
                "HostUpdated",
                updated.as_str(),
                Some("**Updated fields**: `retainTelemetryDataForDays`"),
                GRAY,
                Some(BO)
            ),
        ]
    );
    Ok(())
}

/// A settings page sends every field it shows, changed or not (#18004).
#[tokio::test]
async fn a_save_that_changes_nothing_is_not_told_and_another_names_only_what_it_changed(
) -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let [one, two] = [Uuid::new_v4(), Uuid::new_v4()];
    for (id, name) in [(one, "one"), (two, "two")] {
        let columns = r#"_id, version, "projectId", name, slug, color"#;
        let values = format!("'{id}', 1, '{PROJECT}', '{name}', '{name}', '#000000'");
        let sql = format!(r#"INSERT INTO "Label" ({columns}) VALUES ({values})"#);
        execute(&pool, &sql).await?;
    }
    let labels = |ids: &[Uuid]| -> Value { ids.iter().map(|id| json!({ "_id": id })).collect() };
    let host = json!({
        "hostIdentifier": "web-1", "description": "The web tier", "labels": labels(&[one, two]),
    });
    let host = resource_data("Host", "web-1", &row(host))?;
    let host = add(&service, "Host", host, &bo()).await?;
    let another = json!({"hostIdentifier": "web-2", "description": "Serves the shop"});
    let another = resource_data("Host", "web-2", &row(another))?;
    let another = add(&service, "Host", another, &bo()).await?;

    let fields = |fields: &str| vec![("HostUpdated", format!("**Updated fields**: {fields}"))];
    let line = |event: &'static str| vec![(event, String::new())];
    let mut told = 1;
    for (saved, new) in [
        (
            json!({
                "name": "web-1", "description": "The web tier", "labels": labels(&[two, one]),
                "isArchived": false, "retainTelemetryDataForDays": null,
            }),
            Vec::new(),
        ),
        (
            json!({"name": "web-1", "description": "", "labels": labels(&[one, two])}),
            fields("`description`"),
        ),
        (json!({"description": null}), Vec::new()),
        (
            json!({"name": "web-1", "labels": labels(&[two])}),
            fields("`labels`"),
        ),
        (json!({"isArchived": true}), line("HostArchived")),
        (json!({"isArchived": true, "name": "web-1"}), Vec::new()),
        (
            json!({"isArchived": true, "name": "web-one"}),
            fields("`name`"),
        ),
        (json!({"isArchived": false}), line("HostRestored")),
    ] {
        change(&service, "Host", &host, saved.clone(), &bo()).await?;
        let lines = lines(&pool, "Host", &host).await?;
        let found: Vec<(&str, String)> = lines[told..]
            .iter()
            .map(|line| {
                (
                    line.event_type.as_str(),
                    line.more.clone().unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(found, new, "{saved}");
        told = lines.len();
    }

    // One save of both is told of the one it changed.
    let both = row(json!({"_id": {"_type": "Includes", "value": [host, another]}}));
    let saved = row(json!({"description": "Serves the shop"}));
    let updated = service
        .update_by(table("Host")?, UpdateBy::new(both, saved, bo()))
        .await?;
    assert_eq!(updated, 2);
    assert_eq!(lines(&pool, "Host", &host).await?.len(), told + 1);
    assert_eq!(lines(&pool, "Host", &another).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_database_nobody_adds_says_what_found_it() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let id = add(
        &service,
        "DatabaseServer",
        resource_data(
            "DatabaseServer",
            "postgres",
            &row(json!({
                "discoverySource": "kubernetes",
                "kubernetesClusterId": CLUSTER,
                "kubernetesNamespace": "data",
                "workloadName": "postgres",
                "workloadKind": "StatefulSet",
                "databaseIdentifier": "pg-1",
            })),
        )?,
        &InteractionProps::root(),
    )
    .await?;
    let found = lines(&pool, "DatabaseServer", &id).await?;
    assert_eq!(
        found,
        vec![Line {
            event_type: "DatabaseServerCreated".to_string(),
            markdown: format!(
                "🤖 [Database postgres]({DASHBOARD}/{PROJECT}/databases/{id}) was created automatically: detected from the pods of StatefulSet data/postgres on Kubernetes cluster prod."
            ),
            more: Some(
                [
                    "**Created by**: No user. OneUptime created this database on its own.",
                    "**How it was created**: The Kubernetes agent reports the pods of the cluster. OneUptime found a database engine running in this workload's pods and registered the workload as one database; the Kubernetes Services in front of it became its endpoints.",
                    "**Discovered from**: Kubernetes",
                    "**Database identifier**: `pg-1`",
                ]
                .join("\n\n")
            ),
            color: GREEN.to_string(),
            user_id: None,
        }]
    );
    Ok(())
}

/// #19147: what an edit changed of a resource is told once in its feed and dated at the edit, also
/// where the feed could not be written right after it. The line of a resource that is gone is not.
#[tokio::test]
async fn an_edit_whose_lines_could_not_be_written_is_told_later() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let service = service(&pool)?;
    let host = resource_data("Host", "web-1", &row(json!({"hostIdentifier": "web-1"})))?;
    let host = add(&service, "Host", host, &bo()).await?;
    let told = lines(&pool, "Host", &host).await?.len();

    let outage = Outage::of_writes(&pool, &["HostFeed"]).await?;
    let saved = json!({"name": "web-2", "isArchived": true});
    change(&service, "Host", &host, saved, &bo()).await?;
    let changed_by = Utc::now();
    outage.end(&pool).await?;
    assert_eq!(lines(&pool, "Host", &host).await?.len(), told);
    let owed = owed_notices(&pool, RECORD_LINE_OWED_JOB).await?;
    assert_eq!(owed.len(), 2, "{owed:?}");

    // A server that stopped before it was done with a job leaves it to another.
    let feeds = RecordFeeds::new(
        DashboardUrl::default(),
        Arc::new(NotPortedWorkspaceMessaging),
    );
    for told in owed.iter().chain(&owed) {
        feeds.write_owed_line(&service, told).await?;
    }
    let found = lines(&pool, "Host", &host).await?;
    let link = format!("[Host web-2]({DASHBOARD}/{PROJECT}/host/{host})");
    let by_bo = |event_type: &str, markdown: String, more: Option<&str>, color: &str| Line {
        event_type: event_type.to_string(),
        markdown,
        more: more.map(str::to_string),
        color: color.to_string(),
        user_id: Some(BO.to_string()),
    };
    let archived = format!("🗄️ {link} was archived.");
    let updated = format!("📝 {link} was updated.");
    let fields = Some("**Updated fields**: `name`");
    assert_eq!(
        found[told..],
        [
            by_bo("HostArchived", archived, None, YELLOW),
            by_bo("HostUpdated", updated, fields, GRAY),
        ]
    );
    let last: DateTime<Utc> = sqlx::query_scalar(r#"SELECT MAX("postedAt") FROM "HostFeed""#)
        .fetch_one(&pool)
        .await?;
    assert!(last < changed_by, "{last}, before {changed_by}");

    // Nothing is owed of an edit that was told of at once.
    let saved = json!({"description": "The web tier"});
    change(&service, "Host", &host, saved, &bo()).await?;
    assert_eq!(lines(&pool, "Host", &host).await?.len(), found.len() + 1);
    let still_owed = owed_notices(&pool, RECORD_LINE_OWED_JOB).await?;
    assert_eq!(still_owed, owed);

    execute(
        &pool,
        &format!(r#"DELETE FROM "Host" WHERE "_id" = '{host}'"#),
    )
    .await?;
    feeds.write_owed_line(&service, &owed[0]).await?;
    assert_eq!(lines(&pool, "Host", &host).await?, Vec::new());
    Ok(())
}
