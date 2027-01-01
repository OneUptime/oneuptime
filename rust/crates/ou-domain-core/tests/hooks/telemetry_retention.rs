//! How long a project may keep its telemetry (#18912): the maximum an instance admin gives one
//! project goes before the server's, 0 is no limit, and longer days are refused as they are saved,
//! for the project's default and for each type of telemetry.

use crate::api::{message_of, ok, Api, Res};
use axum::http::StatusCode;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::register_model_hooks;
use ou_domain_core::project_defaults::assert_project_telemetry_retention_within_limit;
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Res<()>;

const MOST: &str = "maxTelemetryRetentionInDays";
const DEFAULT: &str = "defaultTelemetryRetentionInDays";
const BY_TYPE: &str = "telemetryRetentionConfig";

/// A server that keeps telemetry for at most 30 days.
async fn started() -> Res<Option<Api>> {
    let api = Api::start(register_model_hooks).await?;
    if let Some(api) = &api {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
               VALUES ('00000000-0000-0000-0000-000000000000', 1, 30)
               ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 30"#,
        )
        .execute(&api.pool)
        .await?;
    }
    Ok(api)
}

/// What the project has of `column`.
async fn saved(api: &Api, column: &str) -> Res<Value> {
    let project = api.saved("Project", &api.project.to_string()).await?;
    Ok(project[column].clone())
}

/// What the project's owner is told who saves these settings; nothing when they are saved.
async fn refusal(api: &Api, settings: &Value) -> Res<String> {
    let id = api.project.to_string();
    let (status, body) = api.update("project", &id, settings.clone()).await?;
    if status == StatusCode::OK {
        return Ok(String::new());
    }
    assert_eq!(status, StatusCode::BAD_REQUEST, "{settings}: {body}");
    Ok(message_of(&body).replace('\u{a0}', " "))
}

/// An instance admin gives the project this maximum.
async fn given(api: &Api, days: Value) -> TestResult {
    let id = api.project.to_string();
    let settings = json!({ MOST: days });
    ok(api.update_as_master_admin("project", &id, settings).await?);
    assert_eq!(saved(api, MOST).await?, days);
    Ok(())
}

#[tokio::test]
async fn a_project_can_be_exempted_from_the_servers_maximum() -> TestResult {
    let api = or_skip!(started().await?);
    let logs = json!({ "logs": { "default": 90 } });
    let longer = json!({ DEFAULT: 60, BY_TYPE: logs });
    let above = |whose: &str, most: u32| {
        format!("Default Telemetry Retention (Days) (60 days) cannot exceed {whose} maximum telemetry retention of {most} days. Set {most} or fewer days.")
    };
    assert_eq!(refusal(&api, &longer).await?, above("this server's", 30));
    assert_eq!(saved(&api, BY_TYPE).await?, Value::Null);

    given(&api, json!(0)).await?;
    assert_eq!(refusal(&api, &longer).await?, "");
    assert_eq!(saved(&api, DEFAULT).await?, json!(60));
    assert_eq!(saved(&api, BY_TYPE).await?, logs);

    given(&api, json!(45)).await?;
    assert_eq!(refusal(&api, &longer).await?, above("this project's", 45));
    given(&api, Value::Null).await?;
    assert_eq!(refusal(&api, &longer).await?, above("this server's", 30));
    // What was saved before stays as it is.
    assert_eq!(saved(&api, DEFAULT).await?, json!(60));
    Ok(())
}

#[tokio::test]
async fn longer_days_are_refused_for_each_type_of_telemetry() -> TestResult {
    let api = or_skip!(started().await?);
    for (settings, what) in [
        (json!({ "logs": { "default": 90 } }), "Logs retention"),
        (
            json!({ "logs": { "default": 7, "bySeverity": { "Error": 90 } } }),
            "Logs (Error) retention",
        ),
        (
            json!({ "traces": { "byStatus": { "2": 90 } } }),
            "Traces (Error) retention",
        ),
        (json!({ "metrics": { "default": 90 } }), "Metrics retention"),
    ] {
        assert_eq!(
            refusal(&api, &json!({ BY_TYPE: settings })).await?,
            format!("{what} (90 days) cannot exceed this server's maximum telemetry retention of 30 days. Set 30 or fewer days.")
        );
        assert_eq!(saved(&api, BY_TYPE).await?, Value::Null, "{what}");
    }

    // How long session replays may be kept is a list of its own.
    let allowed = json!({ "logs": { "default": 30 }, "sessionReplay": { "default": 90 } });
    let settings = json!({ BY_TYPE: allowed });
    assert_eq!(refusal(&api, &settings).await?, "");
    assert_eq!(saved(&api, BY_TYPE).await?, allowed);
    Ok(())
}

#[tokio::test]
async fn a_default_of_no_days_is_refused() -> TestResult {
    let api = or_skip!(started().await?);
    given(&api, json!(0)).await?;
    let before = saved(&api, DEFAULT).await?;
    for (days, why) in [
        (0, "must be at least 1 day. Leave it empty for 15 days."),
        (3651, "can be at most 3,650 days."),
    ] {
        let why = format!("Default Telemetry Retention (Days) {why}");
        assert_eq!(refusal(&api, &json!({ DEFAULT: days })).await?, why);
    }
    assert_eq!(saved(&api, DEFAULT).await?, before);
    assert_eq!(refusal(&api, &json!({ DEFAULT: 3650 })).await?, "");
    assert_eq!(refusal(&api, &json!({ DEFAULT: null })).await?, "");
    assert_eq!(saved(&api, DEFAULT).await?, json!(15));
    Ok(())
}

#[tokio::test]
async fn without_a_maximum_telemetry_is_kept_for_ten_years_at_most() -> TestResult {
    let api = or_skip!(started().await?);
    given(&api, json!(0)).await?;
    let ten_years = json!({ "metrics": { "default": 3650 } });
    assert_eq!(refusal(&api, &json!({ BY_TYPE: ten_years })).await?, "");
    for (config, what) in [
        (
            json!({ "metrics": { "default": 1_000_000_000 } }),
            "Metrics retention",
        ),
        (
            json!({ "traces": { "default": 7, "byStatus": { "2": 3651 } } }),
            "Traces (Error) retention",
        ),
    ] {
        let why = format!("{what} can be at most 3,650 days.");
        assert_eq!(refusal(&api, &json!({ BY_TYPE: config })).await?, why);
        // Nor does an instance admin save it, whom no project's maximum holds.
        let id = api.project.to_string();
        let (status, body) = api
            .update_as_master_admin("project", &id, json!({ BY_TYPE: config }))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(message_of(&body).replace('\u{a0}', " "), why);
    }
    assert_eq!(saved(&api, BY_TYPE).await?, ten_years);
    Ok(())
}

#[tokio::test]
async fn nothing_is_saved_while_the_servers_maximum_cannot_be_read() -> TestResult {
    let api = or_skip!(started().await?);
    let (id, before) = (api.project.to_string(), saved(&api, DEFAULT).await?);
    sqlx::query(r#"ALTER TABLE "GlobalConfig" RENAME TO "Away""#)
        .execute(&api.pool)
        .await?;
    let settings = json!({ DEFAULT: 7 });
    let (status, body) = api.update("project", &id, settings.clone()).await?;
    assert!(status.is_server_error(), "{status}: {body}");
    assert_eq!(saved(&api, DEFAULT).await?, before);

    sqlx::query(r#"ALTER TABLE "Away" RENAME TO "GlobalConfig""#)
        .execute(&api.pool)
        .await?;
    assert_eq!(refusal(&api, &settings).await?, "");
    assert_eq!(saved(&api, DEFAULT).await?, json!(7));
    Ok(())
}

#[tokio::test]
async fn a_save_of_several_projects_is_held_to_the_maximum_of_each() -> TestResult {
    let api = or_skip!(started().await?);
    let exempt = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "maxTelemetryRetentionInDays")
           VALUES ($1, 'Bolt', 'bolt', 1, 0)"#,
    )
    .bind(exempt)
    .execute(&api.pool)
    .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(api.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let table = find_table("Project").ok_or("no Project table")?;
    let of = async |projects: Map<String, Value>| {
        let columns = Map::from_iter([(DEFAULT.to_string(), json!(60))]);
        let mut update = UpdateBy::new(projects, columns.clone(), InteractionProps::root());
        let update = Some(&mut update);
        assert_project_telemetry_retention_within_limit(&service, table, &columns, update, false)
            .await
    };
    let exempt = Map::from_iter([("_id".to_string(), json!(exempt.to_string()))]);
    assert_eq!(of(exempt).await, Ok(()));
    let both = of(Map::new()).await;
    assert!(matches!(both, Err(DbError::BadData(_))), "{both:?}");
    Ok(())
}
