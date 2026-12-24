//! The keys a cloud streams its metrics and logs with, on a whole server: made, replaced and
//! stopped on the connection's page, and held to by the ingest.

use axum::body::Body;
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    compose, image, master_admin_cookie, mounted, on_a_stack_of_its_own, post_json, request, send,
    Answer, Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("cloud-stream-keys-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("cloud-stream-keys-", "cluster-0123456789");

/// A connection to a cloud account, as the person who looks after it and the cloud reach it.
struct Connection<'a> {
    router: &'a Router,
    id: Uuid,
    person: [(&'a str, &'a str); 4],
}

impl Connection<'_> {
    /// What the server answers the person, who may do it.
    async fn asked(&self, method: Method, path: &str, body: Value) -> TestResult<Answer> {
        let uri = format!("/api/cloud-connection/{}{path}", self.id);
        let asked = request(method, &uri, &self.person)?;
        let asked = asked.map(|_| Body::from(body.to_string()));
        let answer = send(self.router, asked).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {}", answer.body);
        Ok(answer)
    }

    async fn new_key(&self) -> TestResult<String> {
        let made = self.asked(Method::POST, "/stream-key", json!({})).await?;
        let made = made.json()?;
        Ok(made["streamKey"].as_str().ok_or("no key")?.to_string())
    }

    /// How the ingest answers a delivery that comes with `key`.
    async fn answer_to(&self, key: &str) -> TestResult<StatusCode> {
        let headers = [
            ("x-amz-firehose-access-key", key),
            ("x-amz-firehose-request-id", "logs-1"),
        ];
        let delivery = json!({ "requestId": "logs-1", "records": [] });
        let answer = post_json(self.router, "/aws-firehose/v1/logs", &delivery, &headers).await?;
        Ok(answer.status)
    }
}

/// A stream key is refused from the next delivery on when the stream is stopped, and when its
/// connection is paused or deleted. A new key works at once, and beside it the one it replaces
/// (#18682).
#[test]
fn a_stream_key_stops_working_at_once() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((database, _clickhouse)) = fresh_clickhouse_tables(&["LogItemV3"]).await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let id: Uuid = sqlx::query_scalar(
            r#"WITH project AS (
                   INSERT INTO "Project" ("version", "name", "slug")
                   VALUES (1, 'Shop', 'shop-' || $1) RETURNING "_id"
               )
               INSERT INTO "CloudConnection" ("version", "projectId", "name", "provider", "secrets", "isEnabled")
               SELECT 1, "_id", 'Production', 'aws', '{}', true FROM project RETURNING "_id""#,
        )
        .bind(Uuid::new_v4().to_string())
        .fetch_one(&pool)
        .await?;
        let project: Uuid =
            sqlx::query_scalar(r#"SELECT "projectId" FROM "CloudConnection" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(&pool)
                .await?;
        let cookie = master_admin_cookie(&pool, &env).await?;
        let project = project.to_string();
        let connection = Connection {
            router: &server.router,
            id,
            person: [
                ("host", "oneuptime.example.com"),
                ("content-type", "application/json"),
                ("cookie", &cookie),
                ("tenantid", &project),
            ],
        };

        let replaced = connection.new_key().await?;
        assert_eq!(connection.answer_to(&replaced).await?, StatusCode::OK);
        let current = connection.new_key().await?;
        for key in [&current, &replaced] {
            assert_eq!(connection.answer_to(key).await?, StatusCode::OK);
        }
        connection
            .asked(Method::POST, "/stop-streaming", json!({}))
            .await?;
        for key in [&current, &replaced] {
            assert_eq!(connection.answer_to(key).await?, StatusCode::UNAUTHORIZED);
        }

        let key = connection.new_key().await?;
        for (is_on, answered) in [
            (true, StatusCode::OK),
            (false, StatusCode::FORBIDDEN),
            (true, StatusCode::OK),
        ] {
            let change = json!({ "data": { "isEnabled": is_on } });
            connection.asked(Method::PUT, "", change).await?;
            assert_eq!(connection.answer_to(&key).await?, answered, "on: {is_on}");
        }
        connection.asked(Method::DELETE, "", json!({})).await?;
        assert_eq!(connection.answer_to(&key).await?, StatusCode::UNAUTHORIZED);
        Ok(())
    })
}
