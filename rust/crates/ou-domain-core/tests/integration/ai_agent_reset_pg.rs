//! What the feed of a resource, or of a Kubernetes cluster, says when somebody resets its AI
//! agent (Node's `resetAgent` of `KubernetesAiAgentService` and `ResourceAiAgentService`).

use super::r3_t2_network_ai_pg::{
    build_harness, post_api_key, post_user, register_user, seed_project, seed_user,
};
use axum::http::StatusCode;
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{find_table, UserPermission};
use ou_model_hooks::feed::{user_link, FeedTable};
use ou_model_hooks::resource_ai_access::settings::Place;
use ou_model_hooks::resource_ai_access::AiResourceType;
use ou_model_hooks::DashboardUrl;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What a feed line holds: its words, what is under it, its colour, who did it and its type.
type Line = (String, Option<String>, String, Option<Uuid>, String);

/// What the agent of each kind of resource is called.
fn agent_name(kind: AiResourceType) -> &'static str {
    match kind {
        AiResourceType::DockerHost => "Docker AI agent",
        AiResourceType::PodmanHost => "Podman AI agent",
        AiResourceType::DockerSwarmCluster => "Docker Swarm AI agent",
        AiResourceType::ProxmoxCluster => "Proxmox AI agent",
        AiResourceType::VMwareVCenter => "VMware AI agent",
        AiResourceType::CephCluster => "Ceph AI agent",
        AiResourceType::DatabaseServer => "Database AI agent",
        AiResourceType::Host => "Host AI agent",
        AiResourceType::OpenStackCloud => "OpenStack AI agent",
        AiResourceType::XcpNgPool => "XCP-ng AI agent",
        AiResourceType::AwsAccount
        | AiResourceType::AzureSubscription
        | AiResourceType::GoogleCloudProject => "Cloud AI agent",
    }
}

/// What happens after a reset, as the feed says it.
fn what_next(place: Place) -> String {
    let account = match place {
        Place::Resource(AiResourceType::AwsAccount) => "AWS account",
        Place::Resource(AiResourceType::AzureSubscription) => "Azure subscription",
        Place::Resource(AiResourceType::GoogleCloudProject) => "Google Cloud project",
        _ => return "It reconnects on its own within a few minutes.".to_string(),
    };
    format!("Its key no longer works, and it stays disconnected until its setup command runs again: Change on the {account}'s AI agent page shows it, with a new key.")
}

/// A place with an agent, connected with a key: the place's id and the agent's.
async fn stored(pool: &PgPool, project: Uuid, place: Place) -> TestResult<(Uuid, Uuid)> {
    let (id, agent) = (Uuid::new_v4(), Uuid::new_v4());
    let agents = match place {
        Place::KubernetesCluster => "KubernetesAiAgent",
        Place::Resource(_) => "ResourceAiAgent",
    };
    let mut rows = Vec::new();
    for (table, id) in [(place.table(), id), (agents, agent)] {
        let described = find_table(table).ok_or(table)?;
        let row = any_record(described, id, project, |column| {
            !column.nullable && column.default_value.is_none()
        });
        rows.push((table, row));
    }
    match place {
        Place::KubernetesCluster => {
            rows[1].1.insert("kubernetesClusterId".into(), json!(id));
        }
        Place::Resource(kind) => {
            if let Some(cloud) = kind.cloud() {
                rows[0].1.insert("provider".into(), json!(cloud));
            }
            rows[1].1.insert("resourceType".into(), json!(kind.name()));
            rows[1].1.insert("resourceId".into(), json!(id));
        }
    }
    rows[1].1.insert("keyHash".into(), json!("sha256:a-key"));
    for (table, row) in &rows {
        store_record(pool, table, row).await?;
    }
    Ok((id, agent))
}

async fn feed_of(pool: &PgPool, feed: FeedTable, record: Uuid) -> TestResult<Vec<Line>> {
    let FeedTable {
        table,
        record_column,
        event_type_column,
    } = feed;
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor", "userId",
                  "{event_type_column}"
           FROM "{table}" WHERE "{record_column}" = $1 ORDER BY "createdAt""#
    )))
    .bind(record)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn a_feed_says_who_reset_the_ai_agent_and_what_comes_next_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Feeds Co").await?;
    let h = build_harness(pool.clone(), project).await?;
    let jane = seed_user(&pool, "jane@example.com", "Jane Doe").await?;
    let jwt = register_user(
        &h.resolver,
        project,
        jane,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let page = user_link(
        &DashboardUrl::new(false, "localhost"),
        &project.to_string(),
        &jane.to_string(),
    );

    let resources = AiResourceType::ALL.into_iter().map(Place::Resource);
    for place in [Place::KubernetesCluster].into_iter().chain(resources) {
        let about = format!("{place:?}");
        let (id, agent) = stored(&pool, project, place).await?;
        let feed = place.feed().ok_or("a feed")?;
        let (path, body, name): (_, Value, _) = match place {
            Place::KubernetesCluster => (
                "/kubernetes-cluster/ai-access/reset-agent",
                json!({ "clusterId": id }),
                "Kubernetes AI agent",
            ),
            Place::Resource(kind) => (
                "/resource-ai-access/reset-agent",
                json!({ "resourceType": kind.name(), "resourceId": id }),
                agent_name(kind),
            ),
        };

        // An API key resets no agent.
        let (status, answer) =
            post_api_key(&h.app, path, Uuid::new_v4(), project, body.clone()).await?;
        assert!(status.is_client_error(), "{about}: {status} {answer}");
        assert!(feed_of(&pool, feed, id).await?.is_empty(), "{about}");

        let (status, answer) = post_user(&h.app, path, &jwt, project, body).await?;
        assert_eq!(status, StatusCode::OK, "{about}: {answer}");
        let next = what_next(place);
        assert_eq!(
            feed_of(&pool, feed, id).await?,
            [(
                format!("\u{1F504} The {name} was reset by **[Jane Doe]({page})**. {next}"),
                Some(format!("**Agent**: {name} ({agent})")),
                "#3b82f6".to_string(),
                Some(jane),
                format!("{}Updated", place.table()),
            )],
            "{about}"
        );
    }
    Ok(())
}
