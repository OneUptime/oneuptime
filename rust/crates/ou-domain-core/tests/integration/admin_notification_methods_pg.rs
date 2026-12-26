//! What an administrator writes down as somebody else's notification method, on PostgreSQL and
//! through the server's own writes (#17113): what is refused, because it is no address, because
//! the person has it already or because no code can be sent to it, leaves the person's methods as
//! they were.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult, SECRET};
use axum::http::{Method, StatusCode};
use ou_db_pg::{PermissionRefreshRelay, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Each kind of number, with its table and what a project where it is off, as in every new
/// project, says of it.
const NUMBERS: [(&str, &str, &str); 3] = [
    ("SMS", "UserSMS", "SMS is off in this project. "),
    ("Call", "UserCall", "Phone calls are off in this project. "),
    (
        "WhatsApp",
        "UserWhatsApp",
        "WhatsApp is off in this project. ",
    ),
];

/// A project whose records are written as the server writes them, its owner and a member.
async fn start(pool: PgPool) -> TestResult<(Scene, Person, Person)> {
    let records = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let server = Server {
        records: Some((Arc::new(records), PermissionRefreshRelay::new())),
        ..Server::default()
    };
    let scene = Scene::start_on(pool, server).await?;
    let (owners, members) = (
        scene.team("ProjectOwner").await?,
        scene.team("ProjectMember").await?,
    );
    let (owner, _) = scene.person(false, &[owners]).await?;
    let (member, _) = scene.person(false, &[members]).await?;
    Ok((scene, owner, member))
}

/// The member's numbers of a kind: each with whether it is verified.
async fn numbers_in(
    scene: &Scene,
    table: &str,
    member: &Person,
) -> TestResult<Vec<(String, bool)>> {
    let select = format!(
        r#"SELECT "phone", "isVerified" FROM "{table}" WHERE "projectId" = $1 AND "userId" = $2"#
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(select))
        .bind(scene.project)
        .bind(member.id)
        .fetch_all(&scene.pool)
        .await?)
}

fn message_of(answer: &Value) -> &str {
    answer["message"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn a_method_that_is_refused_is_not_added() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (scene, owner, member) = start(pool).await?;
    let uri = format!("/api/user-notification-method-admin/user/{}", member.id);
    for (kind, table, is_off) in NUMBERS {
        for _ in 0..2 {
            let body = json!({ "methodType": kind, "value": "+14155550123" });
            let (status, answer) = scene.ask(&owner, Method::POST, &uri, Some(body)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {answer}");
            assert!(message_of(&answer).starts_with(is_off), "{answer}");
        }
        assert_eq!(numbers_in(&scene, table, &member).await?, [], "{kind}");
    }

    let body = json!({ "methodType": "Email", "value": "nonsense" });
    let (status, answer) = scene.ask(&owner, Method::POST, &uri, Some(body)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        message_of(&answer),
        "Email nonsense is not in valid format."
    );
    let addresses: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "UserEmail" WHERE "userId" = $1"#)
            .bind(member.id)
            .fetch_one(&scene.pool)
            .await?;
    assert_eq!(addresses, 0);
    Ok(())
}

#[tokio::test]
async fn a_method_whose_new_number_is_refused_keeps_the_one_it_has() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (scene, owner, member) = start(pool).await?;
    for (kind, table, is_off) in NUMBERS {
        let method = Uuid::new_v4();
        let insert = format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "userId", "phone",
                   "verificationCode", "isVerified")
               VALUES ($1, 1, $2, $3, '+14155550100', 'used', true)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(insert))
            .bind(method)
            .bind(scene.project)
            .bind(member.id)
            .execute(&scene.pool)
            .await?;
        let uri = format!(
            "/api/user-notification-method-admin/user/{}/{kind}/{method}",
            member.id
        );
        for (value, refused) in [
            ("nope", "Phone is not in valid format: nope"),
            ("+14155550123", is_off),
        ] {
            let body = json!({ "value": value });
            let (status, answer) = scene.ask(&owner, Method::PUT, &uri, Some(body)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {answer}");
            assert!(message_of(&answer).starts_with(refused), "{answer}");
        }
        assert_eq!(
            numbers_in(&scene, table, &member).await?,
            [("+14155550100".to_string(), true)],
            "{kind}"
        );
    }
    Ok(())
}
