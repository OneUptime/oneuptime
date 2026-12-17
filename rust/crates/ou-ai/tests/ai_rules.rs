//! What an AI rule's conditions decide, on PostgreSQL (#14462, #14466): which new incidents
//! OneUptime AI investigates, after how long and with which provider, and which a rule fixes.
//! The conditions are stored as the rule form saves them (`criteria`), or in the columns rules
//! were saved with before.

use ou_ai::ai_rules::{picked_llm_provider_id, RuleEntity};
use ou_ai::fix_rules::evaluate_rules_for_incident;
use ou_ai::investigation_start::{trigger_investigation_on_create, InvestigationTriggerOutcome};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

struct Fixture {
    pool: PgPool,
    project: Uuid,
    state: Uuid,
    severity: Uuid,
    /// The label the rules name.
    prod: Uuid,
}

async fn fixture(pool: PgPool) -> Result<Fixture, Failure> {
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi", "enableAutomaticIncidentInvestigation", "enableAutomaticIncidentRemediation")
           VALUES (1, 'Rules', $1, TRUE, TRUE, TRUE) RETURNING "_id""#,
    )
    .bind(format!("rules-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
           VALUES (1, $1, 'Created', 'created', '#ef4444', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let prod: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color) VALUES (1, $1, 'prod', 'prod', '#000000') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    Ok(Fixture {
        pool,
        project,
        state,
        severity,
        prod,
    })
}

impl Fixture {
    async fn incident(&self, title: &str, labels: &[Uuid]) -> Result<Uuid, Failure> {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, $2, $3, $4, $5) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(title)
        .bind(format!("incident-{}", Uuid::new_v4().simple()))
        .bind(self.state)
        .bind(self.severity)
        .fetch_one(&self.pool)
        .await?;
        for label in labels {
            sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
                .bind(id)
                .bind(label)
                .execute(&self.pool)
                .await?;
        }
        Ok(id)
    }

    /// A rule about incidents, investigating or fixing.
    async fn rule(
        &self,
        name: &str,
        investigates: bool,
        criteria: Option<Value>,
        wait: Option<i32>,
        provider: Option<Uuid>,
    ) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, fixes, criteria, "onlyIfOpenAfterMinutes", "llmProviderId")
               VALUES (1, $1, $2, 'Incident', $3, NOT $3, $4, $5, $6) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .bind(investigates)
        .bind(criteria)
        .bind(wait)
        .bind(provider)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn provider(&self) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "LlmProvider" (version, name, slug, "llmType", "modelName", "projectId", "isGlobalLlm")
               VALUES (1, 'Provider', $1, 'OpenAI', 'gpt-5.1', $2, FALSE) RETURNING "_id""#,
        )
        .bind(format!("llm-{}", Uuid::new_v4().simple()))
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn investigated(&self, incident: Uuid) -> Result<InvestigationTriggerOutcome, Failure> {
        Ok(
            trigger_investigation_on_create(&self.pool, None, self.project, "incident", incident)
                .await?,
        )
    }

    /// Has `rule` propose a runbook of the project, as the rule form saves one that suggests a
    /// runbook: a rule that leaves the fix to OneUptime AI starts nothing on this server yet.
    async fn proposes_a_runbook(&self, rule: Uuid) -> Result<(), Failure> {
        let runbook: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
               VALUES (1, $1, 'Restart', $2, TRUE, $3) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(format!("runbook-{}", Uuid::new_v4().simple()))
        .bind(json!([{"id": "1", "title": "Restart", "type": "Manual", "order": 1}]))
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "AutoRemediationRule" SET "remediationAction" = 'Runbooks', "executionMode" = 'Suggest' WHERE "_id" = $1"#,
        )
        .bind(rule)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationRuleRunbook" ("autoRemediationRuleId", "runbookId") VALUES ($1, $2)"#,
        )
        .bind(rule)
        .bind(runbook)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What a rule proposed or did for an incident.
    async fn suggestions(&self, incident: Uuid) -> Result<Vec<Uuid>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "autoRemediationRuleId" FROM "AutoRemediationSuggestion" WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// Conditions as the rule form saves them.
fn criteria(condition: &str, filters: Value) -> Option<Value> {
    Some(json!({ "schemaVersion": 1, "filterCondition": condition, "filters": filters }))
}

#[tokio::test]
async fn only_what_a_rules_conditions_match_is_investigated() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool).await?;
    let provider = f.provider().await?;
    f.rule(
        "Production",
        true,
        criteria(
            "All",
            json!([{ "field": "labels", "operator": "HasAnyOf", "value": [f.prod.to_string()] }]),
        ),
        None,
        Some(provider),
    )
    .await?;

    let staging = f.incident("Staging API down", &[]).await?;
    let skipped = f.investigated(staging).await?;
    assert!(
        matches!(&skipped, InvestigationTriggerOutcome::Skipped { code, .. } if code == "no_investigation_rule_matched"),
        "{skipped:?}"
    );
    let decision: Option<Value> =
        sqlx::query_scalar(r#"SELECT "aiInvestigationDecision" FROM "Incident" WHERE "_id" = $1"#)
            .bind(staging)
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(
        decision.unwrap_or_default()["code"],
        json!("no_investigation_rule_matched")
    );

    let production = f.incident("Checkout API down", &[f.prod]).await?;
    let InvestigationTriggerOutcome::Queued { run_id } = f.investigated(production).await? else {
        return Err("the production incident was not queued".into());
    };
    let run = sqlx::query(r#"SELECT status, "llmProviderId" FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run_id)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(run.try_get::<String, _>("status")?, "Queued");
    assert_eq!(
        run.try_get::<Option<Uuid>, _>("llmProviderId")?,
        Some(provider)
    );
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun""#)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(runs, 1);
    // ... and a run someone starts by hand asks the same rules which provider to use.
    let picked =
        |incident| picked_llm_provider_id(&f.pool, f.project, RuleEntity::Incident, incident);
    assert_eq!(picked(production).await, Some(provider));
    assert_eq!(picked(staging).await, None);
    Ok(())
}

#[tokio::test]
async fn the_rule_that_starts_soonest_decides_the_wait() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool).await?;
    let says = |text: &str| {
        criteria(
            "All",
            json!([{ "field": "titlePattern", "operator": "Contains", "value": text }]),
        )
    };
    f.rule("Checkout", true, says("checkout"), Some(30), None)
        .await?;
    f.rule("Anything down", true, says("down"), Some(10), None)
        .await?;
    // It waits for nothing, and speaks of other incidents.
    f.rule("Search", true, says("search"), None, None).await?;
    let incident = f.incident("Checkout API down", &[]).await?;
    let before = chrono::Utc::now();
    let InvestigationTriggerOutcome::Waiting { wait_until } = f.investigated(incident).await?
    else {
        return Err("the incident does not wait".into());
    };
    let minutes = (wait_until - before).num_seconds();
    assert!((590..=660).contains(&minutes), "{minutes} s");
    Ok(())
}

#[tokio::test]
async fn a_rule_fixes_only_what_its_conditions_match() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool).await?;
    let on_production = f
        .rule(
            "Fix production",
            false,
            criteria(
                "Any",
                json!([
                    { "field": "labels", "operator": "HasAnyOf", "value": [f.prod.to_string()] },
                    { "field": "titlePattern", "operator": "Equals", "value": "Everything is down" },
                ]),
            ),
            None,
            None,
        )
        .await?;
    // Conditions that cannot be read match nothing, rather than everything.
    let malformed = f
        .rule(
            "Malformed",
            false,
            Some(json!({ "filters": "all" })),
            None,
            None,
        )
        .await?;
    for rule in [on_production, malformed] {
        f.proposes_a_runbook(rule).await?;
    }

    let staging = f.incident("Staging API down", &[]).await?;
    let production = f.incident("Checkout API down", &[f.prod]).await?;
    for incident in [staging, production] {
        evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    }
    assert_eq!(f.suggestions(staging).await?, Vec::<Uuid>::new());
    assert_eq!(f.suggestions(production).await?, [on_production]);
    Ok(())
}
