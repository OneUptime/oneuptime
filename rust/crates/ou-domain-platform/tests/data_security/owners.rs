//! OneUptime AI's owners for Data Security's stores, against a real PostgreSQL: a sensitive store
//! with no owner gets its owners proposed from the evidence of who owns it when its "Nobody owns
//! this sensitive store" issue opens; the daily run proposes owners for the stores that are new
//! and hands the sensitive ones to the engine; and three stores whose owners rest on one tag get
//! the owner rule that says so proposed. Every proposal waits for a person; with AI off, or no
//! provider, nothing is proposed.

use crate::support::{Harness, TestResult};
use async_trait::async_trait;
use ou_ai::run_queue::PROVIDER_MISSING;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_db_pg::{DbError, InteractionProps};
use ou_domain_platform::data_security::ai::executor::{
    register_executors, JOBS, JOBS_NODE_DID_NOT_HAVE,
};
use ou_domain_platform::data_security::ai::owners::actions::{read_store_owner_changes, Maker};
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_workers::catalog::{find_job_spec, is_run_by_a_domain_crate, DomainExecutorRegistry};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What the model answers about who owns a store, as a provider would: the team the tag names.
const OWNERS_ANSWER: &str = r#"```json
{"owners": ["T1"], "restsOn": ["E1"], "confidence": "high",
 "reason": "The cloud tag names {T1}, and the service's owner {P1} is in it.", "disagreement": ""}
```"#;

/// A model that answers every owners call with [`OWNERS_ANSWER`] and keeps what it was asked;
/// with no provider, one the project cannot use.
#[derive(Debug, Default)]
struct Model {
    calls: Mutex<Vec<AiLogRequest>>,
    has_no_provider: bool,
}

impl Model {
    fn calls(&self) -> Vec<AiLogRequest> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for Model {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.feature = Some(request.feature.clone());
        let content = if request.feature == "AI Data Security Store Owners" {
            OWNERS_ANSWER
        } else {
            "Not asked of this model."
        };
        self.calls.lock().push(request);
        Ok(AiLogResponse {
            content: content.to_string(),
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
        Ok(self.has_no_provider.then_some(PROVIDER_MISSING))
    }
}

/// The people and teams of the project: the team Payments, which may read every store, and Example User,
/// one of its members, who owns the service `api`. the person's id and the service's.
async fn people(h: &Harness) -> TestResult<(Uuid, Uuid)> {
    let (user, payments, api) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
               VALUES ('{user}', 1, 'user@example.com', 'Example User', '{user}', true)"#
        ),
        &format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{payments}', 1, '{{project}}', 'Payments', 'payments')"#
        ),
        &format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{{project}}', '{payments}', '{user}', true)"#
        ),
        &format!(
            r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES (1, '{{project}}', '{payments}', 'ReadDataStore', false, 'All')"#
        ),
        &format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{api}', 1, '{{project}}', 'api', 'api')"#
        ),
        &format!(
            r#"INSERT INTO "ServiceOwnerUser" ("version", "projectId", "userId", "serviceId")
               VALUES (1, '{{project}}', '{user}', '{api}')"#
        ),
    ])
    .await?;
    Ok((user, api))
}

/// A bucket tagged `team=payments`, used by the service `api` and added by Example User; `sensitivity` is
/// a person's override (`None` for none), and `first_seen` when discovery first found it.
async fn bucket(
    h: &Harness,
    name: &str,
    sensitivity: Option<&str>,
    first_seen: &str,
    (user, api): (Uuid, Uuid),
) -> TestResult<Uuid> {
    let store = Uuid::new_v4();
    let sensitivity = sensitivity.map_or_else(|| "NULL".to_string(), |level| format!("'{level}'"));
    h.run(&[
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "environment", "region", "sensitivityOverride", "cloudTags",
                   "firstSeenAt", "createdByActorType", "createdByUserId")
               VALUES ('{store}', 1, '{{project}}', '{name}', 'cloud:aws:{name}', 'AWS S3 Bucket', 'aws',
                   'Object storage', 'Production', 'us-east-1', {sensitivity},
                   '{{"team": "payments", "env": "prod"}}', {first_seen}, 'User', '{user}')"#
        ),
    ])
    .await?;
    used_by(h, store, api).await?;
    Ok(store)
}

/// The service `api` seen using the store in traces - again, when the store had a use before.
/// An evaluation reads the service map, which holds no spans here, and removes the traced uses it
/// no longer sees.
async fn used_by(h: &Harness, store: Uuid, api: Uuid) -> TestResult {
    h.run(&[
        &format!(r#"DELETE FROM "DataStoreAccess" WHERE "dataStoreId" = '{store}'"#),
        &format!(
            r#"INSERT INTO "DataStoreAccess" ("version", "projectId", "dataStoreId", "accessKey", "principal",
                   "principalName", "principalType", "accessLevel", "isSeenInTraces", "lastUsedAt")
               VALUES (1, '{{project}}', '{store}', 'traced:{api}', '{api}', 'api', 'Service', 'Read', true, now())"#
        ),
    ])
    .await
}

/// The jobs of `name` queued so far, what each is about.
fn of<'a>(jobs: &'a [(String, Value)], name: &str) -> Vec<&'a Value> {
    jobs.iter()
        .filter(|(job, _)| job == name)
        .map(|(_, data)| data)
        .collect()
}

/// The issue of the store's "Nobody owns this sensitive store".
async fn no_owner_issue(h: &Harness, store: Uuid) -> TestResult<Uuid> {
    let found = h
        .read(&format!(
            r#"SELECT "_id" FROM "DataSecurityIssue"
               WHERE "checkId" = 'no-owner' AND "dataStoreId" = '{store}' AND "status" = 'Open'"#
        ))
        .await?;
    Ok(Uuid::parse_str(
        found
            .first()
            .and_then(|row| row["_id"].as_str())
            .ok_or("no no-owner issue")?,
    )?)
}

/// OneUptime AI's proposals, oldest first.
async fn proposals(h: &Harness) -> TestResult<Vec<Value>> {
    h.read(
        r#"SELECT "_id", "kind", "work", "safety", "status", "autonomy", "askReason", "title",
                  "dataStoreId", "dataSecurityIssueId", "riskScore", "plan", "planKey",
                  "planFingerprint", "changeMarkdown", "reasonMarkdown", "proofMarkdown"
           FROM "DataSecurityAiProposal" ORDER BY "createdAt", "kind""#,
    )
    .await
}

#[tokio::test]
async fn a_sensitive_store_with_no_owner_gets_owners_proposed_when_its_issue_opens() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let people = people(&h).await?;
    let store = bucket(&h, "invoices", Some("Restricted"), "now()", people).await?;
    evaluate_project(&h.deps, h.project, chrono::Utc::now()).await?;
    used_by(&h, store, people.1).await?;
    let issue = no_owner_issue(&h, store).await?;
    let jobs = h.take_jobs().await?;
    assert!(
        of(&jobs, "DataSecurity:AiEvaluateIssue")
            .iter()
            .any(|job| job["dataSecurityIssueId"] == json!(issue.to_string())),
        "{jobs:?}"
    );

    let model = Arc::new(Model::default());
    let job =
        json!({ "projectId": h.project.to_string(), "dataSecurityIssueId": issue.to_string() });
    let said = h
        .ai_job(
            "DataSecurity:AiEvaluateIssue",
            job.clone(),
            Arc::clone(&model) as Arc<dyn ProjectLlm>,
        )
        .await?;
    assert!(said.contains("Judge Proposed"), "{said}");

    // The proposal waits for a person: Payments, the team the tag names, owns the store.
    let found = proposals(&h).await?;
    assert_eq!(found.len(), 1, "{found:?}");
    let proposal = &found[0];
    let proposal_id = proposal["_id"].as_str().unwrap_or_default().to_string();
    assert_eq!(proposal["kind"], json!("SetStoreOwners"));
    assert_eq!(proposal["work"], json!("Judge"));
    assert_eq!(proposal["safety"], json!("ChangesWhoIsTold"));
    assert_eq!(proposal["status"], json!("Proposed"));
    assert_eq!(proposal["autonomy"], json!("Suggest"));
    assert_eq!(proposal["askReason"], Value::Null);
    assert_eq!(
        proposal["title"],
        json!("Make Payments the owner of invoices")
    );
    assert_eq!(proposal["dataStoreId"], json!(store.to_string()));
    assert_eq!(proposal["dataSecurityIssueId"], json!(issue.to_string()));
    let plan = &proposal["plan"];
    assert_eq!(plan["dataStoreId"], json!(store.to_string()));
    assert_eq!(plan["owners"][0]["name"], json!("Payments"));
    assert_eq!(plan["owners"][0]["ref"], json!("T1"));
    assert_eq!(plan["owners"][0]["canOpenStore"], json!(true));
    assert_eq!(plan["confidence"], json!("High"));
    assert_eq!(plan["restsOn"], json!(["E1"]));
    assert_eq!(plan["isSensitive"], json!(true));
    assert_eq!(
        plan["reason"],
        json!("The cloud tag names Payments, and the service's owner Example User is in it.")
    );
    // The evidence: the tag, the service's owner, and who added the store.
    let sources: Vec<&str> = plan["evidence"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["source"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(sources, vec!["CloudTag", "ServiceOwners", "AddedBy"]);
    assert_eq!(
        plan["ruleFacts"],
        json!([{ "kind": "CloudTag", "key": "team", "value": "payments" }])
    );
    assert!(proposal["planKey"]
        .as_str()
        .unwrap_or_default()
        .starts_with("owners:"));
    assert_eq!(proposal["planFingerprint"].as_str().map(str::len), Some(16));
    assert_eq!(
        proposal["changeMarkdown"],
        json!("- **Payments** (team)\n\nThis owner is added to **invoices**, and told, as any owner is.")
    );
    let reason = proposal["reasonMarkdown"].as_str().unwrap_or_default();
    assert!(
        reason.contains("The cloud tag `team=payments` names **Payments**."),
        "{reason}"
    );
    assert!(
        reason.contains("The service **api** uses this store, and is owned by **Example User**."),
        "{reason}"
    );
    assert!(
        reason.contains("**Example User** added it to OneUptime."),
        "{reason}"
    );
    assert!(proposal["proofMarkdown"]
        .as_str()
        .unwrap_or_default()
        .contains("**Nobody owns this sensitive store** passes"));

    // What OneUptime AI was asked: the team by its name, a person only by a ref, never an address.
    let calls = model.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].feature, "AI Data Security Store Owners");
    assert!(calls[0].use_fast_model);
    assert!(!calls[0].store_content_previews);
    let sent = calls[0]
        .messages
        .iter()
        .map(|message| message.content.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        sent.contains(r#""ref":"T1","kind":"team","name":"Payments""#),
        "{sent}"
    );
    assert!(sent.contains(r#""ref":"P1","kind":"person""#), "{sent}");
    assert!(!sent.contains("user@example.com"), "{sent}");
    assert!(!sent.contains("Example User"), "{sent}");
    // The tag that names the owner goes in the evidence, never in the store's own tags.
    assert!(sent.contains(r#""tags":{"env":"prod"}"#), "{sent}");

    // The record says what Judge did.
    let decisions = h
        .read(&format!(
            r#"SELECT "didAct", "entries" FROM "DataSecurityAiDecision"
               WHERE "dataSecurityIssueId" = '{issue}' ORDER BY "createdAt""#
        ))
        .await?;
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    assert_eq!(decisions[0]["didAct"], json!(true));
    assert!(
        decisions[0]["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| *entry
                == json!({ "work": "Judge", "reason": "Proposed", "kind": "SetStoreOwners",
                           "proposalId": proposal_id })),
        "{decisions:?}"
    );

    // The issue's and the store's timelines say it, the issue's with the proposal it is about.
    let lines = h
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown", "dataSecurityAiProposalId" FROM "DataSecurityIssueFeed"
               WHERE "dataSecurityIssueId" = '{issue}' AND "dataSecurityIssueFeedEventType" = 'AiProposed'"#
        ))
        .await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0]["feedInfoInMarkdown"],
        json!("OneUptime AI proposes: **Make Payments the owner of invoices**. It waits for a person to approve or dismiss it in Data Security > AI.")
    );
    assert_eq!(lines[0]["dataSecurityAiProposalId"], json!(proposal_id));
    let store_lines = h
        .read(&format!(
            r#"SELECT "feedInfoInMarkdown" FROM "DataStoreFeed"
               WHERE "dataStoreId" = '{store}' AND "dataStoreFeedEventType" = 'AiProposed'"#
        ))
        .await?;
    assert_eq!(store_lines.len(), 1, "{store_lines:?}");

    // A few minutes on, the owner rules the proposals share are looked at, once.
    let jobs = h.take_jobs().await?;
    assert_eq!(
        of(&jobs, "DataSecurity:ProposeOwnerRules"),
        vec![&json!({ "projectId": h.project.to_string() })],
        "{jobs:?}"
    );

    // The same owners are never proposed twice for the store.
    h.ai_job(
        "DataSecurity:AiEvaluateIssue",
        job,
        Arc::clone(&model) as Arc<dyn ProjectLlm>,
    )
    .await?;
    assert_eq!(proposals(&h).await?.len(), 1);
    let decisions = h
        .read(&format!(
            r#"SELECT "entries" FROM "DataSecurityAiDecision"
               WHERE "dataSecurityIssueId" = '{issue}' ORDER BY "createdAt" DESC LIMIT 1"#
        ))
        .await?;
    assert!(
        decisions[0]["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| entry["work"] == json!("Judge")
                && entry["reason"] == json!("AlreadyProposed")),
        "{decisions:?}"
    );
    Ok(())
}

/// Somebody picked as an owner who is not in the project is refused: by name when they were in it
/// before, and as "a person" when the project never knew them.
#[tokio::test]
async fn an_owner_picked_for_a_store_is_named_when_the_project_knows_them() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (member, _) = people(&h).await?;
    let outside = Uuid::new_v4();
    h.run(&[&format!(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
           VALUES ('{outside}', 1, 'outside@example.com', 'Outside Person', '{outside}', true)"#
    )])
    .await?;
    let (props, user_id) = (InteractionProps::root(), member.to_string());
    let maker = Maker {
        service: &h.deps.service,
        pool: &h.pool,
        project_id: h.project,
        props: &props,
        user_id: &user_id,
    };
    let picked = |owner: Uuid| {
        let changes = json!({ "owners": [{ "kind": "User", "id": owner.to_string() }] });
        let maker = &maker;
        async move { read_store_owner_changes(maker, &changes).await }
    };
    let refused = |who: &str| {
        Err(DbError::BadData(format!(
            "{who} is no longer a member of this project, so nothing was done. Pick another owner."
        )))
    };

    assert_eq!(picked(member).await?.len(), 1);
    assert_eq!(picked(outside).await, refused("A person this would add"));
    h.run(&[&format!(
        r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = '{member}'"#
    )])
    .await?;
    assert_eq!(picked(member).await, refused("Example User"));
    Ok(())
}

#[tokio::test]
async fn with_no_provider_nothing_is_proposed_and_the_record_says_why() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let people = people(&h).await?;
    let store = bucket(&h, "invoices", Some("Restricted"), "now()", people).await?;
    evaluate_project(&h.deps, h.project, chrono::Utc::now()).await?;
    let issue = no_owner_issue(&h, store).await?;
    let model = Arc::new(Model {
        has_no_provider: true,
        ..Model::default()
    });
    h.ai_job(
        "DataSecurity:AiEvaluateIssue",
        json!({ "projectId": h.project.to_string(), "dataSecurityIssueId": issue.to_string() }),
        Arc::clone(&model) as Arc<dyn ProjectLlm>,
    )
    .await?;
    assert!(proposals(&h).await?.is_empty());
    assert!(model.calls().is_empty());
    let decisions = h
        .read(&format!(
            r#"SELECT "didAct", "entries" FROM "DataSecurityAiDecision" WHERE "dataSecurityIssueId" = '{issue}'"#
        ))
        .await?;
    assert_eq!(decisions[0]["didAct"], json!(false));
    assert!(
        decisions[0]["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| *entry
                == json!({ "work": "Judge", "reason": "NothingToPropose", "kind": "SetStoreOwners",
                           "detail": "no-llm-provider" })),
        "{decisions:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_daily_run_proposes_owners_for_new_stores_and_hands_sensitive_ones_to_the_engine(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let people = people(&h).await?;
    let sensitive = bucket(&h, "invoices", Some("Restricted"), "now()", people).await?;
    let new = bucket(&h, "billing-exports", None, "now()", people).await?;
    let old = bucket(
        &h,
        "archive-2019",
        None,
        "now() - interval '3 days'",
        people,
    )
    .await?;
    let owned = bucket(&h, "owned-exports", None, "now()", people).await?;
    h.run(&[&format!(
        r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId")
           VALUES (1, '{{project}}', '{}', '{owned}')"#,
        people.0
    )])
    .await?;
    evaluate_project(&h.deps, h.project, chrono::Utc::now()).await?;
    let issue = no_owner_issue(&h, sensitive).await?;
    // A second project, with OneUptime AI off, gets nothing.
    let off = Uuid::new_v4();
    h.run(&[&format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ('{off}', 1, 'Off', 'off', false)"#
    )])
    .await?;
    h.take_jobs().await?;
    let model = Arc::new(Model::default());

    // The daily schedule queues one run per project with automatic Data Security AI on.
    h.ai_job(
        "DataSecurity:ProposeStoreOwners",
        json!({}),
        Arc::clone(&model) as Arc<dyn ProjectLlm>,
    )
    .await?;
    let jobs = h.take_jobs().await?;
    assert_eq!(
        of(&jobs, "DataSecurity:ProposeProjectStoreOwners"),
        vec![&json!({ "projectId": h.project.to_string() })],
        "{jobs:?}"
    );

    let said = h
        .ai_job(
            "DataSecurity:ProposeProjectStoreOwners",
            json!({ "projectId": h.project.to_string() }),
            Arc::clone(&model) as Arc<dyn ProjectLlm>,
        )
        .await?;
    assert!(
        said.contains("1 issues handed to OneUptime AI, owners proposed for 1 stores"),
        "{said}"
    );

    // The sensitive store's issue goes to the engine, which proposes for it.
    let jobs = h.take_jobs().await?;
    assert_eq!(
        of(&jobs, "DataSecurity:AiEvaluateIssue"),
        vec![
            &json!({ "projectId": h.project.to_string(), "dataSecurityIssueId": issue.to_string() })
        ],
        "{jobs:?}"
    );
    assert_eq!(
        of(&jobs, "DataSecurity:ProposeOwnerRules").len(),
        1,
        "{jobs:?}"
    );

    // The new store that is not sensitive gets its owners proposed for it alone; the old one and
    // the owned one get none.
    let found = proposals(&h).await?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["dataStoreId"], json!(new.to_string()));
    assert_eq!(found[0]["dataSecurityIssueId"], Value::Null);
    assert_eq!(found[0]["riskScore"], json!(0));
    assert_eq!(found[0]["plan"]["isSensitive"], json!(false));
    assert!(found[0]["proofMarkdown"]
        .as_str()
        .unwrap_or_default()
        .starts_with("The store's Owners page lists them."));
    assert_eq!(
        found[0]["plan"]["ruleFacts"],
        json!([{ "kind": "CloudTag", "key": "team", "value": "payments" },
               { "kind": "NamePrefix", "prefix": "billing-" }])
    );
    let store_lines = h
        .read(
            r#"SELECT "dataStoreId" FROM "DataStoreFeed" WHERE "dataStoreFeedEventType" = 'AiProposed'"#,
        )
        .await?;
    assert_eq!(store_lines, vec![json!({ "dataStoreId": new.to_string() })]);
    assert!(!found
        .iter()
        .any(|proposal| proposal["dataStoreId"] == json!(old.to_string())
            || proposal["dataStoreId"] == json!(owned.to_string())));

    // A second run proposes nothing new.
    h.ai_job(
        "DataSecurity:ProposeProjectStoreOwners",
        json!({ "projectId": h.project.to_string() }),
        Arc::clone(&model) as Arc<dyn ProjectLlm>,
    )
    .await?;
    assert_eq!(proposals(&h).await?.len(), 1);

    // With OneUptime AI off, the run does nothing and writes nothing.
    h.run(&[
        r#"UPDATE "Project" SET "enableAutomaticDataSecurityAi" = false WHERE "_id" = '{project}'"#,
    ])
    .await?;
    let said = h
        .ai_job(
            "DataSecurity:ProposeProjectStoreOwners",
            json!({ "projectId": h.project.to_string() }),
            Arc::clone(&model) as Arc<dyn ProjectLlm>,
        )
        .await?;
    assert!(said.ends_with("ai-off"), "{said}");
    Ok(())
}

#[tokio::test]
async fn three_stores_whose_owners_rest_on_one_tag_get_the_owner_rule_proposed() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let people = people(&h).await?;
    for name in ["ledger", "refunds", "rates"] {
        bucket(&h, name, None, "now()", people).await?;
    }
    // A fourth store with the tag that has an owner already: the rule would match it too.
    let owned = bucket(&h, "payouts", None, "now() - interval '3 days'", people).await?;
    h.run(&[&format!(
        r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId")
           VALUES (1, '{{project}}', '{}', '{owned}')"#,
        people.0
    )])
    .await?;
    let model = Arc::new(Model::default());
    h.ai_job(
        "DataSecurity:ProposeProjectStoreOwners",
        json!({ "projectId": h.project.to_string() }),
        Arc::clone(&model) as Arc<dyn ProjectLlm>,
    )
    .await?;
    assert_eq!(proposals(&h).await?.len(), 3);

    let said = h
        .ai_job(
            "DataSecurity:ProposeOwnerRules",
            json!({ "projectId": h.project.to_string() }),
            Arc::clone(&model) as Arc<dyn ProjectLlm>,
        )
        .await?;
    assert!(said.ends_with("1 owner rules proposed"), "{said}");
    let found = proposals(&h).await?;
    let rules: Vec<&Value> = found
        .iter()
        .filter(|proposal| proposal["kind"] == json!("CreateOwnerRule"))
        .collect();
    assert_eq!(rules.len(), 1, "{found:?}");
    let rule = rules[0];
    assert_eq!(rule["status"], json!("Proposed"));
    assert_eq!(rule["work"], json!("Judge"));
    assert_eq!(rule["safety"], json!("ChangesWhoIsTold"));
    assert_eq!(rule["dataStoreId"], Value::Null);
    assert_eq!(rule["dataSecurityIssueId"], Value::Null);
    assert_eq!(rule["riskScore"], json!(4));
    assert_eq!(
        rule["title"],
        json!("Make Payments the owner of every store tagged team=payments")
    );
    assert_eq!(
        rule["plan"]["ruleName"],
        json!("Payments owns stores tagged team=payments")
    );
    assert_eq!(rule["plan"]["cloudTagPattern"], json!("^team=payments$"));
    assert_eq!(rule["plan"]["preview"]["matchingStores"], json!(4));
    assert_eq!(rule["plan"]["preview"]["alreadyOwned"], json!(1));
    assert_eq!(
        rule["plan"]["dataStoreIds"].as_array().map(Vec::len),
        Some(3)
    );
    let change = rule["changeMarkdown"].as_str().unwrap_or_default();
    assert!(
        change.contains(
            "This rule would set Payments as the owner of 4 stores, 1 of which already has owners."
        ),
        "{change}"
    );

    // The same rule is never proposed twice; one the project has needs none.
    h.ai_job(
        "DataSecurity:ProposeOwnerRules",
        json!({ "projectId": h.project.to_string() }),
        Arc::clone(&model) as Arc<dyn ProjectLlm>,
    )
    .await?;
    assert_eq!(proposals(&h).await?.len(), 4);
    Ok(())
}

/// OneUptime AI's Data Security jobs are jobs a domain crate runs: a registry of `ou-workers`'
/// executors alone neither schedules nor takes them - its Data Security executor marked a
/// project's queued scans done for them - and one with this crate's AI executor runs each.
#[tokio::test]
async fn only_this_crate_runs_oneuptime_ais_data_security_jobs() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let workers_only = DomainExecutorRegistry::all_ported(&h.deps);
    let mut composed = DomainExecutorRegistry::all_ported(&h.deps);
    register_executors(
        &mut composed,
        &h.deps,
        Arc::new(Model::default()) as Arc<dyn ProjectLlm>,
    );
    for job in JOBS {
        let spec = find_job_spec(job, false).ok_or(job)?;
        assert!(is_run_by_a_domain_crate(job), "{job}");
        assert!(!workers_only.runs(spec), "{job}");
        assert!(composed.runs(spec), "{job}");
    }
    for spec in &JOBS_NODE_DID_NOT_HAVE {
        assert!(composed.runs(spec), "{}", spec.name);
    }
    Ok(())
}
