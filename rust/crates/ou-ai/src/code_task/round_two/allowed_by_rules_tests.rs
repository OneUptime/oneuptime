//! What the AI rules say of a second round that OneUptime starts by itself, asked of the rows the
//! rules, the runs and what these are about are kept in.

use ou_testkit::or_skip;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;
use crate::ai_rules::coverage_tests::{code_repository, project_with_signals};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A project with an incident and an alert named "Checkout is down", a service, and the repository
/// that the merged fix is in.
struct Acme {
    pool: PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    alert_id: Uuid,
    service_id: Uuid,
    repository_id: Uuid,
    /// What the project has OneUptime AI fix by itself: nothing at first.
    switches: FollowUpSwitches,
}

impl Acme {
    async fn new(pool: PgPool) -> Result<Self, sqlx::Error> {
        let (project_id, incident_id, alert_id) = project_with_signals(&pool).await?;
        let repository_id = code_repository(&pool, project_id, "api").await?;
        let service_id = service(&pool, project_id, "checkout").await?;
        Ok(Self {
            pool,
            project_id,
            incident_id,
            alert_id,
            service_id,
            repository_id,
            switches: FollowUpSwitches::default(),
        })
    }

    /// An AI rule about `trigger` that fixes what it matches, on an LLM provider of its own.
    async fn rule(&self, trigger: &str) -> Result<StartedByRules, sqlx::Error> {
        let provider: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "LlmProvider" (version, "projectId", name, slug, "llmType")
               VALUES (1, $1, $2, $2, 'Ollama') RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(format!("model-{}", Uuid::new_v4()))
        .fetch_one(&self.pool)
        .await?;
        let rule: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
                   fixes, "executionMode", "llmProviderId")
               VALUES (1, $1, $2, $3, TRUE, 'FullAuto', $4) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(format!("rule-{provider}"))
        .bind(trigger)
        .bind(provider)
        .fetch_one(&self.pool)
        .await?;
        Ok(StartedByRules {
            llm_provider_id: Some(provider),
            rule_ids: vec![rule],
        })
    }

    /// Changes `rule` as the UPDATE's `set` says.
    async fn change(&self, rule: &StartedByRules, set: &str) -> Result<(), sqlx::Error> {
        self.update("AutoRemediationRule", rule.rule_ids[0], set)
            .await
    }

    /// Has `rule` name only the record `id` of `list` ("Service" or "CodeRepository").
    async fn name_only(
        &self,
        rule: &StartedByRules,
        list: &str,
        id: Uuid,
    ) -> Result<(), sqlx::Error> {
        let (table, column) = match list {
            "Service" => ("AutoRemediationRuleService", "serviceId"),
            _ => ("AutoRemediationRuleCodeRepository", "codeRepositoryId"),
        };
        let rule = rule.rule_ids[0];
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{table}" WHERE "autoRemediationRuleId" = '{rule}';
               INSERT INTO "{table}" ("autoRemediationRuleId", "{column}") VALUES ('{rule}', '{id}');"#
        )))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A run of the recipe `task_type`, about what the UPDATE's `set` says.
    async fn run(&self, task_type: &str, set: &str) -> Result<Uuid, sqlx::Error> {
        let run: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "codeFixTaskType")
               VALUES (1, $1, 'CodeFix', 'Completed', $2) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(task_type)
        .fetch_one(&self.pool)
        .await?;
        self.update("AIRun", run, set).await?;
        Ok(run)
    }

    /// A run that works on a finding of `insight_type` in the service.
    async fn run_on_finding(&self, insight_type: &str) -> Result<Uuid, sqlx::Error> {
        let finding: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity,
                   fingerprint, title, "detailMarkdown", "firstSeenAt", "lastSeenAt",
                   "telemetryServiceId")
               VALUES (1, $1, $2, 'FixOpened', 'High', $2, 'Finding', 'Detail', now(), now(), $3)
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(insight_type)
        .bind(self.service_id)
        .fetch_one(&self.pool)
        .await?;
        self.run(
            "CodeRequest",
            &format!(r#""triggeredByAiInsightId" = '{finding}'"#),
        )
        .await
    }

    async fn update(&self, table: &str, id: Uuid, set: &str) -> Result<(), sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET {set} WHERE "_id" = $1"#
        )))
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What the rules say of the second round of the fix that `run` opened, judged by `check`.
    async fn asked(&self, check: FixProductionCheck, run: Uuid) -> Result<Allowed, sqlx::Error> {
        let fix = MergedFix {
            project_id: self.project_id,
            ai_run_id: Some(run),
            repository_id: self.repository_id,
            check,
            ai_rule_ids: &[],
        };
        allowed_by_rules(&self.pool, fix, &self.switches).await
    }

    /// What they say of that of a Data Security fix which `rules` started.
    async fn asked_of_data_security(&self, rules: &[Uuid]) -> Result<Allowed, sqlx::Error> {
        let fix = MergedFix {
            project_id: self.project_id,
            ai_run_id: None,
            repository_id: self.repository_id,
            check: FixProductionCheck::StoreConfiguration,
            ai_rule_ids: rules,
        };
        allowed_by_rules(&self.pool, fix, &self.switches).await
    }
}

async fn service(pool: &PgPool, project_id: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, $2, $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(name)
    .fetch_one(pool)
    .await
}

/// Asserts that the second round waits for a person, for a reason that has `words`.
#[track_caller]
fn assert_waits(answer: &Allowed, words: &str) {
    assert!(
        matches!(answer, Err(reason) if reason.contains(words)),
        "{answer:?}"
    );
}

#[tokio::test]
async fn the_fix_of_an_incident_or_an_alert_asks_the_rules_of_its_kind() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut acme = Acme::new(pool).await?;
    let recurs = FixProductionCheck::Recurrence;
    let about = format!(r#""triggeredByIncidentId" = '{}'"#, acme.incident_id);
    let fix = acme.run("FixFromIncident", &about).await?;
    let reply = acme
        .run("CodeRequest", &format!(r#""codeTaskId" = '{fix}'"#))
        .await?;
    let telemetry = acme.run("ImproveInstrumentation", &about).await?;
    let about = format!(r#""triggeredByAlertId" = '{}'"#, acme.alert_id);
    let fix_of_alert = acme.run("FixFromIncident", &about).await?;

    // With no rule, the switch of its kind is enough, and that of the other kind is not.
    acme.switches.enable_automatic_incident_remediation = true;
    assert_eq!(
        acme.asked(recurs, fix).await?,
        Ok(StartedByRules::default())
    );
    assert_waits(
        &acme.asked(recurs, fix_of_alert).await?,
        "fixing new alerts automatically off",
    );
    acme.switches.enable_automatic_alert_remediation = true;

    // A rule that matches lets it start, a pull request that a reply opened too.
    let rule = acme.rule("Incident").await?;
    assert_eq!(acme.asked(recurs, fix).await?, Ok(rule.clone()));
    assert_eq!(acme.asked(recurs, reply).await?, Ok(rule.clone()));
    // Rules for incidents say nothing of alerts.
    assert_eq!(
        acme.asked(recurs, fix_of_alert).await?,
        Ok(StartedByRules::default())
    );

    // It keeps to the repositories the rule names.
    let web = code_repository(&acme.pool, acme.project_id, "web").await?;
    acme.name_only(&rule, "CodeRepository", web).await?;
    assert_waits(&acme.asked(recurs, fix).await?, "other code repositories");
    acme.name_only(&rule, "CodeRepository", acme.repository_id)
        .await?;
    assert_eq!(acme.asked(recurs, fix).await?, Ok(rule.clone()));

    // The switch of each kind of pull request is its own.
    acme.change(&rule, r#""openCodeFixPullRequests" = FALSE"#)
        .await?;
    assert_waits(&acme.asked(recurs, fix).await?, "fix pull requests off");
    let added = FixProductionCheck::Telemetry;
    assert_eq!(acme.asked(added, telemetry).await?, Ok(rule.clone()));

    // A rule that does not match it keeps it out.
    acme.change(
        &rule,
        r#""openCodeFixPullRequests" = TRUE, "titlePattern" = 'Search is down'"#,
    )
    .await?;
    assert_waits(&acme.asked(recurs, fix).await?, "no AI rule that fixes");
    Ok(())
}

#[tokio::test]
async fn the_fix_of_an_exception_asks_the_rules_for_exceptions() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut acme = Acme::new(pool).await?;
    let exception: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException" (version, "projectId", "primaryEntityId",
               "exceptionType", message, fingerprint)
           VALUES (1, $1, $2, 'TypeError', 'card is null', 'fp') RETURNING "_id""#,
    )
    .bind(acme.project_id)
    .bind(acme.service_id)
    .fetch_one(&acme.pool)
    .await?;
    let about = format!(r#""triggeredByTelemetryExceptionId" = '{exception}'"#);
    let fix = acme.run("FixException", &about).await?;
    let again = FixProductionCheck::Exception;
    acme.switches.enable_automatic_exception_remediation = true;
    assert_eq!(acme.asked(again, fix).await?, Ok(StartedByRules::default()));

    let rule = acme.rule("Exception").await?;
    assert_eq!(acme.asked(again, fix).await?, Ok(rule.clone()));

    // It matches on the exception's service.
    let search = service(&acme.pool, acme.project_id, "search").await?;
    acme.name_only(&rule, "Service", search).await?;
    assert_waits(&acme.asked(again, fix).await?, "Exception problems");
    acme.name_only(&rule, "Service", acme.service_id).await?;
    assert_eq!(acme.asked(again, fix).await?, Ok(rule.clone()));

    // It keeps to the repositories the rule names, and waits where the rule asks first.
    let web = code_repository(&acme.pool, acme.project_id, "web").await?;
    acme.name_only(&rule, "CodeRepository", web).await?;
    assert_waits(&acme.asked(again, fix).await?, "other code repositories");
    acme.name_only(&rule, "CodeRepository", acme.repository_id)
        .await?;
    acme.change(&rule, r#""executionMode" = 'Suggest'"#).await?;
    assert_waits(&acme.asked(again, fix).await?, "without asking");

    // While Exceptions opens none by itself, AI Insights may, whatever its rules say.
    acme.switches.enable_automatic_exception_remediation = false;
    acme.switches.enable_insight_fix_tasks = true;
    assert_eq!(acme.asked(again, fix).await?, Ok(StartedByRules::default()));
    Ok(())
}

#[tokio::test]
async fn the_fix_of_telemetry_asks_the_rules_of_its_product() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut acme = Acme::new(pool).await?;
    let service_id = acme.service_id;
    let about = format!(r#""taskContext" = '{{"telemetryServiceId": "{service_id}"}}'"#);
    let logging = acme.run("ImproveLogging", &about).await?;
    let tracing = acme.run("ImproveTracing", &about).await?;
    let changed = FixProductionCheck::Telemetry;

    // The switch of one product speaks of no other.
    acme.switches.enable_automatic_trace_remediation = true;
    assert_eq!(
        acme.asked(changed, tracing).await?,
        Ok(StartedByRules::default())
    );
    assert_waits(&acme.asked(changed, logging).await?, "Log problems");

    // The rule for logs speaks of no traces, and matches on the service that was improved.
    acme.switches.enable_automatic_log_remediation = true;
    let rule = acme.rule("Log").await?;
    acme.name_only(&rule, "Service", service_id).await?;
    assert_eq!(acme.asked(changed, logging).await?, Ok(rule));
    assert_eq!(
        acme.asked(changed, tracing).await?,
        Ok(StartedByRules::default())
    );

    // A problem that a product found is that product's, by the service it was found in.
    acme.switches.enable_automatic_metric_remediation = true;
    let rule = acme.rule("Metric").await?;
    acme.name_only(&rule, "Service", service_id).await?;
    let healthy = FixProductionCheck::MetricHealth;
    let found = acme.run_on_finding("MetricHighCardinality").await?;
    assert_eq!(acme.asked(healthy, found).await?, Ok(rule.clone()));
    acme.change(&rule, "fixes = FALSE").await?;
    assert_waits(&acme.asked(healthy, found).await?, "Metric problems");
    // No rule speaks of what AI Insights alone finds.
    let drift = acme.run_on_finding("MetricDrift").await?;
    assert_eq!(
        acme.asked(healthy, drift).await?,
        Ok(StartedByRules::default())
    );
    Ok(())
}

#[tokio::test]
async fn a_data_security_fix_goes_on_only_where_the_rules_that_started_it_do_not_ask() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut acme = Acme::new(pool).await?;
    acme.switches.enable_automatic_data_security_ai = true;
    let asks = "without asking";
    assert_waits(&acme.asked_of_data_security(&[]).await?, asks);

    // A rule asks first where it says nothing of fixing.
    let rule = acme.rule("DataSecurityIssue").await?;
    assert_waits(&acme.asked_of_data_security(&rule.rule_ids).await?, asks);
    let on_its_own = r#""dataSecurityFix" = 'WithoutAsking'"#;
    acme.change(&rule, on_its_own).await?;
    let started_by = |rule_ids: &[Uuid]| StartedByRules {
        llm_provider_id: None,
        rule_ids: rule_ids.to_vec(),
    };
    assert_eq!(
        acme.asked_of_data_security(&rule.rule_ids).await?,
        Ok(started_by(&rule.rule_ids))
    );
    // One that started it is asked, and no other.
    assert_waits(&acme.asked_of_data_security(&[Uuid::new_v4()]).await?, asks);

    // With several, the careful one decides while it is on and has issues fixed.
    let careful = acme.rule("DataSecurityIssue").await?;
    let both = [rule.rule_ids[0], careful.rule_ids[0]];
    assert_waits(&acme.asked_of_data_security(&both).await?, asks);
    for change in [
        r#""dataSecurityFix" = 'Off'"#,
        r#""dataSecurityFix" = 'Suggest', "isEnabled" = FALSE"#,
    ] {
        acme.change(&careful, change).await?;
        assert_eq!(
            acme.asked_of_data_security(&both).await?,
            Ok(started_by(&both)),
            "{change}"
        );
    }
    acme.change(&rule, r#""dataSecurityFix" = 'Off'"#).await?;
    assert_waits(&acme.asked_of_data_security(&both).await?, asks);
    Ok(())
}
