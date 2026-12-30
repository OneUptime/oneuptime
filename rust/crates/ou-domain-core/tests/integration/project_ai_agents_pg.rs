//! The AI agents Inventory > Fleet lists (`POST /resource-ai-access/agents`, #22235): each one
//! whose resource the reader may read, as the resource's own table says it, and no others.

use super::ai_agent_reset_pg::stored;
use super::logged::logged_while;
use super::r3_t2_network_ai_pg::{
    build_harness, post_user, register_user, seed_label, seed_project, TestHarness,
};
use super::r3_t2_server_products_pg::set_server_products_off;
use axum::http::StatusCode;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{find_table, UserPermission};
use ou_model_hooks::resource_ai_access::settings::Place;
use ou_model_hooks::resource_ai_access::AiResourceType;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::BTreeSet;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The permissions that read a project's resources of every kind.
const READ_EVERY_KIND: [&str; 7] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
];

/// Everything that has an AI agent.
fn places() -> impl Iterator<Item = Place> {
    let resources = AiResourceType::ALL.into_iter().map(Place::Resource);
    [Place::KubernetesCluster].into_iter().chain(resources)
}

/// What the answer calls the kind of a resource.
fn kind(place: Place) -> &'static str {
    match place {
        Place::KubernetesCluster => "KubernetesCluster",
        Place::Resource(kind) => kind.name(),
    }
}

/// The permissions that read a kind of resource.
fn readers(place: Place) -> &'static [&'static str] {
    find_table(place.table()).map_or(&[], |table| table.read_permissions())
}

/// Somebody of the project who holds `permissions` and nothing else.
fn person(h: &TestHarness, project: Uuid, permissions: Vec<UserPermission>) -> TestResult<String> {
    register_user(&h.resolver, project, Uuid::new_v4(), permissions)
}

async fn asked(h: &TestHarness, project: Uuid, jwt: &str, body: Value) -> TestResult<Value> {
    let route = "/resource-ai-access/agents";
    let (status, answer) = post_user(&h.app, route, jwt, project, body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(answer)
}

/// The agents somebody is answered, of a project with less than one answer holds.
async fn agents_seen(h: &TestHarness, project: Uuid, jwt: &str) -> TestResult<Vec<Value>> {
    let answer = asked(h, project, jwt, json!({})).await?;
    assert!(answer["nextCursor"].is_null(), "{answer}");
    Ok(answer["agents"].as_array().ok_or("agents")?.clone())
}

/// What somebody is answered of each agent under `field`.
async fn seen(
    h: &TestHarness,
    project: Uuid,
    jwt: &str,
    field: &str,
) -> TestResult<BTreeSet<String>> {
    let agents = agents_seen(h, project, jwt).await?;
    Ok(agents
        .iter()
        .filter_map(|agent| agent[field].as_str().map(str::to_string))
        .collect())
}

fn kinds(places: impl Iterator<Item = Place>) -> BTreeSet<String> {
    places.map(|place| kind(place).to_string()).collect()
}

/// Sets a column of one record.
async fn set(pool: &PgPool, table: &str, id: Uuid, assignment: &str) -> TestResult {
    let sql = format!(r#"UPDATE "{table}" SET {assignment} WHERE "_id" = $1"#);
    let changed = sqlx::query(AssertSqlSafe(sql))
        .bind(id)
        .execute(pool)
        .await?;
    assert_eq!(changed.rows_affected(), 1, "{table}: {assignment}");
    Ok(())
}

/// Every kind of resource has its agent on the list, named by its resource, and an agent is online
/// where the resource's own page says so.
#[tokio::test]
async fn each_ai_agent_is_listed_with_its_resource_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Fleet Co").await?;
    let h = build_harness(pool.clone(), project).await?;
    let owner = person(&h, project, vec![UserPermission::allow("ProjectOwner")])?;

    let mut expected = Vec::new();
    for (nth, place) in places().enumerate() {
        let (resource, agent) = stored(&pool, project, place).await?;
        let name = format!("{} {nth}", kind(place));
        let named = format!(r#""name" = '{name}'"#);
        set(&pool, place.table(), resource, &named).await?;
        let agents = match place {
            Place::KubernetesCluster => "KubernetesAiAgent",
            Place::Resource(_) => "ResourceAiAgent",
        };
        // Heard of just now, too long ago for one that says it is connected, or signed off.
        let (status, minutes) = [("connected", 1), ("connected", 6), ("disconnected", 1)][nth % 3];
        let reported = format!(
            r#""connectionStatus" = '{status}', "agentVersion" = '19.0.{nth}',
               "lastAliveAt" = NOW() - INTERVAL '{minutes} minutes'"#
        );
        set(&pool, agents, agent, &reported).await?;
        expected.push((place, resource, agent, name, nth % 3 == 0));
    }

    let mut agents = agents_seen(&h, project, &owner).await?;
    assert_eq!(agents.len(), 14);
    for (place, resource, agent, name, is_online) in expected {
        let nth = agents
            .iter()
            .position(|listed| listed["agentId"] == json!(agent))
            .ok_or_else(|| format!("{place:?} has no agent on the list"))?;
        let mut listed = agents.remove(nth);
        let last_alive_at = listed["lastAliveAt"].take();
        assert_eq!(
            listed,
            json!({
                "agentId": agent,
                "resourceType": kind(place),
                "resourceId": resource,
                "resourceName": name,
                "isOnline": is_online,
                "agentVersion": listed["agentVersion"],
                "lastAliveAt": null,
            }),
            "{place:?}"
        );

        let (route, body, of_agent) = match place {
            Place::KubernetesCluster => (
                "/kubernetes-cluster/ai-access/status",
                json!({ "clusterId": resource }),
                "aiAgent",
            ),
            Place::Resource(kind) => (
                "/resource-ai-access/status",
                json!({ "resourceType": kind.name(), "resourceId": resource }),
                "agent",
            ),
        };
        let (status, page) = post_user(&h.app, route, &owner, project, body).await?;
        assert_eq!(status, StatusCode::OK, "{place:?}: {page}");
        let on_its_page = &page[of_agent];
        assert_eq!(on_its_page["isOnline"], json!(is_online), "{place:?}");
        assert_eq!(on_its_page["lastAliveAt"], last_alive_at, "{place:?}");
        let version = &on_its_page["agentVersion"];
        assert_eq!(*version, listed["agentVersion"], "{place:?}");
        assert!(version.is_string(), "{place:?}: {page}");
    }
    Ok(())
}

/// A block on one product takes that product's agents off the list and leaves the others: each
/// permission of each kind of resource is blocked in turn. Who holds that one alone is listed the
/// product's agents and no others.
#[tokio::test]
async fn a_block_on_one_product_leaves_the_ai_agents_of_the_others_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Fleet Co").await?;
    let h = build_harness(pool.clone(), project).await?;
    for place in places() {
        stored(&pool, project, place).await?;
    }
    let member = || UserPermission::allow("ProjectMember");
    let everybodys = person(&h, project, vec![member()])?;
    let listed = seen(&h, project, &everybodys, "resourceType").await?;
    assert_eq!(listed, kinds(places()));

    let mut tried = BTreeSet::new();
    for permission in places().flat_map(readers) {
        if READ_EVERY_KIND.contains(permission) || !tried.insert(*permission) {
            continue;
        }
        let (its_own, others): (Vec<Place>, Vec<Place>) =
            places().partition(|place| readers(*place).contains(permission));

        let blocked = vec![member(), UserPermission::block(*permission)];
        let blocked = person(&h, project, blocked)?;
        let listed = seen(&h, project, &blocked, "resourceType").await?;
        assert_eq!(listed, kinds(others.into_iter()), "{permission} blocked");

        let alone = person(&h, project, vec![UserPermission::allow(*permission)])?;
        let listed = seen(&h, project, &alone, "resourceType").await?;
        assert_eq!(listed, kinds(its_own.into_iter()), "{permission} alone");
    }
    // To read each of the twelve kinds, and the three roles of its product.
    assert_eq!(tried.len(), 48, "{tried:?}");

    for reads_none in [
        vec![member(), UserPermission::block("Viewer")],
        vec![UserPermission::allow("ReadProjectIncident")],
    ] {
        let reads_none = person(&h, project, reads_none)?;
        let listed = seen(&h, project, &reads_none, "resourceType").await?;
        assert_eq!(listed, BTreeSet::new());
    }
    Ok(())
}

/// A role limited to a label is listed the agents of the resources that carry it. The agent of a
/// resource that is archived, deleted or another project's is nobody's to see here, nor is that
/// of a product that is off on this server.
#[tokio::test]
async fn an_ai_agent_is_listed_where_its_resource_is_in_the_readers_lists_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Fleet Co").await?;
    let elsewhere = seed_project(&pool, "Another Co").await?;
    let h = build_harness(pool.clone(), project).await?;
    let docker = Place::Resource(AiResourceType::DockerHost);
    let host = Place::Resource(AiResourceType::Host);
    let cluster = Place::KubernetesCluster;

    let label = seed_label(&pool, project, "Theirs").await?;
    let mut theirs = BTreeSet::new();
    let mut everybodys = BTreeSet::new();
    for (place, link) in [(docker, "dockerHostId"), (cluster, "kubernetesClusterId")] {
        let (with_label, agent) = stored(&pool, project, place).await?;
        let sql = format!(
            r#"INSERT INTO "{}Label" ("{link}", "labelId") VALUES ($1, $2)"#,
            place.table()
        );
        sqlx::query(AssertSqlSafe(sql))
            .bind(with_label)
            .bind(label)
            .execute(&pool)
            .await?;
        theirs.insert(agent.to_string());
        everybodys.insert(agent.to_string());
        let (_, agent) = stored(&pool, project, place).await?;
        everybodys.insert(agent.to_string());
    }
    let (_, of_a_host) = stored(&pool, project, host).await?;
    everybodys.insert(of_a_host.to_string());

    for (place, gone) in [
        (docker, r#""isArchived" = TRUE"#),
        (host, r#""deletedAt" = NOW()"#),
        (cluster, r#""isArchived" = TRUE"#),
    ] {
        let (resource, _) = stored(&pool, project, place).await?;
        set(&pool, place.table(), resource, gone).await?;
        stored(&pool, elsewhere, place).await?;
    }
    // An agent that says it is of another project's host, and one of a kind nobody knows.
    let (not_theirs, _) = stored(&pool, elsewhere, host).await?;
    for (column, value) in [
        ("resourceId", not_theirs.to_string()),
        ("resourceType", "Mainframe".to_string()),
    ] {
        let (_, agent) = stored(&pool, project, host).await?;
        let assignment = format!(r#""{column}" = '{value}'"#);
        set(&pool, "ResourceAiAgent", agent, &assignment).await?;
    }

    let owner = person(&h, project, vec![UserPermission::allow("ProjectOwner")])?;
    assert_eq!(seen(&h, project, &owner, "agentId").await?, everybodys);
    let of_a_label = ["ReadDockerHost", "ReadKubernetesCluster", "ReadHost"]
        .map(|permission| UserPermission::allow(permission).with_labels([label.to_string()]));
    let of_a_label = person(&h, project, of_a_label.to_vec())?;
    assert_eq!(seen(&h, project, &of_a_label, "agentId").await?, theirs);

    set_server_products_off(&pool, &[ProductKey::Docker, ProductKey::Kubernetes]).await?;
    let of_hosts = BTreeSet::from([of_a_host.to_string()]);
    assert_eq!(seen(&h, project, &owner, "agentId").await?, of_hosts);
    Ok(())
}

/// A project with more agents than one answer holds is read to its end, each agent once, a
/// thousand resources at a time and not one by one.
#[tokio::test]
async fn many_ai_agents_are_answered_in_parts_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Fleet Co").await?;
    let h = build_harness(pool.clone(), project).await?;
    let hosts = |label: Option<Uuid>, count: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"WITH hosts AS (
                     INSERT INTO "Host" ("version", "projectId", "name", "slug", "hostIdentifier")
                     SELECT 1, $1, name, name, name
                     FROM (SELECT 'edge-' || gen_random_uuid() AS name FROM generate_series(1, $3)) AS n
                     RETURNING "_id"),
                   labelled AS (
                     INSERT INTO "HostLabel" ("hostId", "labelId")
                     SELECT "_id", $2 FROM hosts WHERE $2 IS NOT NULL)
                   INSERT INTO "ResourceAiAgent" ("version", "projectId", "resourceType", "resourceId")
                   SELECT 1, $1, 'Host', "_id" FROM hosts"#,
            )
            .bind(project)
            .bind(label)
            .bind(count)
            .execute(&pool)
            .await
        }
    };
    let label = seed_label(&pool, project, "Theirs").await?;
    hosts(Some(label), 3).await?;
    hosts(None, 9_999).await?;
    let (_, of_a_cluster) = stored(&pool, project, Place::KubernetesCluster).await?;

    let owner = person(&h, project, vec![UserPermission::allow("ProjectOwner")])?;
    let label = UserPermission::allow("ReadHost").with_labels([label.to_string()]);
    let of_a_label = person(&h, project, vec![label])?;
    for (jwt, listed) in [(&owner, 10_003), (&of_a_label, 3)] {
        let mut agents = Vec::new();
        let mut sizes = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let asking = asked(&h, project, jwt, json!({ "cursor": cursor }));
            let (answer, statements) = logged_while("sqlx", asking)
                .await
                .map_err(|error| error.to_string())?;
            let answer = answer?;
            // Ten thousand hosts are ten reads, and the rest of a request is a handful.
            let reads = statements.len();
            assert!((1..=30).contains(&reads), "{reads}: {statements:#?}");
            let part = answer["agents"].as_array().ok_or("agents")?;
            sizes.push(part.len());
            agents.extend(part.iter().map(|agent| agent["agentId"].to_string()));
            cursor = answer["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        assert_eq!(sizes.len(), 2, "{sizes:?}");
        assert_eq!(agents.iter().collect::<BTreeSet<_>>().len(), listed);
        assert_eq!(agents.len(), listed);
        let has_the_clusters = agents.contains(&json!(of_a_cluster).to_string());
        assert_eq!(has_the_clusters, listed == 10_003);
    }

    let route = "/resource-ai-access/agents";
    for cursor in [json!("the next one"), json!(7)] {
        let body = json!({ "cursor": cursor });
        let (status, answer) = post_user(&h.app, route, &owner, project, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], json!("Invalid cursor."), "{answer}");
    }
    Ok(())
}
