//! Whether OneUptime AI may respond first to a new incident or alert (#17297): which it leaves
//! to people, with the reason the record's feed gives, in Node's order and words
//! (`AiFirstResponderEligibility`).

use chrono::Utc;
use ou_ai::ai_rules::RuleEntity;
use ou_ai::run_queue::{INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::{FirstResponder, ProjectLlmRelay};
use ou_billing::SubscriptionPlans;
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use uuid::Uuid;

use crate::support::{fixture, AiSays, Failure, Fixture, TestResult};

const KINDS: [RuleEntity; 2] = [RuleEntity::Incident, RuleEntity::Alert];

const NO_MONITOR: &str = "No monitor is linked to check a fix against.";
const NO_AGENT: &str = "No linked cluster or resource has an AI agent that fixes on its own (Automatic or Bypass approval).";
const CHECK_FAILED: &str = "OneUptime AI could not check whether it may respond first.";

/// How the statements of these tests name the rows they are about. `:record` is the new incident
/// or alert, `:earlier` one before it, `:elsewhere` another monitor than its own.
const ROWS: [&str; 12] = [
    ":record",
    ":earlier",
    ":monitor",
    ":elsewhere",
    ":service",
    ":slo",
    ":cluster",
    ":host",
    ":highest",
    ":lower",
    ":state",
    ":person",
];

fn row(name: &str) -> Uuid {
    let at = ROWS.iter().position(|row| *row == name);
    Uuid::from_u128(at.map_or(0, |at| at as u128 + 1))
}

/// A server that bills its projects, and a new incident or alert OneUptime AI may respond first
/// to: nothing says no.
struct World {
    fixture: Fixture,
    kind: RuleEntity,
    ai: Arc<AiSays>,
    relay: ProjectLlmRelay,
}

/// What ends a reason, so that the next one shows.
enum Ends {
    With(String),
    /// The project's AI service now says that this holds automatic work back.
    AiSays(Option<&'static str>),
}

fn with(statements: &str) -> Ends {
    Ends::With(statements.to_string())
}

impl World {
    async fn new(kind: RuleEntity) -> Result<Option<Self>, Failure> {
        let Some(fixture) = fixture().await? else {
            return Ok(None);
        };
        let ai = Arc::new(AiSays::default());
        let relay = ProjectLlmRelay::new();
        relay.set(ai.clone());
        let world = Self {
            fixture,
            kind,
            ai,
            relay,
        };
        world
            .run(
                r#"INSERT INTO "User" ("_id", version, email, slug)
                       VALUES (:person, 1, 'ada@example.com', 'ada');
                   UPDATE "Project" SET "paymentProviderPlanId" = 'price_growth',
                       "enableAutomaticAlertInvestigation" = TRUE, "enableAutomaticAlertRemediation" = TRUE;
                   INSERT INTO "LlmProvider" (version, "projectId", name, slug, "llmType")
                       VALUES (1, :project, 'Model', 'model', 'OpenAI');
                   INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority)
                       VALUES (:state, 1, :project, 'Offline', 'offline', '#ef4444', 1);
                   INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
                       VALUES (:monitor, 1, :project, 'Checkout API', 'checkout-api', 'API', :state),
                              (:elsewhere, 1, :project, 'Search API', 'search-api', 'API', :state);
                   INSERT INTO "Service" ("_id", version, "projectId", name, slug)
                       VALUES (:service, 1, :project, 'Checkout', 'checkout');
                   INSERT INTO "ServiceLevelObjective" ("_id", version, "projectId", name, slug, "targetPercentage")
                       VALUES (:slo, 1, :project, 'Checkout works', 'checkout-works', 99.9);
                   INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode")
                       VALUES (:cluster, 1, :project, 'production', 'production', 'production', 'Automatic');
                   INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
                       VALUES (1, :project, :cluster, 'connected', now());
                   INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order")
                       VALUES (:state, 1, :project, 'Created', 'created', '#ef4444', 1);
                   INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order")
                       VALUES (:state, 1, :project, 'Created', '#ef4444', 1);"#,
            )
            .await?;
        for kind in KINDS {
            world
                .run_of(
                    kind,
                    r#"INSERT INTO "{kind}Severity" ("_id", version, "projectId", name, slug, color, "order")
                           VALUES (:highest, 1, :project, 'Critical', 'critical', '#ef4444', 1),
                                  (:lower, 1, :project, 'Minor', 'minor', '#f59e0b', 2)"#,
                )
                .await?;
        }
        world.open(kind, ":record", 0).await?;
        world.run(&of_monitor(kind, ":record", ":monitor")).await?;
        world
            .run(
                r#"INSERT INTO "{kind}KubernetesCluster" ({id}, "kubernetesClusterId")
                       VALUES (:record, :cluster)"#,
            )
            .await?;
        Ok(Some(world))
    }

    /// Runs `statements`, in which `{kind}` is the kind of the new record, `{id}` the column
    /// that links a row to one of them, and `:name` a row of [`ROWS`].
    async fn run(&self, statements: &str) -> TestResult {
        self.run_of(self.kind, statements).await
    }

    async fn run_of(&self, kind: RuleEntity, statements: &str) -> TestResult {
        let id = match kind {
            RuleEntity::Incident => r#""incidentId""#,
            RuleEntity::Alert => r#""alertId""#,
        };
        let mut sql = statements
            .replace("{kind}", kind.name())
            .replace("{id}", id)
            .replace(":project", &format!("'{}'", self.fixture.project));
        for name in ROWS {
            sql = sql.replace(name, &format!("'{}'", row(name)));
        }
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&self.fixture.pool)
            .await?;
        Ok(())
    }

    /// A monitoring rule opens a record of `kind`, `minutes` ago, not of the highest severity.
    async fn open(&self, kind: RuleEntity, name: &str, minutes: i64) -> TestResult {
        let statement = match kind {
            RuleEntity::Incident => format!(
                r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt")
                   VALUES ({name}, 1, :project, 'Checkout is slow', 'incident-' || gen_random_uuid(), :state, :lower, now() - interval '{minutes} minutes')"#
            ),
            RuleEntity::Alert => format!(
                r#"INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "createdAt")
                   VALUES ({name}, 1, :project, 'Checkout is slow', :state, :lower, now() - interval '{minutes} minutes')"#
            ),
        };
        self.run_of(kind, &statement).await
    }

    /// OneUptime AI resolved the earlier record of `kind` before its page was due, `hours` ago.
    async fn ai_resolved_earlier(&self, kind: RuleEntity, hours: i64) -> TestResult {
        self.run_of(
            kind,
            &format!(
                r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (version, "projectId", status, "statusMessage", "userNotificationEventType", "triggeredBy{{kind}}Id", "aiHoldOutcome", "createdAt")
                   VALUES (1, :project, 'Completed', 'OneUptime AI resolved it.', '{{kind}} Created', :earlier, 'Resolved by AI', now() - interval '{hours} hours')"#
            ),
        )
        .await
    }

    async fn end(&self, reason: Ends) -> TestResult {
        match reason {
            Ends::With(statements) => self.run(&statements).await,
            Ends::AiSays(blocker) => {
                *self.ai.blocker.lock() = blocker;
                Ok(())
            }
        }
    }

    /// Why OneUptime AI may not respond first to the new record; `None` when it may.
    async fn refusal(&self) -> Option<String> {
        self.refusal_by(FirstResponder::new(self.relay.clone(), Some(plans())))
            .await
    }

    async fn refusal_by(&self, first_responder: FirstResponder) -> Option<String> {
        let (project, record) = (self.fixture.project, row(":record"));
        first_responder
            .refusal(&self.fixture.pool, project, self.kind, record, Utc::now())
            .await
    }
}

/// The plans of a server that bills its projects.
fn plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free,price_free_yearly,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth,price_growth_yearly,9,99,2,0",
        ),
    ])
}

/// The statement that links a record to a monitor.
fn of_monitor(kind: RuleEntity, record: &str, monitor: &str) -> String {
    match kind {
        RuleEntity::Incident => format!(
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ({record}, {monitor})"#
        ),
        RuleEntity::Alert => {
            format!(r#"UPDATE "Alert" SET "monitorId" = {monitor} WHERE "_id" = {record}"#)
        }
    }
}

/// The statements that leave the new record, and the earlier one, with no monitor.
fn of_no_monitor(kind: RuleEntity) -> &'static str {
    match kind {
        RuleEntity::Incident => r#"DELETE FROM "IncidentMonitor""#,
        RuleEntity::Alert => r#"UPDATE "Alert" SET "monitorId" = NULL"#,
    }
}

#[tokio::test]
async fn the_first_of_nodes_reasons_is_given() -> TestResult {
    for kind in KINDS {
        let Some(world) = World::new(kind).await? else {
            return Ok(());
        };
        assert_eq!(world.refusal().await, None, "{kind:?}: nothing says no");

        // Everything says no at once.
        world.open(kind, ":earlier", 23 * 60).await?;
        world.run(&of_monitor(kind, ":earlier", ":monitor")).await?;
        world.ai_resolved_earlier(kind, 23).await?;
        world.run(of_no_monitor(kind)).await?;
        for (kind, burst) in [
            (RuleEntity::Incident, 2),
            (RuleEntity::Alert, 3),
            (RuleEntity::Alert, 4),
        ] {
            world.open(kind, "gen_random_uuid()", burst).await?;
        }
        let severity = match kind {
            RuleEntity::Incident => "incidentSeverityId",
            RuleEntity::Alert => "alertSeverityId",
        };
        world
            .run(&format!(
                r#"UPDATE "{{kind}}" SET "createdByUserId" = :person, "{severity}" = :highest WHERE "_id" = :record;
                   UPDATE "Project" SET "paymentProviderPlanId" = 'price_free', "enableAi" = FALSE,
                       "enableAutomatic{{kind}}Investigation" = FALSE, "enableAutomatic{{kind}}Remediation" = FALSE;
                   UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'RequireApproval'"#
            ))
            .await?;
        world.end(Ends::AiSays(Some(PROVIDER_MISSING))).await?;

        let noun = kind.name().to_lowercase();
        let by_person = match kind {
            RuleEntity::Incident => "A person declared this incident.",
            RuleEntity::Alert => "A person created this alert.",
        };
        let reasons = [
            (
                by_person.to_string(),
                with(r#"UPDATE "{kind}" SET "createdByUserId" = NULL"#),
            ),
            (
                format!("This {noun} has the project's highest severity."),
                Ends::With(format!(
                    r#"UPDATE "{{kind}}" SET "{severity}" = :lower WHERE "_id" = :record"#
                )),
            ),
            (
                "3 other alerts and incidents opened within 5 minutes, which looks like an outage."
                    .to_string(),
                // Two others are no outage, and what opened longer ago does not count.
                with(
                    r#"UPDATE "Incident" SET "createdAt" = now() - interval '6 minutes'
                        WHERE "createdAt" BETWEEN now() - interval '5 minutes' AND now() - interval '1 minute'"#,
                ),
            ),
            (
                "OneUptime AI responds first on the Growth plan and above.".to_string(),
                with(r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_growth_yearly'"#),
            ),
            (
                "OneUptime AI is off for this project.".to_string(),
                with(r#"UPDATE "Project" SET "enableAi" = TRUE"#),
            ),
            (
                format!("OneUptime AI does not investigate new {noun}s in this project."),
                with(r#"UPDATE "Project" SET "enableAutomatic{kind}Investigation" = TRUE"#),
            ),
            (
                "There is no LLM provider OneUptime AI can use.".to_string(),
                Ends::AiSays(Some(INSUFFICIENT_AI_BALANCE)),
            ),
            (
                "The project has no AI credits left.".to_string(),
                Ends::AiSays(Some(PROJECT_DAILY_LIMIT_REACHED)),
            ),
            (
                "The project reached its daily AI limit.".to_string(),
                Ends::AiSays(Some("something_else")),
            ),
            (
                "OneUptime AI may not investigate it now.".to_string(),
                Ends::AiSays(None),
            ),
            (
                format!("Fixing new {noun}s automatically is off."),
                with(r#"UPDATE "Project" SET "enableAutomatic{kind}Remediation" = TRUE"#),
            ),
            (
                NO_MONITOR.to_string(),
                Ends::With(format!(
                    "{}; {}",
                    of_monitor(kind, ":record", ":monitor"),
                    of_monitor(kind, ":earlier", ":monitor")
                )),
            ),
            (
                NO_AGENT.to_string(),
                with(r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'Automatic'"#),
            ),
            (
                format!("OneUptime AI resolved this monitor's last {noun} within 24 hours, and it is back."),
                with(
                    r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "createdAt" = now() - interval '25 hours'"#,
                ),
            ),
        ];
        for (reason, ends) in reasons {
            assert_eq!(world.refusal().await.as_ref(), Some(&reason), "{kind:?}");
            world.end(ends).await?;
        }
        assert_eq!(world.refusal().await, None, "{kind:?}: nothing says no");
    }
    Ok(())
}

#[tokio::test]
async fn a_page_waits_only_for_an_agent_that_fixes_on_its_own_and_is_ready() -> TestResult {
    for kind in KINDS {
        let Some(world) = World::new(kind).await? else {
            return Ok(());
        };
        for (what, statements, reason) in [
            (
                "a cluster that asks before it fixes",
                r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'RequireApproval'"#,
                Some(NO_AGENT),
            ),
            (
                "a rule that fixes on its own, and no agent that does",
                r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", "executionMode", "isEnabled", fixes)
                       VALUES (1, :project, 'Restart', '{kind}', 'FullAuto', TRUE, TRUE)"#,
                Some(NO_AGENT),
            ),
            (
                "a cluster that bypasses approval",
                r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'BypassApproval'"#,
                None,
            ),
            (
                "an agent that is not connected",
                r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'disconnected'"#,
                Some(NO_AGENT),
            ),
            (
                "an agent that may only read",
                r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'connected', posture = '{"allowWrites": false}'"#,
                Some(NO_AGENT),
            ),
            (
                "an agent that may write",
                r#"UPDATE "KubernetesAiAgent" SET posture = '{"allowWrites": true}'"#,
                None,
            ),
            (
                "a cluster that is archived",
                r#"UPDATE "KubernetesCluster" SET "isArchived" = TRUE"#,
                Some(NO_AGENT),
            ),
            (
                "a Docker host whose agent fixes on its own",
                r#"INSERT INTO "DockerHost" ("_id", version, "projectId", name, slug, "hostIdentifier", "aiRemediationMode")
                       VALUES (:host, 1, :project, 'edge-1', 'edge-1', 'edge-1', 'Automatic');
                   INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "connectionStatus", "lastAliveAt", posture)
                       VALUES (1, :project, 'DockerHost', :host, 'connected', now(),
                               '{"resourceType": "DockerHost", "resourceIdentifier": "edge-1", "allowWrites": true}');
                   INSERT INTO "{kind}DockerHost" ({id}, "dockerHostId") VALUES (:record, :host)"#,
                None,
            ),
            (
                "a Docker host whose agent asks before it fixes",
                r#"UPDATE "DockerHost" SET "aiRemediationMode" = 'RequireApproval'"#,
                Some(NO_AGENT),
            ),
        ] {
            world.run(statements).await?;
            assert_eq!(world.refusal().await.as_deref(), reason, "{kind:?}: {what}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_service_or_an_slo_tells_whether_a_fix_worked_too() -> TestResult {
    for kind in KINDS {
        let Some(world) = World::new(kind).await? else {
            return Ok(());
        };
        for (what, statements, reason) in [
            ("nothing linked", of_no_monitor(kind), Some(NO_MONITOR)),
            (
                "a service",
                r#"INSERT INTO "{kind}Service" ({id}, "serviceId") VALUES (:record, :service)"#,
                None,
            ),
            (
                "a service that was deleted",
                r#"UPDATE "Service" SET "deletedAt" = now()"#,
                Some(NO_MONITOR),
            ),
            (
                "an SLO",
                r#"INSERT INTO "{kind}ServiceLevelObjective" ({id}, "serviceLevelObjectiveId") VALUES (:record, :slo)"#,
                None,
            ),
        ] {
            world.run(statements).await?;
            assert_eq!(world.refusal().await.as_deref(), reason, "{kind:?}: {what}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn only_what_ai_resolved_of_the_same_monitor_is_back() -> TestResult {
    for kind in KINDS {
        let Some(world) = World::new(kind).await? else {
            return Ok(());
        };
        let noun = kind.name().to_lowercase();
        let monitor_is_back = format!(
            "OneUptime AI resolved this monitor's last {noun} within 24 hours, and it is back."
        );
        let service_is_back = format!(
            "OneUptime AI resolved a recent {noun} for this service or SLO within 24 hours, and it is back."
        );

        // The other kind of record of the same monitor, and another monitor's of this kind.
        let other_kind = match kind {
            RuleEntity::Incident => RuleEntity::Alert,
            RuleEntity::Alert => RuleEntity::Incident,
        };
        world.open(other_kind, ":earlier", 90).await?;
        world
            .run(&of_monitor(other_kind, ":earlier", ":monitor"))
            .await?;
        world.ai_resolved_earlier(other_kind, 1).await?;
        world.open(kind, ":earlier", 90).await?;
        world
            .run(&of_monitor(kind, ":earlier", ":elsewhere"))
            .await?;
        world.ai_resolved_earlier(kind, 1).await?;
        assert_eq!(
            world.refusal().await,
            None,
            "{kind:?}: OneUptime AI resolved nothing of its own monitor"
        );

        for (what, statements, reason) in [
            (
                "of its own monitor",
                of_monitor(kind, ":earlier", ":monitor"),
                Some(&monitor_is_back),
            ),
            (
                "people were paged after all",
                r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "aiHoldOutcome" = 'Handed off'"#
                    .to_string(),
                None,
            ),
            (
                "of the same service, neither with a monitor",
                format!(
                    r#"{};
                       UPDATE "OnCallDutyPolicyExecutionLog" SET "aiHoldOutcome" = 'Resolved by AI';
                       INSERT INTO "{{kind}}Service" ({{id}}, "serviceId") VALUES (:record, :service), (:earlier, :service)"#,
                    of_no_monitor(kind)
                ),
                Some(&service_is_back),
            ),
            (
                "of another service",
                r#"DELETE FROM "{kind}Service" WHERE {id} = :earlier"#.to_string(),
                None,
            ),
            (
                "of the same SLO",
                r#"INSERT INTO "{kind}ServiceLevelObjective" ({id}, "serviceLevelObjectiveId") VALUES (:record, :slo), (:earlier, :slo)"#
                    .to_string(),
                Some(&service_is_back),
            ),
        ] {
            world.run(&statements).await?;
            assert_eq!(world.refusal().await.as_ref(), reason, "{kind:?}: {what}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn nobody_waits_when_a_check_cannot_be_made() -> TestResult {
    let Some(world) = World::new(RuleEntity::Incident).await? else {
        return Ok(());
    };
    for plan in ["NULL", "'price_of_another_server'"] {
        world
            .run(&format!(
                r#"UPDATE "Project" SET "paymentProviderPlanId" = {plan}"#
            ))
            .await?;
        assert_eq!(
            world.refusal().await.as_deref(),
            Some(CHECK_FAILED),
            "{plan}"
        );
    }
    let bills_nobody = FirstResponder::new(world.relay.clone(), None);
    assert_eq!(
        world.refusal_by(bills_nobody.clone()).await,
        None,
        "a server that bills nobody does not ask for a plan"
    );
    assert_eq!(
        world.refusal_by(FirstResponder::default()).await.as_deref(),
        Some("There is no LLM provider OneUptime AI can use."),
        "a server without the AI service"
    );
    world
        .run(r#"UPDATE "Incident" SET "deletedAt" = now()"#)
        .await?;
    assert_eq!(
        world.refusal_by(bills_nobody).await.as_deref(),
        Some(CHECK_FAILED),
        "the record is gone"
    );
    Ok(())
}
