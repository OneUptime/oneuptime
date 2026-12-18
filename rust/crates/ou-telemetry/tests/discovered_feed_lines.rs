//! The feed line a resource gets when its telemetry adds it (#14885). Ingest writes the row with
//! its own SQL, where no hook runs, so the store writes the line Node's services wrote when
//! ingest made one through them: "🤖 … was created automatically by OneUptime the first time
//! telemetry for it arrived.", with no person named. Over a real PostgreSQL holding the Node
//! release's schema (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_model_hooks::DashboardUrl;
use ou_telemetry::service_resolution::{
    NonServiceResourceKind, NonServiceResourceSpec, PgTelemetryServiceStore, TelemetryServiceStore,
};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DASHBOARD: &str = "https://oneuptime.example.com/dashboard";

fn spec(kind: NonServiceResourceKind, identifier: &str) -> NonServiceResourceSpec<'_> {
    NonServiceResourceSpec {
        kind,
        identifier,
        rum_client_kind: None,
        os_type: None,
        os_version: None,
        host_id: None,
        host_type: None,
        sdk_language: None,
        agent_version: None,
    }
}

/// A resource's feed lines: (event type, line, more, colour, who).
type Line = (String, String, Option<String>, String, Option<String>);

async fn lines(
    pool: &PgPool,
    feed: &str,
    record: &str,
    id: &str,
) -> Result<Vec<Line>, sqlx::Error> {
    let sql = format!(
        "SELECT \"{record}FeedEventType\", \"feedInfoInMarkdown\", \"moreInformationInMarkdown\", \"displayColor\", \"userId\"::text FROM \"{feed}\" WHERE \"{record}Id\" = '{id}' ORDER BY \"postedAt\""
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_all(pool)
        .await
}

/// What Node's line said beside, of a resource of `type_name` telemetry added.
fn automatic(type_name: &str, identifier: Option<(&str, &str)>) -> String {
    let mut more = vec![
        format!("**Created by**: No user. OneUptime created this {type_name} on its own."),
        format!("**How it was created**: A OneUptime agent or OpenTelemetry collector reported data for a {type_name} that did not exist in this project yet, so it was registered automatically so the data had somewhere to land."),
        "**Automatically created from telemetry**: Yes.".to_string(),
    ];
    if let Some((label, value)) = identifier {
        more.push(format!("**{label}**: `{value}`"));
    }
    more.join("\n\n")
}

#[tokio::test]
async fn a_resource_its_telemetry_adds_is_told_on_its_feed_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project,): (String,) = sqlx::query_as(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Telemetry', 'telemetry-1') RETURNING _id::text"#,
    )
    .fetch_one(&pool)
    .await?;
    let store = PgTelemetryServiceStore::new(pool.clone())
        .with_dashboard_url(DashboardUrl::new(true, "oneuptime.example.com"));

    let host = store
        .find_or_create_resource(&project, &spec(NonServiceResourceKind::Host, "web-01"))
        .await?
        .ok_or("the host was not made")?
        .service_id;
    // Found again: no second line.
    store
        .find_or_create_resource(&project, &spec(NonServiceResourceKind::Host, " WEB-01 "))
        .await?;
    assert_eq!(
        lines(&pool, "HostFeed", "host", &host).await?,
        vec![(
            "HostCreated".to_string(),
            format!("🤖 [Host web-01]({DASHBOARD}/{project}/host/{host}) was created automatically by OneUptime the first time telemetry for it arrived."),
            Some(automatic("host", Some(("Host identifier", "web-01")))),
            "#22c55e".to_string(),
            None
        )]
    );

    let cluster = store
        .find_or_create_resource(
            &project,
            &spec(NonServiceResourceKind::KubernetesCluster, "prod"),
        )
        .await?
        .ok_or("the cluster was not made")?
        .service_id;
    let found = lines(
        &pool,
        "KubernetesClusterFeed",
        "kubernetesCluster",
        &cluster,
    )
    .await?;
    assert_eq!(
        found.first().map(|line| (line.0.as_str(), line.1.as_str())),
        Some((
            "KubernetesClusterCreated",
            format!("🤖 [Kubernetes Cluster prod]({DASHBOARD}/{project}/kubernetes/{cluster}) was created automatically by OneUptime the first time telemetry for it arrived.").as_str()
        ))
    );

    let service = store.create_service(&project, "checkout").await?.service_id;
    assert_eq!(
        lines(&pool, "ServiceFeed", "service", &service).await?,
        vec![(
            "ServiceCreated".to_string(),
            format!("🤖 [Service checkout]({DASHBOARD}/{project}/service/{service}) was created automatically by OneUptime the first time telemetry for it arrived."),
            // Described by its name, as ingest describes a service it makes.
            Some(format!("{}\n\n**Description**: checkout", automatic("service", None))),
            "#22c55e".to_string(),
            None
        )]
    );

    // A RUM application has no feed: nothing is written, and its ingest goes on.
    assert!(store
        .find_or_create_resource(
            &project,
            &spec(NonServiceResourceKind::RumApplication, "storefront")
        )
        .await?
        .is_some());
    Ok(())
}
