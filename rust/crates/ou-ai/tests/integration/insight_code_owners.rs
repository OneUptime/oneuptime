//! Whose the files of a finding are, from its queued triage to what the insight keeps (#17992):
//! as the code owners file of a connected repository says, for everyone who reads the insight.

use std::sync::Arc;

use ou_ai::service::ProjectLlm;
use ou_ai::{execute_queued_ai_run, PgAiRunLimitsReader, QueuedRunServices};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::code_host::{connect, CodeHost, Hosts};
use crate::investigation_engine::{Reply, ScriptedProjectLlm};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What the triage of an exception of the checkout is told of its files' owners: an address is
/// taken out, as everywhere in what a model reads.
const TOLD: &str = "\n\n## Code owners (from CODEOWNERS)
Repository: acme/shop (.github/CODEOWNERS)
Owning teams: @acme/payments
Owning individuals: @alice
Matched files:
- services/shop/src/checkout/cart.ts: @acme/payments, @alice, [redacted-email]";

/// A project with a repository on GitHub, whose code owners file says whose the checkout is,
/// and one on GitLab, which has no such file.
struct World {
    _database: TestPgDatabase,
    pool: PgPool,
    project_id: Uuid,
    hosts: Hosts,
    on_github: Uuid,
    on_gitlab: Uuid,
}

/// What a triage left: what its model was asked, and the evidence of its insight.
struct Triaged {
    question: String,
    evidence: Value,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        crate::shared_reads::install();
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let hosts = Hosts::install(&pool, &service).await?;
        let project_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "enableAi", "enableExceptionInsights")
               VALUES (1, 'Acme', $1, TRUE, TRUE) RETURNING "_id""#,
        )
        .bind(format!("acme-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        let on_github = connect(&pool, project_id, CodeRepositoryType::GitHub).await?;
        let on_gitlab = connect(&pool, project_id, CodeRepositoryType::GitLab).await?;
        let world = Self {
            _database: database,
            pool,
            project_id,
            hosts,
            on_github,
            on_gitlab,
        };
        let owners = "* @acme/shop\n/services/shop/src/checkout/ @acme/payments @alice ops@example.com @dependabot[bot]\n";
        world.github().push("main", ".github/CODEOWNERS", owners);
        let cart = "services/shop/src/checkout/cart.ts";
        world.github().push("main", cart, "// the cart\n");
        let gitlab = world.hosts.on(CodeRepositoryType::GitLab);
        gitlab.push("main", "src/invoice.ts", "// the invoice\n");
        Ok(Some(world))
    }

    fn github(&self) -> &CodeHost {
        self.hosts.on(CodeRepositoryType::GitHub)
    }

    async fn run(&self, sql: String) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Triages a finding about a new exception with this evidence, to its end.
    async fn triage(&self, evidence: Value, exception: Option<Uuid>) -> TestResult<Triaged> {
        let insight: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity,
                      fingerprint, title, "detailMarkdown", "firstSeenAt", "lastSeenAt", evidence,
                      "telemetryExceptionId")
               VALUES (1, $1, 'NewException', 'Detected', 'High', $2,
                       'New exception: no cart', 'Seen 12 times.', now(), now(), $3, $4)
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(Uuid::new_v4().to_string())
        .bind(evidence)
        .bind(exception)
        .fetch_one(&self.pool)
        .await?;
        let run: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status,
                      "triggeredByAiInsightId", "startedAt")
               VALUES (1, $1, 'Investigation', 'Running', $2, now()) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(insight)
        .fetch_one(&self.pool)
        .await?;
        let model = ScriptedProjectLlm::judging(&self.pool, vec![Reply::Report], "NO_CODE_FIX");
        let services = QueuedRunServices {
            pool: self.pool.clone(),
            clickhouse: None,
            project_llm: Arc::clone(&model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(PgAiRunLimitsReader::new(self.pool.clone())),
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        };
        execute_queued_ai_run(&services, Some(run), None, Some(self.project_id)).await?;
        let calls = model.calls_of("AI Insight Triage");
        let asked = calls.first().ok_or("the model was not asked")?;
        let said: Vec<&str> = asked.messages.iter().map(|m| m.content.as_str()).collect();
        // Whatever became of the owners, the triage reached its report.
        let evidence: Option<Value> = sqlx::query_scalar(
            r#"SELECT evidence FROM "AIInsight"
                WHERE "_id" = $1 AND "triageCompletedAt" IS NOT NULL
                  AND "triageSummaryMarkdown" LIKE '%connection pool is exhausted%'"#,
        )
        .bind(insight)
        .fetch_optional(&self.pool)
        .await?;
        Ok(Triaged {
            question: said.join("\n"),
            evidence: evidence.ok_or("the triage did not end with its report")?,
        })
    }

    /// Triages an exception of the checkout: whether its owners were told and kept.
    async fn names_the_owners(&self) -> TestResult<bool> {
        let found = in_checkout();
        let triaged = self.triage(found.clone(), None).await?;
        let is_told = triaged.question.contains(TOLD);
        assert_eq!(is_told, triaged.question.contains("CODEOWNERS"));
        assert_eq!(is_told, triaged.evidence != found);
        Ok(is_told)
    }
}

/// What a detector keeps of an exception thrown in the checkout.
fn in_checkout() -> Value {
    json!({ "exception": {
        "totalOccurrenceCount": 12,
        "ownCodeFrames": [
            { "functionName": "calcTotal", "fileName": "/app/src/checkout/cart.ts", "lineNumber": 42 },
        ],
    } })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_triage_is_told_who_owns_the_files_and_its_insight_keeps_them() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let triaged = world.triage(in_checkout(), None).await?;
    assert!(triaged.question.contains(TOLD), "{}", triaged.question);
    let mut kept = in_checkout();
    kept["codeOwners"] = json!({
        "codeRepositoryId": world.on_github.to_string(),
        "repositoryFullName": "acme/shop",
        "codeOwnersPath": ".github/CODEOWNERS",
        "owners": ["@acme/payments", "@alice", "ops@example.com"],
        "userHandles": ["@alice"],
        "teamHandles": ["@acme/payments"],
        "emails": ["ops@example.com"],
        "matchedFiles": [{
            "filePath": "services/shop/src/checkout/cart.ts",
            "owners": ["@acme/payments", "@alice", "ops@example.com"],
        }],
    });
    assert_eq!(triaged.evidence, kept);

    // One filed before an exception's frames were kept: they are in the exception's trace.
    let exception: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException" (version, "projectId", "primaryEntityId",
                  "primaryEntityType", fingerprint, message, "stackTrace")
           VALUES (1, $1, $2, 'OpenTelemetry', 'no-cart', 'no cart', $3) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(Uuid::new_v4())
    .bind("TypeError: no cart\n    at calcTotal (/app/src/checkout/cart.ts:42:11)")
    .fetch_one(&world.pool)
    .await?;
    let without_frames = json!({ "exception": { "count": 1 } });
    let triaged = world.triage(without_frames, Some(exception)).await?;
    assert!(triaged.question.contains(TOLD), "{}", triaged.question);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_the_rules_or_a_reader_keep_out_names_nobody() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    assert!(world.names_the_owners().await?);

    // The project's AI rules give its triages the other repository.
    let (project, rule, gitlab) = (world.project_id, Uuid::new_v4(), world.on_gitlab);
    world
        .run(format!(
            r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", investigates)
               VALUES ('{rule}', 1, '{project}', 'Exceptions', 'Exception', TRUE);
               INSERT INTO "AutoRemediationRuleCodeRepository" ("autoRemediationRuleId", "codeRepositoryId")
               VALUES ('{rule}', '{gitlab}');"#
        ))
        .await?;
    assert!(!world.names_the_owners().await?);
    let (row, label, github) = (Uuid::new_v4(), Uuid::new_v4(), world.on_github);
    world
        .run(format!(
            r#"UPDATE "AutoRemediationRuleCodeRepository" SET "codeRepositoryId" = '{github}'
                WHERE "autoRemediationRuleId" = '{rule}'"#
        ))
        .await?;
    assert!(world.names_the_owners().await?);

    // Some who read the insight read, of what has labels, only what has theirs: a repository
    // without one is everybody's, and one that has a label is not.
    world
        .run(format!(
            r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
               VALUES ('{label}', 1, '{project}', 'web', 'web', '#000000');
               INSERT INTO "Team" ("_id", version, "projectId", name, slug)
               VALUES ('{row}', 1, '{project}', 'Developers', 'developers');
               INSERT INTO "TeamPermission" ("_id", version, "projectId", "teamId", permission, scope, "isBlockPermission")
               VALUES ('{row}', 1, '{project}', '{row}', 'ProjectMember', 'All', FALSE);
               INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ('{row}', '{label}');"#
        ))
        .await?;
    assert!(world.names_the_owners().await?);
    world
        .run(format!(
            r#"INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId") VALUES ('{github}', '{label}')"#
        ))
        .await?;
    assert!(!world.names_the_owners().await?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_that_names_nobody_or_cannot_be_read_stops_no_triage() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    // The files of the repository without a code owners file.
    let invoice =
        json!({ "exception": { "ownCodeFrames": [{ "fileName": "/app/src/invoice.ts" }] } });
    let triaged = world.triage(invoice.clone(), None).await?;
    assert_eq!(triaged.evidence, invoice);
    assert!(!triaged.question.contains("CODEOWNERS"));

    // The file that decides cannot be read: one after it, which GitHub ignores, is not taken.
    world
        .github()
        .push("main", "CODEOWNERS", "* @acme/website\n");
    world.github().fail_reads_of(".github/CODEOWNERS");
    assert!(!world.names_the_owners().await?);
    Ok(())
}
