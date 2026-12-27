//! OneUptime AI names each open group of issues one mistake made, against a real PostgreSQL: the
//! group of three buckets a module made gets the name the model gives, held to its facts, once
//! per facts and language; a name that says one of the stores is dropped; with AI off nothing is
//! asked.

use crate::support::{Harness, TestResult};
use async_trait::async_trait;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_db_pg::DbError;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A model that answers every name call with `answer`, and keeps what it was asked.
#[derive(Debug)]
struct Namer {
    answer: String,
    calls: Mutex<Vec<AiLogRequest>>,
}

impl Namer {
    fn answering(answer: &str) -> Arc<Self> {
        Arc::new(Self {
            answer: answer.to_string(),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<AiLogRequest> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for Namer {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.feature = Some(request.feature.clone());
        self.calls.lock().push(request);
        Ok(AiLogResponse {
            content: self.answer.clone(),
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }

    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        _llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        Ok(None)
    }
}

/// Three buckets the module `static-site` made, each open to everyone; OneUptime AI on when `ai`.
async fn buckets(h: &Harness, ai: bool) -> TestResult {
    h.run(&[
        &format!(
            r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = {ai}
               WHERE "_id" = '{{project}}'"#
        ),
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "provider", "region", "cloudTags")
           SELECT 1, '{project}', name, name, 'AWS S3 Bucket', 'aws', 'eu-west-1', '{"module": "static-site"}'::jsonb
           FROM (VALUES ('example-site-01'), ('example-site-02'), ('example-site-03')) AS stores(name)"#,
        r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status")
           SELECT 1, '{project}', "_id", "name" || '-public-read', 'public-read', 'Anyone on the internet can read it', 'High', 'Open'
           FROM "DataStore" WHERE "projectId" = '{project}'"#,
    ])
    .await
}

/// Groups the project's issues, which asks no model, and has their groups named until `deadline`
/// where that is due: what the two jobs did.
async fn group_until(
    deadline: JobDeadline,
    h: &Harness,
    model: &Arc<Namer>,
) -> TestResult<(String, Option<String>)> {
    let llm = || Arc::clone(model) as Arc<dyn ProjectLlm>;
    let asked = model.calls().len();
    let project = json!({ "projectId": h.project.to_string() });
    let grouped = h.ai_job("DataSecurity:GroupIssues", project, llm());
    let grouped = grouped.await?;
    assert_eq!(model.calls().len(), asked);
    let mut queued = h.take_jobs().await?.into_iter();
    let Some((naming, project)) = queued.find(|(name, _)| name == "DataSecurity:NameIssueGroups")
    else {
        return Ok((grouped, None));
    };
    let named = h.ai_job_until(deadline, &naming, project, llm()).await?;
    Ok((grouped, Some(named)))
}

async fn group(h: &Harness, model: &Arc<Namer>) -> TestResult<(String, Option<String>)> {
    group_until(JobDeadline::none(), h, model).await
}

async fn groups(h: &Harness) -> TestResult<Vec<Value>> {
    h.read(
        r#"SELECT "name", "nameFactsHash", "nameLanguage", "namedAt" IS NOT NULL AS "isNamed", "openIssueCount"
           FROM "DataSecurityIssueGroup" WHERE "projectId" = '{project}'"#,
    )
    .await
}

#[tokio::test]
async fn an_open_group_gets_the_name_the_model_gives_held_to_its_facts_once() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    buckets(&h, true).await?;
    let model = Namer::answering(
        r#"{"name": "the static-site module leaves its buckets open to everyone", "facts": ["F1", "F2"]}"#,
    );
    let (grouped, named) = group(&h, &model).await?;
    assert!(grouped.contains("1 to be named"), "{grouped}");
    let named = named.unwrap_or_default();
    assert!(
        named.ends_with("1 groups named, 0 left for the next run"),
        "{named}"
    );
    let found = groups(&h).await?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0]["name"],
        json!("the static-site module leaves its buckets open to everyone")
    );
    assert_eq!(found[0]["nameFactsHash"].as_str().map(str::len), Some(64));
    assert_eq!(found[0]["nameLanguage"], json!("en"));
    assert_eq!(found[0]["isNamed"], json!(true));

    // What OneUptime AI was asked: the group's facts, never a store's name.
    let calls = model.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].feature, "AI Data Security Issue Group Name");
    assert!(calls[0].use_fast_model);
    assert_eq!(calls[0].max_tokens, Some(300));
    let sent = calls[0]
        .messages
        .iter()
        .map(|message| message.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(sent.contains("40 issues, one cause: ..."), "{sent}");
    assert!(
        sent.contains(
            r#"{"id":"F1","about":"cause","text":"the static-site module; tag module=static-site"}"#
        ),
        "{sent}"
    );
    assert!(
        sent.contains(r#""about":"stores","text":"3 stores, AWS S3 Bucket, in eu-west-1""#),
        "{sent}"
    );
    assert!(!sent.contains("example-site-0"), "{sent}");

    // The same facts are not asked about again, however the issues open and resolve.
    h.run(&[r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved' WHERE "issueKey" = 'example-site-01-public-read'"#])
        .await?;
    let (grouped, named) = group(&h, &model).await?;
    assert!(grouped.contains("0 to be named"), "{grouped}");
    assert_eq!(named, None);
    assert_eq!(model.calls().len(), 1);
    Ok(())
}

/// A slow model may take longer over the names than a run has: the next one asks for those left.
#[tokio::test]
async fn a_run_whose_time_is_up_leaves_the_names_to_the_next_one() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    buckets(&h, true).await?;
    let model = Namer::answering(
        r#"{"name": "the static-site module leaves its buckets open", "facts": ["F1"]}"#,
    );
    let time_is_up = JobDeadline::none();
    time_is_up.end(DeadlineReason::Timeout("time is up".to_string()));
    let (_, named) = group_until(time_is_up, &h, &model).await?;
    let named = named.unwrap_or_default();
    assert!(
        named.ends_with("0 groups named, 1 left for the next run"),
        "{named}"
    );
    assert!(model.calls().is_empty());

    let (_, named) = group(&h, &model).await?;
    assert!(named.is_some_and(|named| named.contains("1 groups named")));
    assert_eq!(model.calls().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_name_that_says_one_of_the_stores_is_dropped() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    buckets(&h, true).await?;
    let model = Namer::answering(
        r#"{"name": "the static-site module, as example-site-01 shows", "facts": ["F1"]}"#,
    );
    group(&h, &model).await?;
    let found = groups(&h).await?;
    // Kept with what it was written from, so it is not asked again; the group goes by its cause.
    assert_eq!(found[0]["name"], Value::Null);
    assert_eq!(found[0]["nameFactsHash"].as_str().map(str::len), Some(64));
    assert_eq!(found[0]["isNamed"], json!(true));
    Ok(())
}

#[tokio::test]
async fn with_oneuptime_ai_off_nothing_is_asked() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    buckets(&h, false).await?;
    let model = Namer::answering(
        r#"{"name": "the static-site module leaves its buckets open", "facts": ["F1"]}"#,
    );
    let (grouped, named) = group(&h, &model).await?;
    assert!(
        grouped.contains("1 open groups") && grouped.contains("0 to be named"),
        "{grouped}"
    );
    assert_eq!(named, None);
    assert!(model.calls().is_empty());
    let found = groups(&h).await?;
    assert_eq!(found[0]["name"], Value::Null);
    assert_eq!(found[0]["isNamed"], json!(false));
    Ok(())
}
