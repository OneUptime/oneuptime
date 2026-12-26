//! The workflows that wait for a change of a data store, against a real PostgreSQL: each starts
//! once for what OneUptime finds out about the store, and is given what changed. A pass that
//! finds nothing new starts only one that watches when the pass was made.

use crate::discovery::sources;
use crate::evaluation::{bucket, set_posture};
use crate::support::{at, Harness, TestResult};
use chrono::Duration;
use ou_db_pg::WORKFLOWS_OF_CHANGE_JOB;
use ou_domain_platform::data_security::access::UnreadAccess;
use ou_domain_platform::data_security::content_scan::findings::{
    record_failed_scan, ScanOf, FAILED,
};
use ou_domain_platform::data_security::discovery::{
    discover_project, record_cloud_reads, CloudStoreRead,
};
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::kinds::kind;
use ou_workflow::WORKFLOW_RUN_JOB_NAME;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What a workflow without **Fields to watch** is called.
const ANY: &str = "any change";

/// A workflow of the project that starts on `trigger` of a store, for a change of the column
/// `watched`, by which it is called, or for any change.
async fn add_workflow(h: &Harness, trigger: &str, watched: Option<&str>) -> TestResult {
    let id = Uuid::new_v4();
    let name = watched.unwrap_or(ANY);
    let fields: Map<String, Value> = (watched.iter())
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    let arguments = json!({ "listen-on": fields });
    h.run(&[&format!(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
               "isArchived", "triggerId", "triggerArguments")
           VALUES ('{id}', 1, '{{project}}', '{name}', '{id}', true, false,
                   'data-store-{trigger}', '{arguments}')"#
    )])
    .await
}

/// The runs that started since this was asked last, by the name of their workflow, each with the
/// fields it was told had changed. Nothing is left that would start one of them again.
async fn started(h: &Harness) -> TestResult<Vec<(String, Value)>> {
    let mut runs = Vec::new();
    for (job, data) in h.take_jobs().await? {
        assert_ne!(job, WORKFLOWS_OF_CHANGE_JOB, "{data}");
        if job != WORKFLOW_RUN_JOB_NAME {
            continue;
        }
        let id = data["workflowId"].as_str().unwrap_or_default();
        let sql = format!(r#"SELECT "name" FROM "Workflow" WHERE "_id" = '{id}'"#);
        let workflow = h.read(&sql).await?;
        let name = workflow
            .first()
            .and_then(|workflow| workflow["name"].as_str());
        let changed = &data["data"]["data"]["miscData"]["updatedFields"];
        runs.push((name.ok_or("no such workflow")?.to_string(), changed.clone()));
    }
    runs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(runs)
}

fn names(runs: &[(String, Value)]) -> Vec<&str> {
    runs.iter().map(|(name, _)| name.as_str()).collect()
}

#[tokio::test]
async fn a_store_that_became_public_starts_the_workflow_that_watches_its_exposure() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let h = h.with_workflows()?;
    bucket(&h).await?;
    set_posture(&h, r#"{"publicRead": false, "blockPublicAccess": true}"#).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    assert_eq!(started(&h).await?, []);

    add_workflow(&h, "on-update", Some("exposure")).await?;
    add_workflow(&h, "on-update", Some("name")).await?;
    add_workflow(&h, "on-create-or-update", None).await?;
    set_posture(&h, r#"{"publicRead": true, "blockPublicAccess": false}"#).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:15:00Z")).await?;
    let runs = started(&h).await?;
    assert_eq!(names(&runs), [ANY, "exposure"], "{runs:?}");
    for (name, changed) in &runs {
        assert_eq!(changed["exposure"], "Public", "{name}: {changed}");
        // It held card numbers before.
        assert_eq!(changed.get("sensitivity"), None, "{name}: {changed}");
    }

    // Evaluated again, the store is as it was: nothing is written, and none starts.
    let row = r#"SELECT xmin::text AS "written" FROM "DataStore""#;
    let written = h.read(row).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:30:00Z")).await?;
    assert_eq!(started(&h).await?, []);
    assert_eq!(h.read(row).await?, written);
    Ok(())
}

#[tokio::test]
async fn a_store_that_is_gone_from_the_cloud_or_back_starts_the_workflows_that_wait() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let h = h.with_workflows()?;
    sources(&h).await?;
    let sweep = |time: &str| discover_project(&h.deps, h.project, at(time));
    sweep("2026-12-17T08:00:00Z").await?;
    h.take_jobs().await?;
    for watched in [None, Some("isArchived"), Some("lastSeenAt")] {
        add_workflow(&h, "on-update", watched).await?;
    }

    // Two hours later the three stores are found as they were.
    sweep("2026-12-17T10:00:00Z").await?;
    let runs = started(&h).await?;
    assert_eq!(names(&runs), ["lastSeenAt"; 3], "{runs:?}");

    let list = |listed: bool| {
        format!(
            r#"UPDATE "CloudResource" SET "isArchived" = {} WHERE "name" = 'orders'"#,
            !listed
        )
    };
    h.run(&[&list(false)]).await?;
    sweep("2026-12-17T10:15:00Z").await?;
    let gone = started(&h).await?;
    assert_eq!(names(&gone), [ANY, "isArchived"], "{gone:?}");
    h.run(&[&list(true)]).await?;
    sweep("2026-12-17T10:30:00Z").await?;
    let back = started(&h).await?;
    assert_eq!(names(&back), [ANY, "isArchived", "lastSeenAt"], "{back:?}");
    for (runs, is_archived) in [(gone, true), (back, false)] {
        for (name, changed) in runs {
            assert_eq!(changed["isArchived"], is_archived, "{name}: {changed}");
        }
    }

    // Nothing is new a quarter of an hour later.
    sweep("2026-12-17T10:45:00Z").await?;
    assert_eq!(started(&h).await?, []);
    Ok(())
}

#[tokio::test]
async fn a_read_of_the_cloud_starts_the_workflows_that_watch_what_it_changed() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let h = h.with_workflows()?;
    let connection = Uuid::new_v4();
    h.run(&[&format!(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled")
           VALUES ('{connection}', 1, '{{project}}', 'AWS', 'aws', '', true)"#
    )])
    .await?;
    let bucket = |time: &str, tags: Value| CloudStoreRead {
        kind: kind::AWS_S3_BUCKET,
        provider_resource_id: "arn:aws:s3:::invoices".to_string(),
        name: "invoices".to_string(),
        account_number: "111122223333".to_string(),
        region: Some("us-east-1".to_string()),
        tags: tags.as_object().cloned(),
        posture: Map::from_iter([
            ("publicRead".to_string(), json!(false)),
            ("readAt".to_string(), json!(time)),
        ]),
        access: Vec::new(),
        unread_access: UnreadAccess::default(),
        size_in_bytes: Some(5_000_000_000),
        object_count: Some(12),
    };
    let read = async |time: &str, tags: Value| {
        let found = [bucket(time, tags)];
        record_cloud_reads(&h.deps, h.project, connection, "aws", &found, at(time)).await
    };
    read("2026-12-17T08:00:00Z", json!({ "team": "billing" })).await?;
    h.take_jobs().await?;
    for watched in [None, Some("cloudTags"), Some("configurationReadAt")] {
        add_workflow(&h, "on-update", watched).await?;
    }

    read("2026-12-17T20:00:00Z", json!({ "team": "billing" })).await?;
    let runs = started(&h).await?;
    assert_eq!(names(&runs), ["configurationReadAt"], "{runs:?}");

    read("2026-12-18T08:00:00Z", json!({ "team": "finance" })).await?;
    let runs = started(&h).await?;
    assert_eq!(
        names(&runs),
        [ANY, "cloudTags", "configurationReadAt"],
        "{runs:?}"
    );
    for (name, changed) in &runs {
        let team = &changed["cloudTags"]["team"];
        assert_eq!(team, "finance", "{name}: {changed}");
        assert_eq!(changed.get("region"), None, "{name}: {changed}");
    }
    Ok(())
}

#[tokio::test]
async fn a_scan_that_ends_as_the_last_one_did_is_news_only_to_who_watches_its_time() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let h = h.with_workflows()?;
    let store = bucket(&h).await?;
    for watched in [None, Some("contentScanStatus"), Some("nextContentScanAt")] {
        add_workflow(&h, "on-update", watched).await?;
    }
    let ends_in_the_same_way = [
        (
            "2026-12-17T08:00:00Z",
            vec![ANY, "contentScanStatus", "nextContentScanAt"],
        ),
        ("2026-12-18T08:00:00Z", vec!["nextContentScanAt"]),
    ];
    for (time, expected) in ends_in_the_same_way {
        let now = at(time);
        let scan = ScanOf {
            project_id: h.project,
            data_store_id: store,
            started_at: now,
            probe_id: None,
        };
        let (why, next) = (
            "The database closed the connection.",
            now + Duration::hours(24),
        );
        record_failed_scan(&h.deps.service, &h.pool, scan, FAILED, why, Some(next), now).await;
        let runs = started(&h).await?;
        assert_eq!(names(&runs), expected, "{time}: {runs:?}");
    }
    Ok(())
}
