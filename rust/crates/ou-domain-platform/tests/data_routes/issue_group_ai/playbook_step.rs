//! The step `Fix the code with AI` of a security playbook, on a case that Data Security opened
//! (#18117): which pull requests OneUptime AI is asked for, in which repository, what it is told,
//! and what the step says of it on the case's timeline.

use super::{insert_gitlab_repo, start_mock_gitlab, LocalCodeHostTransport, MockGitLabState};
use crate::common::TestResult;
use crate::support::Platform;
use chrono::{Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_domain_platform::security_playbook_ai_fix::{fix_data_security_case, PlaybookAiFixOutcome};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// A project whose OneUptime AI works in two repositories, and a case that Data Security opened.
struct World {
    platform: Platform,
    deps: ExecutorDeps,
    git_server: JoinHandle<()>,
    case: Uuid,
    /// The repository with the Terraform of the project's buckets.
    infra: Uuid,
    /// The repository with the code of the project's services.
    shop: Uuid,
}

impl Drop for World {
    fn drop(&mut self) {
        self.git_server.abort();
    }
}

fn files(paths: &[&str]) -> BTreeMap<String, String> {
    paths
        .iter()
        .map(|path| ((*path).to_string(), "# code\n".to_string()))
        .collect()
}

impl World {
    async fn start(clickhouse: Option<ClickHouseClient>) -> TestResult<Option<Self>> {
        let (git_url, git_server) = start_mock_gitlab(Arc::new(MockGitLabState {
            repos: HashMap::from([
                (
                    "11".to_string(),
                    files(&[
                        "terraform/static-site.tf",
                        "terraform/acme-invoices-prod.tf",
                    ]),
                ),
                (
                    "12".to_string(),
                    files(&["services/checkout/src/handlers/signup.ts"]),
                ),
            ]),
            ..MockGitLabState::default()
        }))
        .await?;
        let transport = Arc::new(LocalCodeHostTransport::default());
        let Some(platform) =
            Platform::start_full(clickhouse.clone(), None, Some(transport), None).await?
        else {
            git_server.abort();
            return Ok(None);
        };
        let infra = insert_gitlab_repo(&platform, &git_url, "infra", "11").await?;
        let shop = insert_gitlab_repo(&platform, &git_url, "shop", "12").await?;
        let (case, status, priority) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        platform
            .run(&[
                r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
                &format!(
                    r#"INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "isGlobalLlm", "version")
                       VALUES (gen_random_uuid(), NULL, 'OneUptime AI', 'global-llm-{case}', 'OpenAI', true, 1)"#
                ),
                &format!(
                    r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "isProjectDefault", "version")
                       VALUES (gen_random_uuid(), '{{project}}', 'build-box', 'build-box-{case}', 'runner-key', now(), true, 1)"#
                ),
                &format!(
                    r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "isNewStatus")
                       VALUES ('{status}', 1, '{{project}}', 'New', 'new-{status}', '#ef4444', 1, true)"#
                ),
                &format!(
                    r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order", "isHighPriority")
                       VALUES ('{priority}', 1, '{{project}}', 'High', 'high-{priority}', '#ea580c', 2, true)"#
                ),
                &format!(
                    r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId")
                       VALUES ('{case}', 1, '{{project}}', 'Data of the shop is exposed', '{status}', '{priority}')"#
                ),
            ])
            .await?;
        let service = platform
            .state
            .hooked_service
            .clone()
            .ok_or("the platform has no service")?;
        let mut deps = ExecutorDeps::new(
            platform.pool.clone(),
            service,
            Arc::new(LocalCacheBackend::new(64)),
        );
        if let Some(clickhouse) = clickhouse {
            deps = deps.with_clickhouse(clickhouse);
        }
        Ok(Some(Self {
            platform,
            deps,
            git_server,
            case,
            infra,
            shop,
        }))
    }

    /// Runs the step on the case, as a case of `source`.
    async fn step_of(&self, source: &str) -> TestResult<Option<PlaybookAiFixOutcome>> {
        let code_tasks = self.platform.state.code_tasks.clone();
        Ok(fix_data_security_case(
            &self.deps,
            code_tasks.as_deref(),
            Uuid::parse_str(self.platform.project)?,
            self.case,
            source,
        )
        .await?)
    }

    /// Whether the step asked for a pull request, its summary and its details.
    async fn step(&self) -> TestResult<(bool, String, String)> {
        let outcome = self
            .step_of("Data Security")
            .await?
            .ok_or("the step left a Data Security case to the exceptions")?;
        Ok((
            outcome.is_succeeded,
            outcome.summary.as_str().to_string(),
            outcome
                .details
                .map(|details| details.as_str().to_string())
                .unwrap_or_default(),
        ))
    }

    /// A group of issues that the module `module` caused, its code found as `code` says.
    async fn group(&self, module: &str, code: Option<Value>) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut facts = json!({
            "cause": "Tags",
            "checkId": "public-read",
            "tag": ["module", module],
            "tagRole": "Module",
            "tags": [["module", module]],
            "provider": "aws",
            "storeKind": "AWS S3 Bucket",
        });
        if let Some(code) = code {
            facts["code"] = code;
        }
        self.platform
            .run(&[&format!(
                r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey", "checkId",
                       "cause", "facts", "issueCount", "openIssueCount")
                   VALUES ('{id}', 1, '{{project}}', 'public-read|aws|tag:module={module}', 'public-read',
                       'Tags', '{facts}'::jsonb, 2, 2)"#
            )])
            .await?;
        Ok(id)
    }

    /// The code of the module `module`, as the grouping of issues keeps what it found.
    fn terraform_of(&self, module: &str) -> Value {
        json!({
            "repositoryId": self.infra.to_string(),
            "repositoryName": "acme/infra",
            "paths": [format!("terraform/{module}.tf")],
            "codeKind": "Terraform",
            "reason": "has-named-file",
        })
    }

    /// A bucket named `name` that anyone can read, with the tags `tags`, and its open issue (see
    /// [`Self::issue`]).
    async fn bucket(
        &self,
        name: &str,
        tags: &Value,
        group: Option<Uuid>,
        is_in_case: bool,
    ) -> TestResult<Uuid> {
        let store = Uuid::new_v4();
        self.platform
            .run(&[
                &format!(
                    r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                           "provider", "region", "cloudTags", "posture")
                       VALUES ('{store}', 1, '{{project}}', '{name}', 'cloud:aws:{name}', 'AWS S3 Bucket',
                           'aws', 'eu-west-1', '{tags}'::jsonb, '{{"publicRead": true}}'::jsonb)"#
                ),
                &format!(
                    r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                           "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt")
                       VALUES (1, '{{project}}', '{store}', 'cards', 'credit-card-number', 'invoices.csv',
                           'High', 5, now())"#
                ),
            ])
            .await?;
        let title = "Anyone on the internet can read it";
        self.issue(store, "public-read", title, group, is_in_case)
            .await
    }

    /// The service `name` and the store of its logs, in whose bodies Data Security found data of
    /// the types `found`, each its id and its name: in the logs `samples`.
    async fn service(
        &self,
        name: &str,
        found: &[(&str, &str)],
        samples: &Value,
    ) -> TestResult<(Uuid, Uuid)> {
        let (service, store) = (Uuid::new_v4(), Uuid::new_v4());
        self.platform
            .run(&[
                &format!(
                    r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                       VALUES ('{service}', 1, '{{project}}', '{name}', '{name}')"#
                ),
                &format!(
                    r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
                       VALUES ('{store}', 1, '{{project}}', '{name} logs', 'logs:{service}', 'Logs', '{service}')"#
                ),
            ])
            .await?;
        for (id, type_name) in found {
            self.platform
                .run(&[&format!(
                    r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                           "dataTypeId", "dataTypeName", "location", "confidence", "matchCount", "isSuppressed",
                           "isScrubbed", "lastSeenAt", "sampleRecords")
                       VALUES (1, '{{project}}', '{store}', '{id}', '{id}', '{type_name}', 'body', 'High', 10,
                           false, false, now(), '{samples}'::jsonb)"#
                )])
                .await?;
        }
        Ok((service, store))
    }

    /// An open issue of the check `check` on `store`: of the group `group`, when it is in one, and
    /// the case's, when `is_in_case`.
    async fn issue(
        &self,
        store: Uuid,
        check: &str,
        title: &str,
        group: Option<Uuid>,
        is_in_case: bool,
    ) -> TestResult<Uuid> {
        let issue = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey",
                   "checkId", "title", "severity", "riskScore", "status", "securityCaseId",
                   "dataSecurityIssueGroupId")
               VALUES ($1, 1, $2::uuid, $3, $4, $5, $6, 'Critical', 95, 'Open', $7, $8)"#,
        )
        .bind(issue)
        .bind(self.platform.project)
        .bind(store)
        .bind(issue.to_string())
        .bind(check)
        .bind(title)
        .bind(is_in_case.then_some(self.case))
        .bind(group)
        .execute(&self.platform.pool)
        .await?;
        Ok(issue)
    }

    /// What OneUptime AI was asked for, the oldest first.
    async fn tasks(&self) -> TestResult<Vec<Value>> {
        self.platform
            .read(
                r#"SELECT "_id", "codeFixTaskType", "codeRepositoryId", "triggeredBySecurityCaseId",
                          "triggeredByDataSecurityIssueId", "taskContext"
                   FROM "AIRun" WHERE "projectId" = '{project}' ORDER BY "createdAt""#,
            )
            .await
    }

    /// The one task OneUptime AI was asked for.
    async fn only_task(&self) -> TestResult<Value> {
        let mut tasks = self.tasks().await?;
        assert_eq!(tasks.len(), 1, "{tasks:?}");
        Ok(tasks.remove(0))
    }

    /// The pull request of `task` is written and waits for a review.
    async fn opens_pull_request(&self, task: &Value) -> TestResult {
        let task = task["_id"].as_str().unwrap_or_default();
        self.platform
            .run(&[
                &format!(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = '{task}'"#),
                &format!(
                    r#"INSERT INTO "AIAgentTaskPullRequest" ("version", "projectId", "title", "aiRunId",
                           "pullRequestUrl", "pullRequestNumber")
                       VALUES (1, '{{project}}', 'Stop it', '{task}', 'https://git.example.com/acme/infra/7', 7)"#
                ),
            ])
            .await
    }

    /// The issues whose timeline says that OneUptime AI was asked to fix them, sorted.
    async fn issues_told(&self) -> TestResult<Vec<String>> {
        let mut told: Vec<String> = self
            .platform
            .read(
                r#"SELECT "dataSecurityIssueId" AS "issue" FROM "DataSecurityIssueFeed"
                   WHERE "projectId" = '{project}'
                     AND "dataSecurityIssueFeedEventType" = 'AiFixRequested'"#,
            )
            .await?
            .iter()
            .map(|row| row["issue"].as_str().unwrap_or_default().to_string())
            .collect();
        told.sort_unstable();
        Ok(told)
    }

    /// The task each of `issues` says it is fixed by, in their order.
    async fn task_kept_on(&self, issues: &[Uuid]) -> TestResult<Vec<Value>> {
        let mut kept = Vec::with_capacity(issues.len());
        for issue in issues {
            let rows = self
                .platform
                .read(&format!(
                    r#"SELECT "codeFixTaskId" AS "task" FROM "DataSecurityIssue" WHERE "_id" = '{issue}'"#
                ))
                .await?;
            kept.push(rows[0]["task"].clone());
        }
        Ok(kept)
    }
}

fn sorted(ids: &[Uuid]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn a_groups_cause_is_fixed_once_in_the_repository_the_group_names() -> TestResult {
    let Some(world) = World::start(None).await? else {
        return Ok(());
    };
    let group = world
        .group("static-site", Some(world.terraform_of("static-site")))
        .await?;
    let as_code = json!({ "terraform": "true", "module": "static-site" });
    let by_hand = json!({ "module": "static-site" });
    let of_the_case = world
        .bucket("assets-eu", &as_code, Some(group), true)
        .await?;
    // The same mistake made it, and another case has it.
    let of_another = world
        .bucket("assets-us", &as_code, Some(group), false)
        .await?;
    world
        .bucket("assets-by-hand", &by_hand, Some(group), true)
        .await?;

    let (is_asked, summary, details) = world.step().await?;
    assert!(is_asked, "{summary} {details}");
    assert_eq!(
        summary,
        "Asked OneUptime AI to fix the case's Data Security issues in code: one pull request that fixes the cause once, in the code that declares it: the static-site module. Each pull request shows on its issue's page and in Code."
    );
    assert_eq!(
        details,
        "Waiting for a person:\n- assets-by-hand: made in the console, so there is no code to fix. Fix it from here on its issue: a change through its cloud connection always asks a person."
    );

    // One request for all that the module declares, in the repository its code was found in.
    let task = world.only_task().await?;
    assert_eq!(task["codeFixTaskType"], "FixInfrastructureCode", "{task}");
    assert_eq!(task["codeRepositoryId"], json!(world.infra), "{task}");
    assert_eq!(task["triggeredBySecurityCaseId"], json!(world.case));
    let fix = &task["taskContext"]["infrastructureFix"];
    assert_eq!(fix["paths"], json!(["terraform/static-site.tf"]), "{fix}");
    assert_eq!(fix["storeCount"], json!(2), "{fix}");
    let request = fix["request"].as_str().unwrap_or_default();
    for told in [
        "they share one cause: the static-site module",
        "terraform/static-site.tf",
        "Anyone on the internet can read it",
        "assets-eu",
        "assets-us",
    ] {
        assert!(request.contains(told), "{told}: {request}");
    }

    // Both say so on their timelines, and the group keeps the task.
    assert_eq!(
        world.issues_told().await?,
        sorted(&[of_the_case, of_another])
    );
    let kept = world
        .platform
        .read(&format!(
            r#"SELECT "codeTaskId" AS "task" FROM "DataSecurityIssueGroup" WHERE "_id" = '{group}'"#
        ))
        .await?;
    assert_eq!(kept[0]["task"], task["_id"]);

    // While it is written, and once it waits for a review, no other one is asked for.
    let on_its_way = "in the code that declares it: the static-site module (already on its way).";
    let (is_asked, summary, _) = world.step().await?;
    assert!(is_asked && summary.contains(on_its_way), "{summary}");
    world.opens_pull_request(&task).await?;
    let (is_asked, summary, _) = world.step().await?;
    assert!(is_asked && summary.contains(on_its_way), "{summary}");
    world.only_task().await?;
    Ok(())
}

#[tokio::test]
async fn a_store_in_no_group_is_fixed_in_the_repository_that_declares_it() -> TestResult {
    let Some(world) = World::start(None).await? else {
        return Ok(());
    };
    let issue = world
        .bucket(
            "acme-invoices-prod",
            &json!({ "terraform": "true" }),
            None,
            true,
        )
        .await?;

    let (is_asked, summary, details) = world.step().await?;
    assert!(is_asked, "{summary} {details}");
    assert_eq!(
        summary,
        "Asked OneUptime AI to fix the case's Data Security issues in code: one pull request that fixes acme-invoices-prod, in the Terraform code in acme/infra (terraform/acme-invoices-prod.tf). Each pull request shows on its issue's page and in Code."
    );
    assert_eq!(details, "");

    let task = world.only_task().await?;
    assert_eq!(task["codeRepositoryId"], json!(world.infra), "{task}");
    assert_eq!(task["triggeredBySecurityCaseId"], json!(world.case));
    assert_eq!(task["triggeredByDataSecurityIssueId"], json!(issue));
    let request = task["taskContext"]["request"]["message"]
        .as_str()
        .unwrap_or_default();
    for told in [
        "Fix this data security issue in the infrastructure code",
        "Anyone on the internet can read it",
        "AWS S3 Bucket",
        "put-public-access-block --bucket acme-invoices-prod",
    ] {
        assert!(request.contains(told), "{told}: {request}");
    }
    assert_eq!(
        world.task_kept_on(&[issue]).await?,
        vec![task["_id"].clone()]
    );
    assert_eq!(world.issues_told().await?, sorted(&[issue]));

    let on_its_way = "one pull request that fixes acme-invoices-prod (already on its way).";
    let (is_asked, summary, _) = world.step().await?;
    assert!(is_asked && summary.contains(on_its_way), "{summary}");
    world.opens_pull_request(&task).await?;
    let (is_asked, summary, _) = world.step().await?;
    assert!(is_asked && summary.contains(on_its_way), "{summary}");
    world.only_task().await?;
    Ok(())
}

#[tokio::test]
async fn a_services_leaks_get_one_pull_request_for_all_its_issues() -> TestResult {
    let Some((_clickhouse_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(world) = World::start(Some(clickhouse.clone())).await? else {
        return Ok(());
    };
    let written_at = Utc::now() - Duration::minutes(5);
    let log = Uuid::now_v7();
    let (service, store) = world
        .service(
            "checkout-api",
            &[
                ("email-address", "Email address"),
                ("stripe-secret-key", "Stripe secret key"),
            ],
            &json!([{
                "time": written_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                "logId": log,
            }]),
        )
        .await?;
    let row = json!({
        "projectId": world.platform.project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(written_at),
        "timeUnixNano": written_at.timestamp_nanos_opt().unwrap_or_default(),
        "severityText": "INFO",
        "severityNumber": 9,
        "attributes": {
            "code.filepath": "src/handlers/signup.ts",
            "code.lineno": "47",
            "code.function": "handleSignup",
        },
        "body": "User ada@example.com signed up",
        "retentionDate": format_clickhouse_datetime(written_at + Duration::days(15)),
        "_id": log,
        "createdAt": format_clickhouse_datetime(written_at),
    });
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", format!("{row}\n").as_bytes())
        .await?;
    let personal_data = "sensitive-data-in-telemetry";
    let secrets = "secrets-in-telemetry";
    let of_the_case = world
        .issue(
            store,
            personal_data,
            "Personal data in the logs",
            None,
            true,
        )
        .await?;
    // Another case has it, or none.
    let other = world
        .issue(store, secrets, "Secrets in the logs", None, false)
        .await?;
    let all = [of_the_case, other];

    let (is_asked, summary, details) = world.step().await?;
    assert!(is_asked, "{summary} {details}");
    assert_eq!(
        summary,
        "Asked OneUptime AI to fix the case's Data Security issues in code: one pull request that stops checkout-api writing sensitive data to its telemetry, in shop. Each pull request shows on its issue's page and in Code."
    );
    assert_eq!(details, "");

    let task = world.only_task().await?;
    assert_eq!(task["codeFixTaskType"], "FixSensitiveDataInTelemetry");
    assert_eq!(task["codeRepositoryId"], json!(world.shop), "{task}");
    assert_eq!(task["triggeredBySecurityCaseId"], json!(world.case));
    let request = task["taskContext"]["telemetryLeakFix"]["request"]
        .as_str()
        .unwrap_or_default();
    for told in [
        "Stop the service \"checkout-api\" writing sensitive data to its telemetry",
        "services/checkout/src/handlers/signup.ts",
        "Email address",
        "Stripe secret key",
    ] {
        assert!(request.contains(told), "{told}: {request}");
    }
    assert!(!request.contains("ada@example.com"), "{request}");
    let one = task["_id"].clone();
    assert_eq!(world.task_kept_on(&all).await?, vec![one.clone(), one]);
    assert_eq!(world.issues_told().await?, sorted(&all));

    // Once the case has both, the one that fixes them is told of once.
    let case = world.case;
    world
        .platform
        .run(&[&format!(
            r#"UPDATE "DataSecurityIssue" SET "securityCaseId" = '{case}' WHERE "_id" = '{other}'"#
        )])
        .await?;
    world.opens_pull_request(&task).await?;
    let (is_asked, summary, details) = world.step().await?;
    assert!(is_asked, "{summary} {details}");
    assert_eq!(
        summary,
        "Asked OneUptime AI to fix the case's Data Security issues in code: one pull request that stops checkout-api writing sensitive data to its telemetry, in shop (already on its way). Each pull request shows on its issue's page and in Code."
    );
    assert_eq!(details, "");
    world.only_task().await?;
    Ok(())
}

#[tokio::test]
async fn what_no_pull_request_can_be_asked_for_is_said_and_why() -> TestResult {
    let Some(world) = World::start(None).await? else {
        return Ok(());
    };
    // Another source's case is left to the exceptions its requests threw.
    assert!(world.step_of("DetectionRule").await?.is_none());
    let (is_asked, summary, details) = world.step().await?;
    assert_eq!(
        (is_asked, summary.as_str(), details.as_str()),
        (
            false,
            "The case's Data Security issues are closed, so there is no code to fix.",
            ""
        )
    );

    let as_code = json!({ "terraform": "true", "module": "static-site" });
    let gone = world
        .group("gone", Some(world.terraform_of("gone")))
        .await?;
    let not_found = world.group("static-site", None).await?;
    world
        .bucket("of-a-group-gone", &as_code, Some(gone), true)
        .await?;
    world
        .bucket("assets-eu", &as_code, Some(not_found), true)
        .await?;
    world.bucket("made-by-hand", &json!({}), None, true).await?;
    world
        .bucket("deleted-in-the-cloud", &as_code, None, true)
        .await?;
    // A service that stopped, and one whose name and logs name neither repository.
    let personal_data = "sensitive-data-in-telemetry";
    let (_, stopped) = world.service("mailer", &[], &json!([])).await?;
    let (_, unknown) = world
        .service("billing", &[("email-address", "Email address")], &json!([]))
        .await?;
    for store in [stopped, unknown] {
        world
            .issue(
                store,
                personal_data,
                "Personal data in the logs",
                None,
                true,
            )
            .await?;
    }
    world
        .platform
        .run(&[
            &format!(
                r#"UPDATE "DataSecurityIssueGroup" SET "deletedAt" = now() WHERE "_id" = '{gone}'"#
            ),
            r#"UPDATE "DataStore" SET "isArchived" = true WHERE "name" = 'deleted-in-the-cloud'"#,
        ])
        .await?;
    let (is_asked, summary, details) = world.step().await?;
    assert!(!is_asked, "{summary}");
    assert_eq!(
        summary,
        "No pull request was asked for the case's Data Security issues."
    );
    let project = world.platform.project;
    let details_expected = [
        "Not asked for:",
        "- the cause of the case's issue: This group of issues could not be found. Its issues may have resolved, or no longer share a cause.",
        &format!("- the static-site module: OneUptime could not find the code that declares the case's store. Fix the cause from [the Issues list](http://localhost/dashboard/{project}/data-security/issues), where you pick the repository."),
        "- deleted-in-the-cloud: the store is gone from its source, so there is no code to fix.",
        "- mailer logs: This service writes no sensitive data to its telemetry that OneUptime still sees, so there is nothing to fix in its code.",
        "- billing: OneUptime could not tell which repository holds the code that writes its telemetry. Ask for the fix from its issue, where you pick the repository.",
        "",
        "Waiting for a person:",
        "- made-by-hand: made in the console, so there is no code to fix. Fix it from here on its issue: a change through its cloud connection always asks a person.",
    ]
    .join("\n");
    assert_eq!(details, details_expected);

    // What keeps OneUptime AI from working is said for each, with where to change it.
    world
        .bucket("acme-invoices-prod", &as_code, None, true)
        .await?;
    world
        .platform
        .run(&[r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = '{project}'"#])
        .await?;
    let (is_asked, _, details) = world.step().await?;
    assert!(!is_asked, "{details}");
    assert!(
        details.contains("- acme-invoices-prod: AI features are disabled for this project."),
        "{details}"
    );
    // No repository holds the code.
    world
        .platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
            r#"UPDATE "CodeRepository" SET "deletedAt" = now() WHERE "projectId" = '{project}'"#,
        ])
        .await?;
    let (is_asked, _, details) = world.step().await?;
    assert!(!is_asked, "{details}");
    assert!(
        details.contains("- acme-invoices-prod: no repository OneUptime AI can work in holds the code that declares it. Ask for the fix from its issue, where you pick the repository."),
        "{details}"
    );
    assert!(world.tasks().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_case_with_many_causes_says_how_many_issues_are_left() -> TestResult {
    let Some(world) = World::start(None).await? else {
        return Ok(());
    };
    for module in ["blog", "docs", "help", "jobs", "news", "shop"] {
        let group = world
            .group(module, Some(world.terraform_of(module)))
            .await?;
        let tags = json!({ "terraform": "true", "module": module });
        for region in ["eu", "us"] {
            world
                .bucket(&format!("{module}-{region}"), &tags, Some(group), true)
                .await?;
        }
    }
    for number in 1..=6 {
        world
            .bucket(
                &format!("exports-{number}"),
                &json!({ "terraform": "true" }),
                None,
                true,
            )
            .await?;
    }

    let (is_asked, summary, details) = world.step().await?;
    assert!(is_asked, "{summary} {details}");
    // Five groups' and five stores': the sixth group has two issues of the case, and one store is
    // left.
    assert_eq!(world.tasks().await?.len(), 10);
    assert_eq!(
        details,
        "Not asked for:\n- 3 more of the case's issues: one step asks for a few pull requests at most. Ask for the others from the Issues list."
    );
    Ok(())
}
