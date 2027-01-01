//! `POST /api/telemetry/rules-left-out`, through the router over a PostgreSQL database of the test's
//! own: how many rules of a list are on and not read, for whoever may read the list.

use crate::common::{member_headers, outsider_headers, user_headers, TestResult};
use crate::scrub_rule_helpers::{platform_over, post, thrown, NOT_A_MEMBER};
use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

const LEFT_OUT: &str = "/api/telemetry/rules-left-out";

#[tokio::test]
async fn a_list_says_how_many_of_its_rules_are_on_and_not_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, _store) = platform_over(&pool, None);
    let project = Uuid::new_v4();
    let pipeline = Uuid::new_v4();
    for (sql, id) in [
        (
            r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'P', 'p')"#,
            project,
        ),
        // Two more are on than are read, and one is off.
        (
            r#"INSERT INTO "LogDropFilter" (version, "projectId", name, "filterQuery", action, "isEnabled")
               SELECT 1, $1, 'f', 'x', 'drop', n > 1 FROM generate_series(1, 10003) AS n"#,
            project,
        ),
    ] {
        sqlx::query(sql).bind(id).execute(&pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "LogPipeline" ("_id", version, "projectId", name) VALUES ($2, 1, $1, 'p')"#,
    )
    .bind(project)
    .bind(pipeline)
    .execute(&pool)
    .await?;
    // More text than is read, and settings that take more memory than there is for them.
    for settings in [
        "'{}'::jsonb",
        "jsonb_build_object('a', repeat('a', 9 * 1024 * 1024))",
        "(SELECT jsonb_build_object('a', jsonb_agg('[]'::jsonb)) FROM generate_series(1, 400000))",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "LogPipelineProcessor" (version, "projectId", "logPipelineId", name, "processorType", configuration)
               VALUES (1, $1, $2, 'p', 'AttributeRemapper', {settings})"#
        )))
        .bind(project)
        .bind(pipeline)
        .execute(&pool)
        .await?;
    }

    let project = project.to_string();
    let owner = Uuid::new_v4().to_string();
    let owner = user_headers(&owner, &project);
    for (table, left_out) in [
        ("LogDropFilter", 2),
        ("LogPipeline", 2),
        ("TraceDropFilter", 0),
        ("LogScrubRule", 0),
        ("MetricPipelineRule", 0),
        ("LlmModelPrice", 0),
    ] {
        let answer = post(&router, LEFT_OUT, &owner, json!({ "table": table })).await?;
        let expected = (StatusCode::OK, json!({ "leftOut": left_out }));
        assert_eq!(answer, expected, "{table}");
    }
    assert_eq!(
        post(&router, LEFT_OUT, &owner, json!({ "table": "Monitor" })).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Say which list of rules this is, by the name of its table."
        )
    );

    // For whoever may read the list, and no one else.
    let asked = json!({ "table": "LogDropFilter" });
    let reader = Uuid::new_v4().to_string();
    let reader = member_headers(&reader, &project, "ReadProjectLogDropFilter");
    let (status, _) = post(&router, LEFT_OUT, &reader, asked.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    let other = json!({ "table": "LogPipeline" });
    let (status, _) = post(&router, LEFT_OUT, &reader, other).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let stranger = Uuid::new_v4().to_string();
    let stranger = outsider_headers(&stranger, &project);
    assert_eq!(
        post(&router, LEFT_OUT, &stranger, asked).await?,
        thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER)
    );
    Ok(())
}
