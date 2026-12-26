//! Adding or removing one of a resource's owners (`ou_model_hooks::owner_feeds`, #14522), written
//! through the service every write of the Dashboard and the API runs through, by a project owner,
//! over a real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it
//! unless `OU_TEST_REQUIRE_SERVICES=1`): the entry each resource's feed gets, in Node's words,
//! colours and event types, crediting whoever did it; and what a database, a message queue and a
//! data store do beside it.

use chrono::{DateTime, Utc};
use ou_db_pg::testing::{owed_notices, Outage};
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_jobs::PgJobQueue;
use ou_model_hooks::owed_lines::RECORD_LINE_OWED_JOB;
use ou_model_hooks::owner_feeds::{OwnedResource, OwnerKind, HAND_PICKED_OWNERS, OWNED_RESOURCES};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// The member made an owner.
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
/// The project's owner, who adds and removes owners.
const BO: &str = "a0000000-0000-4000-8000-000000000002";
/// A team with a name.
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
/// A team with none.
const UNNAMED_TEAM: &str = "44444444-4444-4444-8444-444444444444";
/// The data store the watched tables are in.
const STORE: &str = "55555555-5555-4555-8555-555555555555";
/// Where the dashboard is when nothing is set.
const DASHBOARD: &str = "http://localhost/dashboard";

/// 👨🏻‍💻, Node's opening of an entry about a person.
const PERSON: &str = "\u{1F468}\u{1F3FB}\u{200D}\u{1F4BB}";
/// 👨🏻‍👩🏻‍👦🏻, Node's opening of an entry about a team.
const TEAM_EMOJI: &str = "\u{1F468}\u{1F3FB}\u{200D}\u{1F469}\u{1F3FB}\u{200D}\u{1F466}\u{1F3FB}";

/// What each resource's entry calls it and where it links to, as Node's
/// `<Resource>Service.get<Resource>MarkdownLink` wrote it (a cloud resource seeded as one Cloud
/// monitors, a watched table without a schema).
const NODE_LINKS: &[(&str, &str, &str)] = &[
    ("CephCluster", "Ceph Cluster", "ceph"),
    ("CloudResource", "Cloud Resource", "cloud"),
    ("DataAsset", "Table", "data-observability/tables"),
    ("DataStore", "Data Store", "data-security/stores"),
    ("DatabaseServer", "Database", "databases"),
    ("DockerHost", "Docker Host", "docker"),
    ("DockerSwarmCluster", "Docker Swarm Cluster", "docker-swarm"),
    ("Host", "Host", "host"),
    ("KubernetesCluster", "Kubernetes Cluster", "kubernetes"),
    ("OpenStackCloud", "OpenStack Cloud", "openstack"),
    ("PodmanHost", "Podman Host", "podman"),
    ("ProxmoxCluster", "Proxmox Cluster", "proxmox"),
    ("Service", "Service", "service"),
    ("StorageArray", "Storage Array", "storage-arrays"),
    ("VMwareVCenter", "vCenter", "vmware"),
    ("XcpNgPool", "XCP-ng Pool", "xcp-ng"),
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

/// A database copied from Node's baseline, holding the project, its two members, its teams and
/// the data store its watched tables are in.
async fn database() -> TestResult<Option<(TestPgDatabase, PgPool)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{ADA}', 1, 'Ada Lovelace', 'ada@example.com', 'ada')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{BO}', 1, 'Bo Owner', 'bo@example.com', 'bo')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{UNNAMED_TEAM}', 1, '{PROJECT}', '', 'unnamed')"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{ADA}', true)"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{BO}', true)"),
    ] {
        execute(&pool, &sql).await?;
    }
    insert_resource(&pool, "DataStore", STORE, "warehouse", &[]).await?;
    Ok(Some((database, pool)))
}

/// A row `id` of the resource table `table_name` named `name`, with every column the schema
/// requires and `extra`'s.
async fn insert_resource(
    pool: &PgPool,
    table_name: &str,
    id: &str,
    name: &str,
    extra: &[(&str, &str)],
) -> TestResult {
    let descriptor = table(table_name)?;
    let mut columns = vec![
        "_id".to_string(),
        "version".to_string(),
        "projectId".to_string(),
        "name".to_string(),
    ];
    let mut values = vec![
        format!("'{id}'"),
        "1".to_string(),
        format!("'{PROJECT}'"),
        format!("'{name}'"),
    ];
    for (column, value) in extra {
        columns.push((*column).to_string());
        values.push(format!("'{value}'"));
    }
    for column in descriptor.columns() {
        let taken = columns.iter().any(|name| name == column.name);
        if column.nullable || column.default_value.is_some() || column.primary || taken {
            continue;
        }
        if ["createdAt", "updatedAt", "deletedAt"].contains(&column.name) {
            continue;
        }
        let value = match column.name {
            "dataStoreId" => format!("'{STORE}'"),
            _ if column.sql_type == "uuid" => format!("'{}'", Uuid::new_v4()),
            _ => format!("'{name}-{}'", column.name),
        };
        columns.push(column.name.to_string());
        values.push(value);
    }
    let columns: Vec<String> = columns.iter().map(|name| format!("\"{name}\"")).collect();
    let sql = format!(
        "INSERT INTO \"{table_name}\" ({}) VALUES ({})",
        columns.join(", "),
        values.join(", ")
    );
    execute(pool, &sql).await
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

/// Makes `owner` (a person or a team) an owner of `record_id`, as `props`.
async fn add_owner(
    service: &PgService,
    owner_table: &str,
    record_column: &str,
    record_id: &str,
    kind: OwnerKind,
    owner: &str,
    props: &InteractionProps,
) -> TestResult<Uuid> {
    let created = service
        .create(
            table(owner_table)?,
            row(json!({
                record_column: record_id,
                kind.column(): owner,
                "projectId": PROJECT,
            })),
            props,
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the owner row has no id")?;
    Ok(Uuid::parse_str(id)?)
}

/// Takes the owner row `id` off, as `props`.
async fn remove_owner(
    service: &PgService,
    owner_table: &str,
    id: Uuid,
    props: &InteractionProps,
) -> TestResult<u64> {
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(id.to_string()));
    Ok(service
        .delete_by(table(owner_table)?, DeleteBy::new(query, props.clone()))
        .await?)
}

/// One of a resource's feed entries.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    event_type: String,
    markdown: String,
    color: String,
    user_id: Option<String>,
}

/// The entries of `resource`'s feed about `record_id`, oldest first.
async fn entries(
    pool: &PgPool,
    resource: &OwnedResource,
    record_id: &str,
) -> TestResult<Vec<Entry>> {
    let sql = format!(
        "SELECT \"{event}\" AS event_type, \"feedInfoInMarkdown\" AS markdown, \"displayColor\" AS color, \"userId\"::text AS user_id FROM \"{feed}\" WHERE \"{record}\" = '{record_id}' AND \"projectId\" = '{PROJECT}' ORDER BY \"postedAt\", \"createdAt\"",
        event = resource.feed.event_type_column,
        feed = resource.feed.table,
        record = resource.feed.record_column,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_all(pool)
        .await?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(Entry {
            event_type: row.try_get("event_type")?,
            markdown: row.try_get("markdown")?,
            color: row.try_get("color")?,
            user_id: row.try_get("user_id")?,
        });
    }
    Ok(entries)
}

/// The entry Node wrote when `kind` `name` was added (`removed` false) to or removed (`removed`
/// true) from a resource, `link` the resource's Markdown link, by Bo.
fn node_entry(kind: OwnerKind, removed: bool, name: &str, link: &str) -> Entry {
    let verb = if removed { "Removed" } else { "Added" };
    let (event_type, markdown) = match (kind, removed) {
        (OwnerKind::User, false) => (
            "OwnerUserAdded",
            format!("{PERSON} {verb} **{name}** as an owner of {link}."),
        ),
        (OwnerKind::User, true) => (
            "OwnerUserRemoved",
            format!("{PERSON} {verb} **{name}** as an owner of {link}."),
        ),
        (OwnerKind::Team, false) => (
            "OwnerTeamAdded",
            format!("{TEAM_EMOJI} {verb} team **{name}** as an owner of {link}."),
        ),
        (OwnerKind::Team, true) => (
            "OwnerTeamRemoved",
            format!("{TEAM_EMOJI} {verb} team **{name}** as an owner of {link}."),
        ),
    };
    Entry {
        event_type: event_type.to_string(),
        markdown,
        color: if removed { "#ef4444" } else { "#6b7280" }.to_string(),
        user_id: Some(BO.to_string()),
    }
}

/// Ada, as every feed entry names a member: a link to her page in the project.
fn ada() -> String {
    format!("[Ada Lovelace]({DASHBOARD}/{PROJECT}/users/{ADA})")
}

/// The owner of `kind` the tests add, and how an entry names them.
fn owner_of(kind: OwnerKind) -> (&'static str, String) {
    match kind {
        OwnerKind::User => (ADA, ada()),
        OwnerKind::Team => (TEAM, "SRE".to_string()),
    }
}

#[tokio::test]
async fn adding_and_removing_an_owner_writes_the_resource_s_feed_as_node_did() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    assert_eq!(
        OWNED_RESOURCES.len(),
        NODE_LINKS.len(),
        "every resource Node's owner services wrote the feed of, and no other"
    );
    for (index, resource) in OWNED_RESOURCES.iter().enumerate() {
        let (_, label, route) = NODE_LINKS
            .iter()
            .find(|(table, _, _)| *table == resource.table)
            .ok_or_else(|| format!("Node wrote no entry for {}", resource.table))?;
        let record_id = format!("66666666-6666-4666-8666-{index:012}");
        let extra: &[(&str, &str)] = match resource.table {
            "CloudResource" => &[("cloudResourceKind", "resource")],
            _ => &[],
        };
        if resource.table != "DataStore" {
            insert_resource(&pool, resource.table, &record_id, "web-1", extra).await?;
        }
        let (record_id, name) = if resource.table == "DataStore" {
            (STORE.to_string(), "warehouse")
        } else {
            (record_id, "web-1")
        };
        let link = format!("[{label} {name}]({DASHBOARD}/{PROJECT}/{route}/{record_id})");
        let mut expected = Vec::new();
        for kind in OwnerKind::ALL {
            let (owner, named) = owner_of(kind);
            let owner_table = resource.owner_table(kind);
            let id = add_owner(
                &service,
                owner_table,
                resource.record_column,
                &record_id,
                kind,
                owner,
                &bo(),
            )
            .await?;
            expected.push(node_entry(kind, false, &named, &link));
            assert_eq!(
                entries(&pool, resource, &record_id).await?,
                expected,
                "{owner_table}: the added entry"
            );
            assert_eq!(remove_owner(&service, owner_table, id, &bo()).await?, 1);
            expected.push(node_entry(kind, true, &named, &link));
            assert_eq!(
                entries(&pool, resource, &record_id).await?,
                expected,
                "{owner_table}: the removed entry"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_team_without_a_name_is_not_written_about() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let resource = OWNED_RESOURCES
        .iter()
        .find(|resource| resource.table == "Host")
        .ok_or("no host")?;
    let host = "77777777-7777-4777-8777-777777777777";
    insert_resource(&pool, "Host", host, "web-1", &[]).await?;
    let id = add_owner(
        &service,
        "HostOwnerTeam",
        "hostId",
        host,
        OwnerKind::Team,
        UNNAMED_TEAM,
        &bo(),
    )
    .await?;
    assert_eq!(remove_owner(&service, "HostOwnerTeam", id, &bo()).await?, 1);
    assert_eq!(entries(&pool, resource, host).await?, Vec::new());
    Ok(())
}

#[tokio::test]
async fn names_are_escaped_and_an_owner_rule_s_entry_credits_nobody() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let resource = OWNED_RESOURCES
        .iter()
        .find(|resource| resource.table == "KubernetesCluster")
        .ok_or("no cluster")?;
    let cluster = "88888888-8888-4888-8888-888888888888";
    insert_resource(&pool, "KubernetesCluster", cluster, "prod_[eu]", &[]).await?;
    execute(
        &pool,
        &format!("UPDATE \"Team\" SET name = 'SRE *core*' WHERE _id = '{TEAM}'"),
    )
    .await?;
    // An owner rule adds its owners as OneUptime, naming nobody.
    add_owner(
        &service,
        "KubernetesClusterOwnerTeam",
        "kubernetesClusterId",
        cluster,
        OwnerKind::Team,
        TEAM,
        &InteractionProps::root(),
    )
    .await?;
    let link =
        format!("[Kubernetes Cluster prod\\_\\[eu\\]]({DASHBOARD}/{PROJECT}/kubernetes/{cluster})");
    let mut expected = node_entry(OwnerKind::Team, false, "SRE \\*core\\*", &link);
    expected.user_id = None;
    assert_eq!(entries(&pool, resource, cluster).await?, vec![expected]);
    Ok(())
}

#[tokio::test]
async fn an_environment_and_a_table_in_a_schema_are_named_as_node_named_them() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let environment = "99999999-9999-4999-8999-999999999991";
    insert_resource(&pool, "CloudResource", environment, "aws-prod", &[]).await?;
    let orders = "99999999-9999-4999-8999-999999999992";
    insert_resource(
        &pool,
        "DataAsset",
        orders,
        "orders",
        &[("schemaName", "public")],
    )
    .await?;
    for (resource_table, record_id, link) in [
        (
            "CloudResource",
            environment,
            format!(
                "[Cloud Environment aws-prod]({DASHBOARD}/{PROJECT}/app-platforms/{environment})"
            ),
        ),
        (
            "DataAsset",
            orders,
            format!(
                "[Table public.orders]({DASHBOARD}/{PROJECT}/data-observability/tables/{orders})"
            ),
        ),
    ] {
        let resource = OWNED_RESOURCES
            .iter()
            .find(|resource| resource.table == resource_table)
            .ok_or("no resource")?;
        add_owner(
            &service,
            resource.owner_user_table,
            resource.record_column,
            record_id,
            OwnerKind::User,
            ADA,
            &bo(),
        )
        .await?;
        assert_eq!(
            entries(&pool, resource, record_id).await?,
            vec![node_entry(OwnerKind::User, false, &ada(), &link)]
        );
    }
    Ok(())
}

/// The owners `table`'s row `id` counts as its rules', by kind.
async fn automatic_assignments(pool: &PgPool, table_name: &str, id: &str) -> TestResult<Value> {
    let sql = format!(
        "SELECT \"automaticAssignments\" AS assigned FROM \"{table_name}\" WHERE _id = '{id}'"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await?;
    Ok(row
        .try_get::<Option<Value>, _>("assigned")?
        .unwrap_or(Value::Null))
}

#[tokio::test]
async fn an_owner_a_person_adds_stops_counting_as_an_owner_rule_s() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let label = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    let assigned = json!({
        "labelIds": [label],
        "ownerUserIds": [ADA, BO],
        "ownerTeamIds": [TEAM],
    });
    // A database (whose feed is written too) and a message queue (which has none).
    let cases = [
        (
            "DatabaseServer",
            "DatabaseServerOwnerUser",
            "DatabaseServerOwnerTeam",
            "databaseServerId",
        ),
        (
            "MessageQueue",
            "MessageQueueOwnerUser",
            "MessageQueueOwnerTeam",
            "messageQueueId",
        ),
    ];
    assert_eq!(HAND_PICKED_OWNERS.len(), 1);
    for (index, (resource_table, user_table, team_table, record_column)) in
        cases.into_iter().enumerate()
    {
        let by_rule = format!("dddddddd-dddd-4ddd-8ddd-{index:012}");
        let by_person = format!("eeeeeeee-eeee-4eee-8eee-{index:012}");
        for (id, name) in [
            (&by_rule, "orders-by-rule"),
            (&by_person, "orders-by-person"),
        ] {
            insert_resource(&pool, resource_table, id, name, &[]).await?;
            execute(
                &pool,
                &format!("UPDATE \"{resource_table}\" SET \"automaticAssignments\" = '{assigned}'::jsonb WHERE _id = '{id}'"),
            )
            .await?;
        }
        // The rules add theirs as OneUptime: they stay the rules'.
        add_owner(
            &service,
            user_table,
            record_column,
            &by_rule,
            OwnerKind::User,
            ADA,
            &InteractionProps::root(),
        )
        .await?;
        add_owner(
            &service,
            team_table,
            record_column,
            &by_rule,
            OwnerKind::Team,
            TEAM,
            &InteractionProps::root(),
        )
        .await?;
        assert_eq!(
            automatic_assignments(&pool, resource_table, &by_rule).await?,
            assigned
        );
        // A person's are theirs, kind by kind; the others stay the rules'.
        add_owner(
            &service,
            user_table,
            record_column,
            &by_person,
            OwnerKind::User,
            ADA,
            &bo(),
        )
        .await?;
        assert_eq!(
            automatic_assignments(&pool, resource_table, &by_person).await?,
            json!({"labelIds": [label], "ownerUserIds": [BO], "ownerTeamIds": [TEAM]}),
            "{user_table}"
        );
        add_owner(
            &service,
            team_table,
            record_column,
            &by_person,
            OwnerKind::Team,
            TEAM,
            &bo(),
        )
        .await?;
        assert_eq!(
            automatic_assignments(&pool, resource_table, &by_person).await?,
            json!({"labelIds": [label], "ownerUserIds": [BO], "ownerTeamIds": []}),
            "{team_table}"
        );
    }
    // A row whose rules recorded nothing is left as it is.
    let untouched = "ffffffff-ffff-4fff-8fff-ffffffffffff";
    insert_resource(&pool, "DatabaseServer", untouched, "billing", &[]).await?;
    let before = automatic_assignments(&pool, "DatabaseServer", untouched).await?;
    add_owner(
        &service,
        "DatabaseServerOwnerUser",
        "databaseServerId",
        untouched,
        OwnerKind::User,
        ADA,
        &bo(),
    )
    .await?;
    assert_eq!(
        automatic_assignments(&pool, "DatabaseServer", untouched).await?,
        before
    );
    Ok(())
}

/// A proposal OneUptime AI made about the data store, of `kind`, `status`.
async fn insert_proposal(
    pool: &PgPool,
    id: &str,
    store: &str,
    kind: &str,
    status: &str,
) -> TestResult {
    let sql = format!(
        "INSERT INTO \"DataSecurityAiProposal\" (_id, version, \"projectId\", \"dataStoreId\", kind, status, autonomy, \"planFingerprint\", \"planKey\", safety, title, work) VALUES ('{id}', 1, '{PROJECT}', '{store}', '{kind}', '{status}', 'Ask', 'fingerprint-{id}', 'key-{id}', 'Safe', 'Owners for the store', 'Owners')"
    );
    execute(pool, &sql).await
}

/// The proposal's status, whether it expired, and its version.
async fn proposal_status(pool: &PgPool, id: &str) -> TestResult<(String, bool, i32)> {
    let sql = format!("SELECT status, \"expiredAt\" IS NOT NULL AS expired, version FROM \"DataSecurityAiProposal\" WHERE _id = '{id}'");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await?;
    Ok((
        row.try_get("status")?,
        row.try_get("expired")?,
        row.try_get("version")?,
    ))
}

#[tokio::test]
async fn a_store_given_an_owner_no_longer_waits_for_the_owners_ai_proposed() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool)?;
    let other_store = "56565656-5656-4565-8565-565656565656";
    insert_resource(&pool, "DataStore", other_store, "lake", &[]).await?;
    let waiting = "12121212-1212-4121-8121-121212121212";
    let decided = "13131313-1313-4131-8131-131313131313";
    let another_kind = "14141414-1414-4141-8141-141414141414";
    let another_store = "15151515-1515-4151-8151-151515151515";
    insert_proposal(&pool, waiting, STORE, "SetStoreOwners", "Proposed").await?;
    insert_proposal(&pool, decided, STORE, "SetStoreOwners", "Applied").await?;
    insert_proposal(&pool, another_kind, STORE, "CreateOwnerRule", "Proposed").await?;
    insert_proposal(
        &pool,
        another_store,
        other_store,
        "SetStoreOwners",
        "Proposed",
    )
    .await?;
    // Whoever adds it: here an owner rule, as OneUptime.
    add_owner(
        &service,
        "DataStoreOwnerTeam",
        "dataStoreId",
        STORE,
        OwnerKind::Team,
        TEAM,
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(
        proposal_status(&pool, waiting).await?,
        ("Expired".to_string(), true, 2)
    );
    assert_eq!(
        proposal_status(&pool, decided).await?,
        ("Applied".to_string(), false, 1)
    );
    assert_eq!(
        proposal_status(&pool, another_kind).await?,
        ("Proposed".to_string(), false, 1)
    );
    assert_eq!(
        proposal_status(&pool, another_store).await?,
        ("Proposed".to_string(), false, 1)
    );
    // And a person.
    add_owner(
        &service,
        "DataStoreOwnerUser",
        "dataStoreId",
        other_store,
        OwnerKind::User,
        ADA,
        &bo(),
    )
    .await?;
    assert_eq!(
        proposal_status(&pool, another_store).await?,
        ("Expired".to_string(), true, 2)
    );
    Ok(())
}

/// #19147: who became an owner of a resource, and who is none any more, is told once in its feed
/// and dated at the change, also where the feed could not be written right after it.
#[tokio::test]
async fn an_owner_whose_line_could_not_be_written_is_told_of_later() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let service = service(&pool)?;
    let resource = OWNED_RESOURCES
        .iter()
        .find(|resource| resource.table == "Host")
        .ok_or("no host")?;
    let host = "99999999-9999-4999-8999-999999999999";
    insert_resource(&pool, "Host", host, "web-1", &[]).await?;
    let (owners, kind, by) = ("HostOwnerTeam", OwnerKind::Team, bo());
    let add = || add_owner(&service, owners, "hostId", host, kind, TEAM, &by);

    let outage = Outage::of_writes(&pool, &["HostFeed"]).await?;
    let id = add().await?;
    assert_eq!(remove_owner(&service, owners, id, &by).await?, 1);
    let changed_by = Utc::now();
    outage.end(&pool).await?;
    assert_eq!(entries(&pool, resource, host).await?, Vec::new());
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
    let link = format!("[Host web-1]({DASHBOARD}/{PROJECT}/host/{host})");
    let expected = [false, true].map(|is_removed| node_entry(kind, is_removed, "SRE", &link));
    assert_eq!(entries(&pool, resource, host).await?, expected);
    let last: DateTime<Utc> = sqlx::query_scalar(r#"SELECT MAX("postedAt") FROM "HostFeed""#)
        .fetch_one(&pool)
        .await?;
    assert!(last < changed_by, "{last}, before {changed_by}");

    // Nothing is owed of an owner who was told of at once.
    add().await?;
    assert_eq!(entries(&pool, resource, host).await?.len(), 3);
    let still_owed = owed_notices(&pool, RECORD_LINE_OWED_JOB).await?;
    assert_eq!(still_owed, owed);
    Ok(())
}
