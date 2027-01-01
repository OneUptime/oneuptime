//! What the owners of a store are told of a change that OneUptime AI made to it without asking.

use crate::common::TestResult;
use crate::support::Platform;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_domain_platform::data_security::ai::decision::DecisionReason;
use ou_domain_platform::data_security::ai::plan::{
    without_asking_verdict, Autonomy, ChangeFacts, ChangeSafety, ProposalKind, WorkDecision,
};
use ou_domain_platform::data_security::ai::proposals::{
    propose, PlannedChange, Proposal, ProposalIssue,
};
use ou_domain_platform::data_security::checks::SENSITIVE_DATA_IN_TELEMETRY;
use ou_domain_platform::data_security::kinds::{kind, telemetry_store_key};
use ou_domain_platform::testing::refused_writes::{refuse_updates, PASSES};
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::testing::{run_owed_notices, seed, seed_project};
use ou_workers::ExecutorDeps;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const SUBJECT: &str = "Data Security: OneUptime AI hid sensitive data in Auth Logs";

/// A server, and a project whose service Auth has a store of logs with an open issue: Ada owns
/// the store, and Ben the service.
struct World {
    platform: Platform,
    deps: ExecutorDeps,
    mail: TestMail,
    /// The server's jobs, each with what carries it out.
    jobs: DomainExecutorRegistry,
    project: Uuid,
    service: Uuid,
    store: Uuid,
    finding: Uuid,
    issue: Uuid,
}

impl World {
    async fn start() -> TestResult<Option<Self>> {
        let Some(platform) = Platform::start(None).await? else {
            return Ok(None);
        };
        let project = Uuid::parse_str(platform.project)?;
        let db = platform.state.hooked_service.clone().ok_or("service")?;
        let mail = TestMail::default();
        let deps = ExecutorDeps::new(
            platform.pool.clone(),
            Arc::clone(&db),
            Arc::new(LocalCacheBackend::new(100)),
        )
        .with_env(EnvSource::from_pairs([
            ("HOST", "app.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ]))
        .with_mail_service(mail.service(db));
        let mut jobs = DomainExecutorRegistry::ported_only();
        ou_domain_platform::register_executors(&mut jobs, &deps);

        let pool = &platform.pool;
        sqlx::query(
            r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = $1"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        let service = seed(pool, project, "Service", json!({ "name": "Auth" })).await?;
        let store = json!({
            "name": "Auth Logs",
            "storeKey": telemetry_store_key(&service.to_string(), kind::TELEMETRY_LOGS),
            "kind": kind::TELEMETRY_LOGS,
            "provider": "OneUptime",
            "serviceId": service,
        });
        let store = seed(pool, project, "DataStore", store).await?;
        let finding = json!({
            "dataStoreId": store,
            "dataTypeId": "email-address",
            "dataTypeName": "Email address",
            "location": "body",
        });
        let finding = seed(pool, project, "DataStoreFinding", finding).await?;
        let issue = json!({
            "dataStoreId": store,
            "checkId": SENSITIVE_DATA_IN_TELEMETRY,
            "title": "Email addresses in the logs of Auth",
            "status": "Open",
        });
        let issue = seed(pool, project, "DataSecurityIssue", issue).await?;
        for (name, owns, of, record) in [
            ("ada", "DataStoreOwnerUser", "dataStoreId", store),
            ("ben", "ServiceOwnerUser", "serviceId", service),
        ] {
            let person = json!({ "name": name, "email": format!("{name}@example.com") });
            let person = seed(pool, project, "User", person).await?;
            let owner = json!({ of: record, "userId": person });
            seed(pool, project, owns, owner).await?;
        }
        Ok(Some(Self {
            platform,
            deps,
            mail,
            jobs,
            project,
            service,
            store,
            finding,
            issue,
        }))
    }

    /// Has OneUptime AI hide the store's email addresses, as the project's rules allow.
    async fn hide_the_addresses(&self) -> TestResult {
        let work = WorkDecision {
            autonomy: Autonomy::WithoutAsking,
            from_defaults: false,
            rule_id: None,
            rule_name: Some("Auto".to_string()),
        };
        let verdict = without_asking_verdict(&ChangeFacts {
            work: &work,
            safety: ChangeSafety::MaskOnly,
            meets_default_conditions: true,
            can_run_without_asking: true,
            is_named_by_rule: true,
            require_two_approvals_for_riskier_changes: false,
            changes_without_asking_this_hour: 0,
        });
        let finding = self.finding.to_string();
        let plan = json!({
            "version": 1,
            "kind": kind::TELEMETRY_LOGS,
            "serviceId": self.service.to_string(),
            "serviceName": "Auth",
            "places": [{
                "findingId": finding,
                "dataTypeId": "email-address",
                "location": "body",
                "signal": "log",
            }],
            "rules": [{
                "signal": "log",
                "name": "Hide email addresses in Auth",
                "description": "masks each email address in the body",
                "findingIds": [finding],
                "patternType": "email",
                "scrubAction": "mask",
                "fieldsToScrub": "body",
            }],
        });
        let change = PlannedChange {
            title: "Hide the email addresses in the logs of Auth".to_string(),
            change_markdown: "One rule.".to_string(),
            reason_markdown: "They are personal data.".to_string(),
            proof_markdown: "The store is checked again.".to_string(),
            undo_markdown: "Undo deletes the rule.".to_string(),
            plan,
            plan_key: "scrub:auth".to_string(),
            safety: Some(ChangeSafety::MaskOnly),
            meets_default_conditions: true,
            can_run_without_asking: Some(true),
            is_named_by_rule: true,
        };
        let proposal = Proposal {
            project_id: self.project,
            issue: Some(ProposalIssue {
                id: self.issue,
                risk_score: 80,
            }),
            data_store_id: Some(self.store),
            group_id: None,
            kind: ProposalKind::ScrubTelemetry,
            change: &change,
            work: &work,
            verdict,
            risk_score: Some(80),
            now: Utc::now(),
            code_tasks: None,
            clouds: None,
        };
        let decided = propose(&self.deps, proposal).await?;
        assert_eq!(decided.reason, DecisionReason::AppliedWithoutAsking);
        Ok(())
    }

    /// Has the owners told what they are owed: what failed.
    async fn tell(&self) -> TestResult<Vec<String>> {
        Ok(run_owed_notices(&self.jobs, &self.platform.pool).await?)
    }

    /// What the issue's timeline says of who was told.
    async fn says(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "DataSecurityIssueFeed"
               WHERE "dataSecurityIssueId" = $1 AND "dataSecurityIssueFeedEventType" = 'OwnersNotified'"#,
        )
        .bind(self.issue)
        .fetch_all(&self.platform.pool)
        .await?)
    }
}

#[tokio::test]
async fn an_owner_who_could_not_be_told_of_a_change_made_without_asking_is_told_by_the_next_run(
) -> TestResult {
    let Some(w) = World::start().await? else {
        return Ok(());
    };
    w.hide_the_addresses().await?;

    // Ada's address refuses the email: Ben has his, and the issue does not say yet who was told.
    w.mail.refuse_address("ada@example.com");
    assert_eq!(w.tell().await?.len(), 1);
    let ben = ("ben@example.com".to_string(), SUBJECT.to_string());
    assert_eq!(w.mail.taken(), std::slice::from_ref(&ben));
    assert!(w.says().await?.is_empty());

    w.mail.take_every_address();
    assert!(w.tell().await?.is_empty());
    let ada = ("ada@example.com".to_string(), SUBJECT.to_string());
    assert_eq!(w.mail.taken(), [ben, ada]);
    let emails = w.mail.bodies();
    assert!(
        emails
            .iter()
            .all(|email| email.contains("Hide email addresses in Auth")),
        "{emails:?}"
    );
    assert_eq!(
        w.says().await?,
        ["The 2 owners of the store and its service were emailed about the change OneUptime AI made."]
    );
    assert!(w.tell().await?.is_empty());
    assert_eq!(w.mail.taken().len(), 2);
    Ok(())
}

/// Once no try is left, the timeline says whom the email did not reach.
#[tokio::test]
async fn the_timeline_says_which_owners_could_not_be_emailed_of_a_change() -> TestResult {
    for (refused, says) in [
        (
            vec!["ada@example.com"],
            "1 of the 2 owners of the store and its service was emailed about the change OneUptime AI made. OneUptime could not email the other.",
        ),
        (
            vec!["ada@example.com", "ben@example.com"],
            "OneUptime could not email any of the 2 owners of the store and its service about the change OneUptime AI made.",
        ),
    ] {
        let Some(w) = World::start().await? else {
            return Ok(());
        };
        w.hide_the_addresses().await?;
        for address in &refused {
            w.mail.refuse_address(address);
        }
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "max_attempts" = 1 WHERE "payload" -> 'notice' IS NOT NULL"#,
        )
        .execute(&w.platform.pool)
        .await?;
        w.tell().await?;
        assert_eq!(w.mail.taken().len(), 2 - refused.len());
        assert_eq!(w.says().await?, [says]);
    }
    Ok(())
}

/// The change is made by then, and nothing else knows that it was.
#[tokio::test]
async fn a_change_made_without_asking_is_noted_and_told_once_the_database_takes_it() -> TestResult {
    let Some(w) = World::start().await? else {
        return Ok(());
    };
    let pool = &w.platform.pool;
    let made = r#""status": "AppliedWithoutAsking""#;
    refuse_updates(pool, "DataSecurityAiProposal", made, 2, PASSES).await?;
    w.hide_the_addresses().await?;
    let status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_one(pool)
    .await?;
    assert_eq!(status, "AppliedWithoutAsking");
    assert!(w.tell().await?.is_empty());
    assert_eq!(w.mail.taken().len(), 2);
    Ok(())
}

/// An owner row that an earlier release stored in another project than its store's or service's
/// makes nobody an owner.
#[tokio::test]
async fn an_owner_row_of_another_project_has_nobody_told_of_a_change() -> TestResult {
    let Some(w) = World::start().await? else {
        return Ok(());
    };
    let pool = &w.platform.pool;
    let (elsewhere, people) = seed_project(pool, &["cleo"]).await?;
    let team: Uuid =
        sqlx::query_scalar(r#"SELECT "teamId" FROM "TeamMember" WHERE "projectId" = $1"#)
            .bind(elsewhere)
            .fetch_one(pool)
            .await?;
    for (owners, of, record) in [
        ("DataStoreOwner", "dataStoreId", w.store),
        ("ServiceOwner", "serviceId", w.service),
    ] {
        let person = json!({ of: record, "userId": people[0] });
        seed(pool, elsewhere, &format!("{owners}User"), person).await?;
        let team = json!({ of: record, "teamId": team });
        seed(pool, elsewhere, &format!("{owners}Team"), team).await?;
    }
    w.hide_the_addresses().await?;
    assert!(w.tell().await?.is_empty());
    let mut told: Vec<String> = w.mail.taken().into_iter().map(|(to, _)| to).collect();
    told.sort();
    assert_eq!(told, ["ada@example.com", "ben@example.com"]);
    Ok(())
}

#[tokio::test]
async fn nobody_is_told_of_a_change_that_was_taken_back_in_the_meantime() -> TestResult {
    let Some(w) = World::start().await? else {
        return Ok(());
    };
    w.hide_the_addresses().await?;
    w.mail.refuse(2);
    assert_eq!(w.tell().await?.len(), 1);
    sqlx::query(
        r#"UPDATE "DataSecurityAiProposal" SET "status" = 'Undone' WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .execute(&w.platform.pool)
    .await?;
    assert!(w.tell().await?.is_empty());
    assert!(w.mail.taken().is_empty());
    assert!(w.says().await?.is_empty());
    Ok(())
}
