//! The policy gateway over live PostgreSQL (Node's `PolicyGatewayService.test.ts`): what it
//! reads of the project - its maintenance events in progress, its open critical incidents, the
//! SLO error budget of the services a change is to and its "Require two approvals for riskier
//! fixes" - checked by the decisions it makes and the chain it keeps of them.

use chrono::{Duration, Utc};
use ou_ai::policy_gateway::service::{MAX_LIVE_ACTIVE_INCIDENTS, MAX_LIVE_MAINTENANCE_WINDOWS};
use ou_ai::policy_gateway::types::{
    PolicyActionCategory, PolicyDecisionEffect, PolicyDecisionReasonCode, PolicyEvaluationContext,
    PolicyEvaluationRequest, PolicyExecutionPlane, PolicyRiskTier, PolicyTarget,
    GENESIS_POLICY_DIGEST,
};
use ou_ai::policy_gateway::{verify_audit_chain, PolicyGateway};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    project_id: Uuid,
    gateway: PolicyGateway,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Policy Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("policy-{project_id}"))
    .execute(&pool)
    .await?;
    Ok(Some(Harness {
        _db: db,
        gateway: PolicyGateway::new(pool.clone()),
        pool,
        project_id,
    }))
}

impl Harness {
    /// A code write of `category` on `service_id`, as the code-fix start gate asks one.
    fn code_write(
        &self,
        category: PolicyActionCategory,
        service_id: Option<Uuid>,
    ) -> PolicyEvaluationRequest {
        let mut request = PolicyEvaluationRequest::new(
            self.project_id.to_string(),
            PolicyExecutionPlane::CodeWrite,
            "code_fix_start",
            PolicyRiskTier::StandardWrite,
        );
        request.category = Some(category);
        request.is_reliability_fix = Some(category == PolicyActionCategory::ReliabilityFix);
        request.target = Some(PolicyTarget {
            service_id: service_id.map(|id| id.to_string()),
            ..PolicyTarget::default()
        });
        request
    }

    /// The project's maintenance states: Scheduled, Ongoing, Ended, Completed, then a state of
    /// its own after Completed.
    async fn maintenance_states(&self) -> Result<[Uuid; 5], Box<dyn std::error::Error>> {
        let ids = [(); 5].map(|_| Uuid::new_v4());
        for (index, (name, flag)) in [
            ("Scheduled", Some("isScheduledState")),
            ("Ongoing", Some("isOngoingState")),
            ("Ended", Some("isEndedState")),
            ("Completed", Some("isResolvedState")),
            ("Reviewing", None),
        ]
        .into_iter()
        .enumerate()
        {
            let (scheduled, ongoing, ended, resolved) = (
                flag == Some("isScheduledState"),
                flag == Some("isOngoingState"),
                flag == Some("isEndedState"),
                flag == Some("isResolvedState"),
            );
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState")
                   VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5, $6, $7, $8, $9)"#,
            )
            .bind(ids[index])
            .bind(self.project_id)
            .bind(name)
            .bind(format!("{}-{}", name.to_lowercase(), ids[index]))
            .bind(i16::try_from(index + 1)?)
            .bind(scheduled)
            .bind(ongoing)
            .bind(ended)
            .bind(resolved)
            .execute(&self.pool)
            .await?;
        }
        Ok(ids)
    }

    /// A maintenance event `title`, from `starts` to `ends` hours from now, in `state`.
    async fn maintenance(
        &self,
        title: &str,
        starts: i64,
        ends: i64,
        state: Uuid,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(title)
        .bind(format!("maintenance-{id}"))
        .bind(state)
        .bind(Utc::now() + Duration::hours(starts))
        .bind(Utc::now() + Duration::hours(ends))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The project's incident states (Created, Resolved, then Closed after it) and severities
    /// (Sev1 first, Minor second).
    async fn incident_lists(&self) -> Result<IncidentLists, Box<dyn std::error::Error>> {
        let lists = IncidentLists {
            created: Uuid::new_v4(),
            resolved: Uuid::new_v4(),
            closed: Uuid::new_v4(),
            sev1: Uuid::new_v4(),
            minor: Uuid::new_v4(),
        };
        for (id, name, order, resolved) in [
            (lists.created, "Created", 1_i16, false),
            (lists.resolved, "Resolved", 3, true),
            (lists.closed, "Closed", 4, false),
        ] {
            sqlx::query(
                r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isResolvedState")
                   VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6)"#,
            )
            .bind(id)
            .bind(self.project_id)
            .bind(name)
            .bind(format!("{}-{id}", name.to_lowercase()))
            .bind(order)
            .bind(resolved)
            .execute(&self.pool)
            .await?;
        }
        for (id, name, order) in [(lists.sev1, "Sev1", 1_i16), (lists.minor, "Minor", 2)] {
            sqlx::query(
                r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ($1, 1, $2, $3, $4, '#ef4444', $5)"#,
            )
            .bind(id)
            .bind(self.project_id)
            .bind(name)
            .bind(format!("{}-{id}", name.to_lowercase()))
            .bind(order)
            .execute(&self.pool)
            .await?;
        }
        Ok(lists)
    }

    async fn service(&self, name: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// An incident `title` of `severity` in `state`, on `services`.
    async fn incident(
        &self,
        title: &str,
        severity: Uuid,
        state: Uuid,
        services: &[Uuid],
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(title)
        .bind(format!("incident-{id}"))
        .bind(state)
        .bind(severity)
        .execute(&self.pool)
        .await?;
        for service in services {
            sqlx::query(
                r#"INSERT INTO "IncidentService" ("incidentId", "serviceId") VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(service)
            .execute(&self.pool)
            .await?;
        }
        Ok(id)
    }

    /// More open incidents of `severity` than one read takes, on `service` when one is given.
    async fn many_incidents(
        &self,
        severity: Uuid,
        state: Uuid,
        service: Option<Uuid>,
    ) -> TestResult {
        sqlx::query(
            r#"WITH added AS (
                   INSERT INTO "Incident" ("version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
                   SELECT 1, $1, 'Incident ' || n, 'incident-' || n || '-' || $2::text, $3, $2
                     FROM generate_series(0, $4::bigint) n
                RETURNING "_id")
               INSERT INTO "IncidentService" ("incidentId", "serviceId")
               SELECT added."_id", $5::uuid FROM added WHERE $5::uuid IS NOT NULL"#,
        )
        .bind(self.project_id)
        .bind(severity)
        .bind(state)
        .bind(MAX_LIVE_ACTIVE_INCIDENTS)
        .bind(service)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// More maintenance events in `state` than one read takes, each started `started` hours ago
    /// and planned until `ends` hours from now, or with no end.
    async fn many_maintenances(&self, state: Uuid, started: i64, ends: Option<i64>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
               SELECT 1, $1, 'Maintenance ' || n, 'maintenance-' || n || '-' || $2::text, $2, $3, $4
                 FROM generate_series(0, $5::bigint) n"#,
        )
        .bind(self.project_id)
        .bind(state)
        .bind(Utc::now() - Duration::hours(started))
        .bind(ends.map(|ends| Utc::now() + Duration::hours(ends)))
        .bind(MAX_LIVE_MAINTENANCE_WINDOWS)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Makes the record `id` of `table` older than every other.
    async fn age(&self, table: &str, id: Uuid) -> TestResult {
        let sql = format!(
            r#"UPDATE "{table}" SET "createdAt" = NOW() - interval '1 day' WHERE "_id" = $1"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct IncidentLists {
    created: Uuid,
    resolved: Uuid,
    closed: Uuid,
    sev1: Uuid,
    minor: Uuid,
}

#[tokio::test]
async fn a_maintenance_event_in_progress_freezes_a_feature_change_and_not_a_fix() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let [scheduled, ongoing, _ended, completed, reviewing] = h.maintenance_states().await?;
    // Nothing in progress: a feature change goes ahead.
    let decision = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::FeatureChange, None),
            None,
        )
        .await
        .decision;
    assert!(decision.allowed, "{decision:?}");
    assert_eq!(decision.summary, "Allowed by policy gateway.");

    let event = h.maintenance("Database upgrade", -1, 1, ongoing).await?;
    // Not started yet, or over by its window: no freeze from those.
    h.maintenance("Next week's upgrade", 100, 102, scheduled)
        .await?;
    h.maintenance("Yesterday's upgrade", -26, -24, completed)
        .await?;

    let refused = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::FeatureChange, None),
            None,
        )
        .await
        .decision;
    assert_eq!(refused.effect, PolicyDecisionEffect::Deny);
    assert!(!refused.allowed && !refused.fail_closed);
    assert_eq!(
        refused.summary,
        "Action blocked by active change-freeze window \"Database upgrade\"."
    );
    let reason = refused.reasons.first().ok_or("no reason")?;
    assert_eq!(reason.code, PolicyDecisionReasonCode::ChangeFreezeActive);
    let details = reason.details.clone().ok_or("no details")?;
    assert_eq!(details["windowId"], json!(event.to_string()));
    assert_eq!(details["source"], json!("ScheduledMaintenance"));

    // A reliability fix goes ahead, saying what it was exempted from.
    let fix = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::ReliabilityFix, None),
            None,
        )
        .await
        .decision;
    assert!(fix.allowed, "{fix:?}");
    assert_eq!(
        fix.summary,
        "Reliability fix exempted from active change-freeze window \"Database upgrade\"."
    );

    // An event in a state of the project's own placed after Completed is over, its window
    // open or not.
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $2 WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(reviewing)
    .execute(&h.pool)
    .await?;
    let decision = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::FeatureChange, None),
            None,
        )
        .await
        .decision;
    assert!(decision.allowed, "{decision:?}");
    Ok(())
}

#[tokio::test]
async fn an_open_critical_incident_freezes_a_feature_change_on_its_service() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let lists = h.incident_lists().await?;
    let (checkout, marketing) = (h.service("checkout").await?, h.service("marketing").await?);
    h.incident("Typo on the pricing page", lists.minor, lists.created, &[])
        .await?;
    // A minor incident freezes nothing.
    assert!(
        h.gateway
            .evaluate(
                h.code_write(PolicyActionCategory::FeatureChange, None),
                None
            )
            .await
            .decision
            .allowed
    );

    let outage = h
        .incident("Checkout is down", lists.sev1, lists.created, &[checkout])
        .await?;
    let on = |service: Option<Uuid>| h.code_write(PolicyActionCategory::FeatureChange, service);
    let refused = h.gateway.evaluate(on(Some(checkout)), None).await.decision;
    assert_eq!(refused.effect, PolicyDecisionEffect::Deny);
    assert_eq!(
        refused.summary,
        "Action blocked during active critical incident freeze (Checkout is down)."
    );
    let details = refused
        .reasons
        .first()
        .and_then(|reason| reason.details.clone())
        .ok_or("no details")?;
    assert_eq!(details["incidentIds"], json!([outage.to_string()]));
    // A private one is named by its number: people who may not read it read the reason (#18807).
    sqlx::query(
        r#"UPDATE "Incident" SET "isPrivate" = TRUE, "incidentNumber" = 7,
                                 "incidentNumberWithPrefix" = 'INC-7'
           WHERE "_id" = $1"#,
    )
    .bind(outage)
    .execute(&h.pool)
    .await?;
    let refused = h.gateway.evaluate(on(Some(checkout)), None).await.decision;
    assert_eq!(
        refused.summary,
        "Action blocked during active critical incident freeze (private incident INC-7)."
    );
    let told = serde_json::to_string(&refused.reasons)?;
    assert!(!told.contains("Checkout is down"), "{told}");
    // Another service's change goes ahead; one naming no service is held by it.
    assert!(
        h.gateway
            .evaluate(on(Some(marketing)), None)
            .await
            .decision
            .allowed
    );
    assert!(!h.gateway.evaluate(on(None), None).await.decision.allowed);
    // A reliability fix of the service goes ahead.
    let fix = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::ReliabilityFix, Some(checkout)),
            None,
        )
        .await
        .decision;
    assert!(fix.allowed);
    assert!(fix
        .reasons
        .iter()
        .any(|reason| reason.code == PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze));

    // Resolved - or in a state of the project's own after Resolved - it freezes nothing.
    for state in [lists.resolved, lists.closed] {
        sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
            .bind(outage)
            .bind(state)
            .execute(&h.pool)
            .await?;
        assert!(
            h.gateway
                .evaluate(on(Some(checkout)), None)
                .await
                .decision
                .allowed
        );
    }
    Ok(())
}

/// What a change is refused for does not hang on how many other incidents are open (#18847).
#[tokio::test]
async fn an_open_critical_incident_is_found_among_many_newer_incidents() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let lists = h.incident_lists().await?;
    let (checkout, marketing, billing) = (
        h.service("checkout").await?,
        h.service("marketing").await?,
        h.service("billing").await?,
    );
    let outage = h
        .incident("Checkout is down", lists.sev1, lists.created, &[checkout])
        .await?;
    h.age("Incident", outage).await?;
    let on = |service: Uuid| h.code_write(PolicyActionCategory::FeatureChange, Some(service));

    // Newer small ones, then newer critical ones of another service.
    for (severity, service) in [(lists.minor, None), (lists.sev1, Some(marketing))] {
        h.many_incidents(severity, lists.created, service).await?;
        let refused = h.gateway.evaluate(on(checkout), None).await.decision;
        assert!(!refused.allowed && !refused.fail_closed, "{refused:?}");
        assert_eq!(
            refused.summary,
            "Action blocked during active critical incident freeze (Checkout is down)."
        );
        let details = refused
            .reasons
            .first()
            .and_then(|reason| reason.details.clone())
            .ok_or("no details")?;
        assert_eq!(details["incidentIds"], json!([outage.to_string()]));
    }
    // None of them holds a change to a service without a critical incident.
    let elsewhere = h.gateway.evaluate(on(billing), None).await.decision;
    assert!(elsewhere.allowed, "{elsewhere:?}");
    // One on no service at all does.
    let everywhere = h
        .incident("Everything is down", lists.sev1, lists.created, &[])
        .await?;
    h.age("Incident", everywhere).await?;
    let refused = h.gateway.evaluate(on(billing), None).await.decision;
    assert_eq!(
        refused.summary,
        "Action blocked during active critical incident freeze (Everything is down)."
    );
    Ok(())
}

/// Nor on how many other maintenance events were planned for the same time (#18847).
#[tokio::test]
async fn a_maintenance_event_in_progress_is_found_among_many_newer_events() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let [_scheduled, ongoing, _ended, completed, _reviewing] = h.maintenance_states().await?;
    let event = h.maintenance("Database upgrade", -1, 1, ongoing).await?;
    h.age("ScheduledMaintenance", event).await?;
    // Newer ones: completed before their planned end, then with no end and begun two days ago.
    for (state, started, ends) in [(completed, 1, Some(1)), (ongoing, 48, None)] {
        h.many_maintenances(state, started, ends).await?;
        let refused = h
            .gateway
            .evaluate(
                h.code_write(PolicyActionCategory::FeatureChange, None),
                None,
            )
            .await
            .decision;
        assert!(!refused.allowed && !refused.fail_closed, "{refused:?}");
        assert_eq!(
            refused.summary,
            "Action blocked by active change-freeze window \"Database upgrade\"."
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_projects_two_approvals_setting_makes_a_riskier_change_need_two_people() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let high_risk = || {
        let mut request = h.code_write(PolicyActionCategory::ConfigurationChange, None);
        request.risk_tier = PolicyRiskTier::HighRiskWrite;
        request
    };
    let one = h.gateway.evaluate(high_risk(), None).await.decision;
    assert_eq!(
        (one.effect, one.required_approvals),
        (PolicyDecisionEffect::RequireApproval, 1)
    );
    sqlx::query(
        r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = TRUE WHERE "_id" = $1"#,
    )
    .bind(h.project_id)
    .execute(&h.pool)
    .await?;
    let two = h.gateway.evaluate(high_risk(), None).await.decision;
    assert_eq!(
        (two.effect, two.required_approvals),
        (PolicyDecisionEffect::RequireTwoPersonApproval, 2)
    );
    assert_eq!(
        two.summary,
        "High-risk write requires two-person approval under project policy."
    );
    // What the caller says of it is taken over what the project says.
    let told = h
        .gateway
        .evaluate(
            high_risk(),
            Some(PolicyEvaluationContext {
                require_two_approvals_for_riskier_fixes: Some(false),
                ..PolicyEvaluationContext::default()
            }),
        )
        .await
        .decision;
    assert_eq!(told.required_approvals, 1);
    Ok(())
}

#[tokio::test]
async fn every_decision_is_kept_in_its_projects_chain() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let mut asked = h.code_write(PolicyActionCategory::FeatureChange, None);
    asked.correlation_id = Some("incident-7".to_string());
    if let Some(target) = asked.target.as_mut() {
        target.repository_id = Some("repo-1".to_string());
        target.file_paths = Some(vec![
            "src/a.ts".to_string(),
            ".github/workflows/ci.yml".to_string(),
        ]);
    }
    let first = h.gateway.evaluate(asked.clone(), None).await;
    let second = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::ReliabilityFix, None),
            None,
        )
        .await;
    let other_project = {
        let mut request = h.code_write(PolicyActionCategory::FeatureChange, None);
        request.project_id = Uuid::new_v4().to_string();
        h.gateway.evaluate(request, None).await
    };

    let kept = h.gateway.recent_audit_records(&h.project_id.to_string());
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0], first.audit_record);
    assert_eq!(kept[1], second.audit_record);
    assert_eq!(
        (kept[0].sequence, kept[0].previous_digest.as_str()),
        (1, GENESIS_POLICY_DIGEST)
    );
    assert_eq!(kept[1].previous_digest, kept[0].digest);
    assert!(verify_audit_chain(&kept).valid);
    // The first touched a CI workflow: two people's approval, which nobody gave.
    assert_eq!(
        kept[0].effect,
        PolicyDecisionEffect::RequireTwoPersonApproval
    );
    assert!(!kept[0].allowed);
    assert_eq!(
        kept[0].reason_codes,
        vec![
            PolicyDecisionReasonCode::SensitivePath,
            PolicyDecisionReasonCode::RiskTierRequiresApproval
        ]
    );
    assert_eq!(kept[0].correlation_id.as_deref(), Some("incident-7"));
    let summary = kept[0].target_summary.clone().ok_or("no target summary")?;
    assert_eq!(summary["repositoryId"], json!("repo-1"));
    assert_eq!(summary["filePathCount"], json!(2));
    // Another project's chain starts at its own genesis.
    assert_eq!(
        (
            other_project.audit_record.sequence,
            other_project.audit_record.previous_digest.as_str()
        ),
        (1, GENESIS_POLICY_DIGEST)
    );
    // A record changed afterwards shows.
    let mut tampered = kept.clone();
    tampered[0].allowed = true;
    assert_eq!(verify_audit_chain(&tampered).broken_at_index, Some(0));
    Ok(())
}

#[tokio::test]
async fn a_project_state_that_cannot_be_read_refuses() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.pool.close().await;
    let result = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::ReliabilityFix, None),
            None,
        )
        .await;
    let decision = result.decision;
    assert_eq!(decision.effect, PolicyDecisionEffect::Deny);
    assert!(decision.fail_closed && !decision.allowed);
    assert_eq!(
        decision.reasons.first().map(|reason| reason.code),
        Some(PolicyDecisionReasonCode::PolicyContextUnavailable)
    );
    assert!(
        decision.summary.starts_with(
            "Policy gateway could not verify project policy state and failed closed: "
        ),
        "{}",
        decision.summary
    );
    // Kept all the same.
    assert!(result.audit_record.fail_closed);
    assert_eq!(
        h.gateway
            .recent_audit_records(&h.project_id.to_string())
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_frozen_slo_of_the_changed_service_holds_a_feature_change_and_not_a_fix() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let checkout = h.service("checkout-api").await?;
    let billing = h.service("billing").await?;
    let slo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "targetPercentage", "deploymentsAllowed", "sloStatus", "currentErrorBudgetPolicyTierName")
           VALUES ($1, 1, $2, 'Checkout availability', $3, 99.9, false, 'Budget Exhausted', 'Budget exhausted')"#,
    )
    .bind(slo)
    .bind(h.project_id)
    .bind(format!("slo-{slo}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId") VALUES ($1, $2)"#,
    )
    .bind(slo)
    .bind(checkout)
    .execute(&h.pool)
    .await?;

    let refused = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::FeatureChange, Some(checkout)),
            None,
        )
        .await
        .decision;
    assert_eq!(refused.effect, PolicyDecisionEffect::Deny, "{refused:?}");
    let reason = refused
        .reasons
        .iter()
        .find(|reason| reason.code == PolicyDecisionReasonCode::ErrorBudgetFreeze)
        .ok_or("no error budget reason")?;
    assert_eq!(
        reason.message,
        "Deployments are frozen by SLO error budget policy for \"Checkout availability\" (tier \"Budget exhausted\")."
    );
    let details = reason.details.clone().ok_or("no details")?;
    assert_eq!(details["sloId"], json!(slo.to_string()));
    assert_eq!(details["serviceId"], json!(checkout.to_string()));

    // A reliability fix goes ahead, saying what it was exempted from.
    let fix = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::ReliabilityFix, Some(checkout)),
            None,
        )
        .await
        .decision;
    assert!(fix.allowed, "{fix:?}");
    assert!(fix
        .reasons
        .iter()
        .any(|reason| reason.code == PolicyDecisionReasonCode::ReliabilityFixExemptedFromFreeze));

    // Another service's change, and a caller that brings its own error budget, read no SLO.
    let elsewhere = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::FeatureChange, Some(billing)),
            None,
        )
        .await
        .decision;
    assert!(elsewhere.allowed, "{elsewhere:?}");
    let told = h
        .gateway
        .evaluate(
            h.code_write(PolicyActionCategory::FeatureChange, Some(checkout)),
            Some(PolicyEvaluationContext {
                error_budget_freeze: Some(Default::default()),
                ..PolicyEvaluationContext::default()
            }),
        )
        .await
        .decision;
    assert!(told.allowed, "{told:?}");
    Ok(())
}
