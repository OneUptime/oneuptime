//! What a global Runner warned of is in OneUptime Health's Diagnostic Logs once it checked in
//! (#17503), on a server with Valkey and on one without.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::Utc;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    compose, get, image, master_admin_cookie, mounted, on_a_stack_of_its_own, post_json, Services,
    TestResult, LIMIT,
};

/// A server started with `more` in its environment lists the lines a global Runner sends.
async fn lists_the_lines_of_a_global_runner(more: &[(&str, &str)]) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let mut settings = vec![
        // What the Runner talks to, and what the admin reads.
        ("ENABLED_FEATURES", "base-api,runbook"),
        ("ENCRYPTION_SECRET", "global-runner-lines-0123456789"),
    ];
    settings.extend(more);
    let env = services.env(&settings);
    let pool = services.db.connect().await?;
    let admin = master_admin_cookie(&pool, &env).await?;
    let (runner, key) = (Uuid::new_v4(), Uuid::new_v4().to_string());
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "name", "slug", "key", "isGlobalRunner")
           VALUES ($1, 1, 'Global', $2, $2, TRUE)"#,
    )
    .bind(runner)
    .bind(&key)
    .execute(&pool)
    .await?;
    let files = image()?;
    let server = compose(&env, files.path(), Vec::new()).await?;
    mounted(&server).await?;

    let host = format!("runner-{}", runner.simple());
    let heartbeat = json!({
        "agentId": runner,
        "agentKey": key,
        "hostInfo": { "hostname": host },
        "recentLogLines": { "hostname": host, "lines": [{
            "time": Utc::now().to_rfc3339(),
            "level": "WARN",
            "reference": null,
            "message": "A step could not be isolated",
            "stack": null,
        }] },
    });
    let answer = post_json(&server.router, "/runner-ingest/heartbeat", &heartbeat, &[]).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);

    // The heartbeat is answered before its lines are kept.
    let path = format!("/api/admin/health/logs?part=application&role=runner&replica={host}");
    let asked = Instant::now();
    let application = loop {
        let answer = get(&server.router, &path, &[("cookie", &admin)]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let application = answer.json()?["application"].clone();
        if application["entries"] != json!([]) || asked.elapsed() > LIMIT {
            break application;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let lines: Vec<[&Value; 4]> = application["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|line| ["role", "replica", "level", "message"].map(|key| &line[key]))
        .collect();
    let listed = json!([["runner", host, "WARN", "A step could not be isolated"]]);
    assert_eq!(json!(lines), listed, "{application}");
    let replicas = application["replicas"].as_array();
    let process = json!({ "role": "runner", "replica": host });
    assert!(
        replicas.is_some_and(|replicas| replicas.contains(&process)),
        "{application}"
    );
    Ok(())
}

#[test]
fn a_server_with_valkey_lists_what_a_global_runner_warned_of() -> TestResult {
    on_a_stack_of_its_own(|| lists_the_lines_of_a_global_runner(&[]))
}

#[test]
fn a_server_without_valkey_lists_what_a_global_runner_warned_of() -> TestResult {
    on_a_stack_of_its_own(|| lists_the_lines_of_a_global_runner(&[("VALKEY_HOST", "")]))
}
