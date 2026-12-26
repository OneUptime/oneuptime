//! What a new service is called when another service of its project is shown under its name, and
//! what a request keeps when one of its services can be neither found nor created (#18829).

use super::key_resources::{as_protobuf, text};
use super::otlp_http_grpc::send_h2_grpc;
use super::service_resolution::{
    add_service, filed, harness, logs, post_logs, services, Harness, SERVER_TOKEN,
};
use crate::logged::Logged;
use chrono::Utc;
use futures::future::try_join_all;
use http::StatusCode;
use ou_cache::LocalCacheBackend;
use ou_telemetry::auth::HEADER_ONEUPTIME_TOKEN;
use ou_telemetry::otlp_grpc::{encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS};
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, TelemetryServiceResolver, HOST_ENTITY_TYPE, SERVICE_ENTITY_TYPE,
    UNKNOWN_ENTITY_TYPE,
};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The resource of the service `name`.
fn resource(name: &str) -> Vec<Value> {
    vec![text("service.name", name)]
}

/// A server that remembers no service yet, as after a restart.
fn another_server(h: &Harness) -> TelemetryServiceResolver {
    TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(h.pool.clone())),
        Arc::new(LocalCacheBackend::new(100)),
    )
}

/// The project's services, oldest first: what each is shown as, and its `service.name`.
async fn named(h: &Harness) -> TestResult<Vec<String>> {
    let services = services(&h.pool, &h.project_id).await?;
    Ok(services
        .into_iter()
        .map(|row| format!("{} <- {}", row.1, row.2.unwrap_or_default()))
        .collect())
}

/// A person calls the service `checkout` "checkout-api", and then another calls itself so.
#[tokio::test]
async fn a_name_another_service_is_shown_under_starts_a_service_of_its_own() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let first = add_service(&h.pool, &h.project_id, "checkout-api", Some("checkout"), 5).await?;
    let names = ["checkout-api", "cart", "checkout"];
    let body = logs(&names.map(resource));
    let (status, _, _) = post_logs(&h.app, SERVER_TOKEN, &[], body).await?;
    assert_eq!(status, StatusCode::OK);
    let expected = [
        "checkout-api <- checkout",
        "checkout-api (2) <- checkout-api",
        "cart <- cart",
    ];
    assert_eq!(named(&h).await?, expected);

    // Each batch is its own service's: the first service keeps its telemetry.
    let stored = filed(&h.wal).await?;
    assert_eq!(stored.len(), 3);
    assert_ne!(stored[0].0, first);
    assert_eq!(stored[2].0, first);
    let server = another_server(&h);
    for (name, (service_id, _)) in names.iter().zip(&stored) {
        let found = server.resolve_service(&h.project_id, name).await?;
        assert_eq!(&found.service_id, service_id, "{name}");
    }
    assert_eq!(named(&h).await?, expected);
    Ok(())
}

#[tokio::test]
async fn a_taken_name_starts_a_service_over_grpc_and_for_a_source_that_says_no_more() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);
    for (shown, name) in [("checkout-api", "checkout"), ("edge-proxy", "edge")] {
        add_service(&h.pool, &h.project_id, shown, Some(name), 5).await?;
    }
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    let sent = logs(&[resource("checkout-api"), resource("cart")]);
    let sent = as_protobuf("/otlp/v1/logs", &sent)?;
    let (_, headers, trailers, _) = send_h2_grpc(
        grpc.local_addr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, SERVER_TOKEN)],
        encode_grpc_frame(&sent, false),
    )
    .await?;
    let answer = trailers.get("grpc-status").or(headers.get("grpc-status"));
    assert_eq!(answer.map(|status| status.as_bytes()), Some(&b"0"[..]));
    assert_eq!(filed(&h.wal).await?.len(), 2);

    // The syslog of a device names a service and nothing else.
    let resolver = &h.service.service_resolver;
    resolver
        .telemetry_service_from_name(&h.project_id, "edge-proxy", Utc::now())
        .await?;
    assert_eq!(
        named(&h).await?[2..],
        [
            "checkout-api (2) <- checkout-api",
            "cart <- cart",
            "edge-proxy (2) <- edge-proxy",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_number_behind_a_taken_name_is_the_first_that_is_free_and_fits() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for (shown, name) in [("cart", "cart-v1"), ("cart (2)", "cart-v2")] {
        add_service(&h.pool, &h.project_id, shown, Some(name), 5).await?;
    }
    another_server(&h)
        .resolve_service(&h.project_id, "cart")
        .await?;

    // As long as a name can be, and another service's since a person gave that another
    // `service.name`.
    let longest = "s".repeat(100);
    for _ in 0..2 {
        another_server(&h)
            .resolve_service(&h.project_id, &longest)
            .await?;
        sqlx::query(
            r#"UPDATE "Service" SET "telemetryServiceName" = 'short' WHERE "projectId" = $1::uuid AND name = $2"#,
        )
        .bind(&h.project_id)
        .bind(&longest)
        .execute(&h.pool)
        .await?;
    }
    let cut = format!("{} (2) <- {longest}", "s".repeat(96));
    let first = format!("{longest} <- short");
    assert_eq!(named(&h).await?[2..], ["cart (3) <- cart", &first, &cut]);
    Ok(())
}

#[tokio::test]
async fn servers_that_meet_a_taken_name_at_the_same_moment_make_one_service() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    add_service(&h.pool, &h.project_id, "checkout-api", Some("checkout"), 5).await?;
    let servers: Vec<_> = (0..8).map(|_| another_server(&h)).collect();
    let meet = servers
        .iter()
        .map(|server| server.resolve_service(&h.project_id, "checkout-api"));
    let made: HashSet<String> = try_join_all(meet)
        .await?
        .into_iter()
        .map(|service| service.service_id)
        .collect();
    assert_eq!(made.len(), 1);
    assert_eq!(named(&h).await?[1..], ["checkout-api (2) <- checkout-api"]);
    Ok(())
}

/// White space round a name, a character that PostgreSQL cannot hold, and letters that it
/// lower-cases in another way.
#[tokio::test]
async fn a_service_is_found_again_however_its_name_is_written() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for name in [" checkout ", "ca\0rt", "İstanbul", "ΟΔΟΣ"] {
        let mut found = HashSet::new();
        for _ in 0..2 {
            let server = another_server(&h);
            let service = server.resolve_service(&h.project_id, name).await?;
            found.insert(service.service_id);
        }
        assert_eq!(found.len(), 1, "{name:?}");
    }
    assert_eq!(
        named(&h).await?,
        [
            "checkout <- checkout",
            "cart <- cart",
            "İstanbul <- İstanbul",
            "ΟΔΟΣ <- ΟΔΟΣ",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_service_that_cannot_be_created_takes_nothing_else_of_its_request_with_it() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(
        r#"ALTER TABLE "Service" ADD CONSTRAINT "noSearch" CHECK ("telemetryServiceName" <> 'search')"#,
    )
    .execute(&h.pool)
    .await?;
    let (logged, _guard) = Logged::start();
    // The last names the machine it runs on too.
    let mut on_a_host = resource("search");
    on_a_host.extend([text("host.name", "web-1"), text("os.type", "linux")]);
    let sent = [resource("search"), resource("cart"), on_a_host];
    for _ in 0..2 {
        let (status, _, _) = post_logs(&h.app, SERVER_TOKEN, &[], logs(&sent)).await?;
        assert_eq!(status, StatusCode::OK);
    }
    assert_eq!(named(&h).await?, ["cart <- cart"]);

    let stored = filed(&h.wal).await?;
    let kinds: Vec<&str> = stored.iter().map(|(_, kind)| kind.as_str()).collect();
    let each = [UNKNOWN_ENTITY_TYPE, SERVICE_ENTITY_TYPE, HOST_ENTITY_TYPE];
    assert_eq!(kinds, each.repeat(2));
    assert_eq!(stored[0].0, h.project_id);

    // Which service and why, once and not with every request.
    let said = logged.with("can be neither found nor created");
    assert_eq!(said.len(), 1, "{said:?}");
    for word in [h.project_id.as_str(), "search", "noSearch"] {
        assert!(said[0].contains(word), "{said:?}");
    }
    Ok(())
}

/// It may answer the next time: whoever sent the telemetry keeps it until then.
#[tokio::test]
async fn a_database_that_does_not_answer_has_the_request_sent_again() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.pool.close().await;
    let body = logs(&[resource("cart")]);
    let (status, retry_after, answer) = post_logs(&h.app, SERVER_TOKEN, &[], body).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(retry_after.as_deref(), Some("5"));
    assert_eq!(answer["error"], "service-unresolved");
    assert!(filed(&h.wal).await?.is_empty());
    Ok(())
}
