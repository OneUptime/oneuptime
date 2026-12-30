//! What a service's telemetry says of it beside its name, kept on its row: its version, its
//! environment, its runtime, its language and its cloud (Node's `ServiceService.updateLastSeen`).

use super::key_resources::{as_protobuf, requests, text};
use super::otlp_http_grpc::send_h2_grpc;
use super::service_resolution::{harness, Harness, SERVER_TOKEN};
use axum::body::Body;
use http::{Method, Request, StatusCode};
use ou_telemetry::auth::HEADER_ONEUPTIME_TOKEN;
use ou_telemetry::otlp_grpc::{encode_grpc_frame, spawn_otlp_grpc_server};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Each attribute, what a sender says in it, the column it fills and what is kept.
const SAID: [(&str, &str, &str, &str); 10] = [
    ("service.version", " 1.4.2 ", "serviceVersion", "1.4.2"),
    (
        "deployment.environment.name",
        "prod",
        "deploymentEnvironment",
        "prod",
    ),
    ("service.namespace", "shop", "serviceNamespace", "shop"),
    ("process.runtime.name", "CPython", "runtimeName", "CPython"),
    (
        "process.runtime.version",
        "3.12.1",
        "runtimeVersion",
        "3.12.1",
    ),
    (
        "telemetry.sdk.language",
        "Python",
        "telemetrySdkLanguage",
        "python",
    ),
    ("cloud.provider", "aws", "cloudProvider", "aws"),
    ("cloud.platform", "aws_ec2", "cloudPlatform", "aws_ec2"),
    ("cloud.region", "eu-west-1", "cloudRegion", "eu-west-1"),
    (
        "cloud.account.id",
        "111122223333",
        "cloudAccountId",
        "111122223333",
    ),
];

/// The resource of the service `name`, saying `attributes` too.
pub(super) fn resource(name: &str, attributes: &[(&str, &str)]) -> Value {
    let mut said = vec![text("service.name", name)];
    said.extend(attributes.iter().map(|(key, value)| text(key, value)));
    json!(said)
}

fn all_said() -> Vec<(&'static str, &'static str)> {
    SAID.iter().map(|(key, said, ..)| (*key, *said)).collect()
}

pub(super) async fn post(h: &Harness, path: &str, content_type: &str, body: Vec<u8>) -> TestResult {
    let answer = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(HEADER_ONEUPTIME_TOKEN, SERVER_TOKEN)
                .header("content-type", content_type)
                .body(Body::from(body))?,
        )
        .await?;
    assert_eq!(answer.status(), StatusCode::OK, "{path} {content_type}");
    Ok(())
}

/// One log of a service that says `attributes` of itself.
async fn send_log(h: &Harness, name: &str, attributes: &[(&str, &str)]) -> TestResult {
    let resource = resource(name, attributes);
    let [(path, _, body), ..] = requests(Some(&resource));
    post(h, path, "application/json", serde_json::to_vec(&body)?).await
}

/// What the row of the service `name` says, in the order of [`SAID`], and whether it was seen.
async fn kept(h: &Harness, name: &str) -> TestResult<(Vec<Option<String>>, bool)> {
    let columns: Vec<String> = SAID
        .iter()
        .map(|(_, _, column, _)| format!(r#"s."{column}""#))
        .collect();
    let sql = format!(
        r#"SELECT ARRAY[{}]::text[], s."lastSeenAt" IS NOT NULL FROM "Service" s
           WHERE s."projectId" = $1::uuid AND s.name = $2"#,
        columns.join(", ")
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&h.project_id)
        .bind(name)
        .fetch_one(&h.pool)
        .await?)
}

/// What a row says once all of [`SAID`] is kept, with other values for some columns.
fn all_kept(but: &[(&str, &str)]) -> (Vec<Option<String>>, bool) {
    let kept = SAID.iter().map(|(_, _, column, kept)| {
        let other = but.iter().find(|(changed, _)| changed == column);
        Some(other.map_or(*kept, |(_, value)| value).to_string())
    });
    (kept.collect(), true)
}

/// The first batch of a new service fills its row, whatever the batch holds and however it
/// is sent.
#[tokio::test]
async fn a_new_services_first_batch_says_its_version_environment_runtime_and_cloud() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    for signal in 0..4 {
        for way in ["json", "protobuf", "grpc"] {
            let name = format!("checkout {signal} {way}");
            let resource = resource(&name, &all_said());
            let (path, grpc_path, body) = &requests(Some(&resource))[signal];
            let json = serde_json::to_vec(body)?;
            match way {
                "json" => post(&h, path, "application/json", json).await?,
                "protobuf" => {
                    let body = as_protobuf(path, &json)?;
                    post(&h, path, "application/x-protobuf", body).await?;
                }
                _ => {
                    let (status, headers, trailers, _) = send_h2_grpc(
                        grpc.local_addr,
                        grpc_path,
                        &[(HEADER_ONEUPTIME_TOKEN, SERVER_TOKEN)],
                        encode_grpc_frame(&as_protobuf(path, &json)?, false),
                    )
                    .await?;
                    let answer = trailers.get("grpc-status").or(headers.get("grpc-status"));
                    assert_eq!(status, StatusCode::OK);
                    assert_eq!(answer.map(|status| status.as_bytes()), Some(&b"0"[..]));
                }
            }
            assert_eq!(kept(&h, &name).await?, all_kept(&[]), "{path} {way}");
        }
    }
    Ok(())
}

/// A deploy is seen with its first batch, and what a batch does not say stays as it was.
#[tokio::test]
async fn a_new_version_is_written_at_once_and_what_a_batch_leaves_out_is_kept() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    send_log(&h, "checkout", &all_said()).await?;
    assert_eq!(kept(&h, "checkout").await?, all_kept(&[]));

    send_log(&h, "checkout", &[("service.version", "1.5.0")]).await?;
    let deployed = all_kept(&[("serviceVersion", "1.5.0")]);
    assert_eq!(kept(&h, "checkout").await?, deployed);

    send_log(&h, "checkout", &[]).await?;
    assert_eq!(kept(&h, "checkout").await?, deployed);
    // An environment named the older way counts too.
    send_log(&h, "checkout", &[("deployment.environment", "staging")]).await?;
    let moved = all_kept(&[
        ("serviceVersion", "1.5.0"),
        ("deploymentEnvironment", "staging"),
    ]);
    assert_eq!(kept(&h, "checkout").await?, moved);
    Ok(())
}

/// A value longer than its column is cut, and one Postgres refuses (text cannot hold a NUL
/// character there) does not keep the service from being seen.
#[tokio::test]
async fn a_long_version_is_cut_and_a_refused_one_leaves_the_service_seen() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    send_log(&h, "long", &[("service.version", &"é1".repeat(250))]).await?;
    let (said, seen) = kept(&h, "long").await?;
    assert_eq!(said[0], Some("é1".repeat(50)));
    assert!(seen);

    let refused = [
        ("service.version", "1.4\u{0}.2"),
        ("cloud.region", "eu-west-1"),
    ];
    send_log(&h, "refused", &refused).await?;
    assert_eq!(kept(&h, "refused").await?, (vec![None; SAID.len()], true));
    Ok(())
}

/// Two senders of one service that disagree each write what they say once, not with every
/// batch.
#[tokio::test]
async fn senders_that_disagree_do_not_write_with_every_batch() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let versions = ["1.4.2", "1.5.0"];
    for version in versions {
        send_log(&h, "checkout", &[("service.version", version)]).await?;
        assert_eq!(kept(&h, "checkout").await?.0[0].as_deref(), Some(version));
    }
    sqlx::query(r#"UPDATE "Service" SET "serviceVersion" = 'untouched', "lastSeenAt" = NULL"#)
        .execute(&h.pool)
        .await?;
    for _ in 0..5 {
        for version in versions {
            send_log(&h, "checkout", &[("service.version", version)]).await?;
        }
    }
    let (said, seen) = kept(&h, "checkout").await?;
    assert_eq!((said[0].as_deref(), seen), (Some("untouched"), false));
    Ok(())
}
