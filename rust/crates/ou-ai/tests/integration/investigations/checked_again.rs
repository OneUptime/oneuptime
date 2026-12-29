//! The second look at an incident, after an alert opened on its infrastructure (#17972): what its
//! model is told, and what people read of why OneUptime AI looked again.

use super::chat_products::{in_every_product, places, ChatProducts, PRODUCTS};
use super::{Failure, NewAlert, ScriptedModel, Step, TestResult, World, REPORT};
use ou_ai::analysis_metrics::{install_analysis_metrics, AnalysisMetrics};
use ou_ai::check_incidents_again;
use ou_db_pg::workspace_messaging::WorkspaceRecord;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use uuid::Uuid;

const ALERT_TITLE: &str = "[Host] High CPU Utilization (>80%) - web-1";

/// An incident declared two minutes ago on a host.
struct Outage {
    world: World,
    host: Uuid,
    incident: WorkspaceRecord,
}

impl Outage {
    async fn new() -> Result<Option<Self>, Failure> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        let host = sqlx::query_scalar(
            r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
               VALUES (1, $1, 'web-1', 'web-1', 'web-1') RETURNING "_id""#,
        )
        .bind(world.project)
        .fetch_one(&world.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "Project" SET "enableAutomaticIncidentInvestigation" = TRUE WHERE "_id" = $1"#,
        )
        .bind(world.project)
        .execute(&world.pool)
        .await?;
        let incident = world.incident("Checkout is down", false).await?;
        let outage = Self {
            world,
            host,
            incident,
        };
        outage.put_on_the_host(&outage.incident, "Incident").await?;
        outage
            .change(
                &outage.incident,
                r#"UPDATE "Incident" SET "createdAt" = now() - interval '2 minutes'
                    WHERE "_id" = $1::uuid"#,
            )
            .await?;
        Ok(Some(outage))
    }

    async fn put_on_the_host(&self, record: &WorkspaceRecord, kind: &str) -> TestResult {
        let column = format!("{}Id", kind.to_lowercase());
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{kind}Host" ("{column}", "hostId") VALUES ($1::uuid, $2)"#
        )))
        .bind(&record.id)
        .bind(self.host)
        .execute(&self.world.pool)
        .await?;
        Ok(())
    }

    /// An alert that opens on the host now.
    async fn alert(&self) -> Result<NewAlert, Failure> {
        let record = self.world.alert(ALERT_TITLE).await?;
        self.put_on_the_host(&record, "Alert").await?;
        Ok(NewAlert {
            pool: self.world.pool.clone(),
            project: self.world.project,
            record,
        })
    }

    async fn change(&self, record: &WorkspaceRecord, sql: &'static str) -> TestResult {
        sqlx::query(sql)
            .bind(&record.id)
            .execute(&self.world.pool)
            .await?;
        Ok(())
    }

    /// The incident's second looks: each one's run, and the alert it is for.
    async fn second_looks(&self) -> Result<Vec<(Uuid, String)>, Failure> {
        Ok(sqlx::query_as(
            r#"SELECT "_id", "followUpForAlertId"::text FROM "AIRun"
                WHERE "triggeredByIncidentId" = $1::uuid AND "followUpForAlertId" IS NOT NULL"#,
        )
        .bind(&self.incident.id)
        .fetch_all(&self.world.pool)
        .await?)
    }

    /// Has an alert open on the host after the first analysis: the alert, and the second look.
    async fn is_looked_at_again(&self) -> Result<(NewAlert, Uuid), Failure> {
        let first = ScriptedModel::that_reads("NO_CODE_FIX");
        self.world.investigate(&self.incident, &first).await?;
        assert_eq!(self.second_looks().await?, []);
        let alert = self.alert().await?;
        let id = Uuid::parse_str(&alert.record.id)?;
        let queued = check_incidents_again(&self.world.pool, None, self.world.project, id).await?;
        match queued[..] {
            [run] => Ok((alert, run)),
            _ => Err(format!("not one second look: {queued:?}").into()),
        }
    }

    /// What the run's activity says beside what its tools read, in order.
    async fn activity(&self, run: Uuid) -> Result<Vec<Value>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "resultSummary" FROM "AIRunEvent"
                WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog' ORDER BY sequence"#,
        )
        .bind(run)
        .fetch_all(&self.world.pool)
        .await?)
    }
}

/// What the investigation's model was asked first.
fn question(model: &Arc<ScriptedModel>) -> String {
    let asked = model.asked.lock();
    let last = asked.first().and_then(|messages| messages.last());
    last.map(|message| message.content.clone())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_look_says_everywhere_which_alert_it_is_for() -> TestResult {
    let outage = ou_testkit::or_skip!(Outage::new().await?);
    let chat = ChatProducts::connect(&outage.world).await?;
    chat.give_channels(&[&outage.incident], &PRODUCTS, "findings", "AI")
        .await?;
    let (_, run) = outage.is_looked_at_again().await?;
    for message in chat.take().await {
        assert!(!message.body.contains("Checked again"), "{message:?}");
    }
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    outage.world.work_off(run, &model).await?;

    // Its model reads it before the incident.
    let asked = question(&model);
    let (_, told) = asked
        .split_once("# Why you are checking again\n")
        .ok_or("it was not told why")?;
    let said = "OneUptime AI already investigated this incident (its analysis finished ";
    assert!(told.starts_with(said), "{told}");
    for said in [
        "Since then, alert ALR-7 \"[Host] High CPU Utilization (>80%) - web-1\" opened on Host \"web-1\" at ",
        ", 2 minutes after this incident. Its severity is Critical.",
        "Checkout is down",
    ] {
        assert!(told.contains(said), "no {said:?} in {told}");
    }
    let activity = outage.activity(run).await?;
    assert_eq!(
        activity.first(),
        Some(&json!({
            "message": "Checking again: alert ALR-7 opened on host web-1 after the first analysis",
            "severity": "Info",
            "followUpCheck": {
                "alertNumber": 7, "alertNumberWithPrefix": "ALR-7", "resourceKind": "Host",
                "resourceName": "web-1", "minutesAfterIncident": 2,
            },
        }))
    );

    // People read it first of all, on the timeline, in the internal note and in chat.
    let why = "**Checked again** after alert ALR-7 opened on host web-1, 2 minutes after this incident was declared: \\[Host\\] High CPU Utilization (>80%) - web-1.";
    let start = format!("## 🧠 AI — Automated Root Cause Analysis\n\n{why}\n\n{REPORT}");
    let analyses = outage.world.analyses_of(&outage.incident).await?;
    let [(first, _), (second, of_run)] = &analyses[..] else {
        return Err(format!("not two analyses: {analyses:?}").into());
    };
    assert!(!first.contains("Checked again"), "{first}");
    assert!(second.starts_with(&start), "{second}");
    assert_eq!(*of_run, Some(run));
    let notes: Vec<String> = sqlx::query_scalar(
        r#"SELECT note FROM "IncidentInternalNote" WHERE "incidentId" = $1::uuid
            ORDER BY "createdAt""#,
    )
    .bind(&outage.incident.id)
    .fetch_all(&outage.world.pool)
    .await?;
    assert_eq!(notes, [first.clone(), second.clone()]);

    let posted = chat.take().await;
    assert_eq!(places(&posted), in_every_product("findings"), "{posted:#?}");
    for message in &posted {
        assert!(message.body.contains("Checked again"), "{message:?}");
    }
    let slack = posted.iter().find(|message| message.product == "Slack");
    let slack: Value = serde_json::from_str(&slack.ok_or("nothing in Slack")?.body)?;
    assert_eq!(
        slack["text"],
        "🧠 AI — Automated Root Cause Analysis: Checked again after alert ALR-7 opened on host web-1, 2 minutes after this incident was declared: [Host] High CPU Utilization (&gt;80%) - web-1."
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_that_opens_while_the_first_analysis_is_made_has_a_second_one_follow() -> TestResult
{
    let outage = ou_testkit::or_skip!(Outage::new().await?);
    let (private, first, second) = (
        outage.alert().await?,
        outage.alert().await?,
        outage.alert().await?,
    );
    let hidden = r#"UPDATE "Alert" SET "isPrivate" = TRUE WHERE "_id" = $1::uuid"#;
    outage.change(&private.record, hidden).await?;
    let model = ScriptedModel::following(
        [
            Step::Opens(private),
            Step::Opens(first.clone()),
            Step::Tool("query_incidents", json!({})),
            Step::Opens(second.clone()),
        ],
        "NO_CODE_FIX",
    );
    outage.world.investigate(&outage.incident, &model).await?;
    // The first that everyone who may see the incident may read.
    let second_looks = outage.second_looks().await?;
    let [(run, alert)] = &second_looks[..] else {
        return Err(format!("not one second look: {second_looks:?}").into());
    };
    assert_eq!(*alert, first.record.id);

    // It is the last one, whatever opens while it is made.
    let model = ScriptedModel::following([Step::Opens(second)], "NO_CODE_FIX");
    outage.world.work_off(*run, &model).await?;
    assert_eq!(outage.second_looks().await?, second_looks);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_look_names_no_alert_that_a_reader_may_not_see_by_now() -> TestResult {
    let outage = ou_testkit::or_skip!(Outage::new().await?);
    let (alert, run) = outage.is_looked_at_again().await?;
    let hidden = r#"UPDATE "Alert" SET "isPrivate" = TRUE WHERE "_id" = $1::uuid"#;
    outage.change(&alert.record, hidden).await?;
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    outage.world.work_off(run, &model).await?;

    assert!(!question(&model).contains("ALR-7"));
    for event in outage.activity(run).await? {
        assert_eq!(event.get("followUpCheck"), None, "{event}");
    }
    let analyses = outage.world.analyses_of(&outage.incident).await?;
    assert_eq!(analyses.len(), 2);
    for (analysis, _) in &analyses {
        assert!(!analysis.contains("Checked again"), "{analysis}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_look_asks_no_rule_to_fix_the_incident() -> TestResult {
    let outage = ou_testkit::or_skip!(Outage::new().await?);
    let decisions = || async {
        sqlx::query_scalar::<_, String>(
            r#"SELECT stage FROM "AutoRemediationDecision" WHERE "incidentId" = $1::uuid"#,
        )
        .bind(&outage.incident.id)
        .fetch_all(&outage.world.pool)
        .await
    };
    let (_, run) = outage.is_looked_at_again().await?;
    // They were asked when the first one was over.
    assert_eq!(decisions().await?, ["Evaluated"]);
    // OneUptime made the decision, and the second look.
    let made_by: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "createdByActorType" FROM "AutoRemediationDecision" WHERE "incidentId" = $1::uuid
           UNION ALL
           SELECT "createdByActorType" FROM "AIRun" WHERE "_id" = $2"#,
    )
    .bind(&outage.incident.id)
    .bind(run)
    .fetch_all(&outage.world.pool)
    .await?;
    let oneuptime = Some("System".to_string());
    assert_eq!(made_by, [oneuptime.clone(), oneuptime]);
    let waits = r#"UPDATE "AutoRemediationDecision" SET stage = 'WaitingForInvestigation'
                    WHERE "incidentId" = $1::uuid"#;
    outage.change(&outage.incident, waits).await?;
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    outage.world.work_off(run, &model).await?;
    assert_eq!(decisions().await?, ["WaitingForInvestigation"]);
    Ok(())
}

/// What is told to the metrics: each incident whose analysis was posted, and its project.
#[derive(Debug, Default)]
struct Measured(Mutex<Vec<(Uuid, Uuid)>>);

impl AnalysisMetrics for Measured {
    fn incident_analysed(&self, project_id: Uuid, incident_id: Uuid) {
        self.0.lock().push((project_id, incident_id));
    }
}

/// `oneuptime.incident.time-to-rca` says how long an incident waited for its analysis (#17978).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn how_long_an_incident_waited_is_measured_at_its_first_analysis_alone() -> TestResult {
    let outage = ou_testkit::or_skip!(Outage::new().await?);
    let measured = Arc::new(Measured::default());
    assert!(install_analysis_metrics(
        Arc::clone(&measured) as Arc<dyn AnalysisMetrics>
    ));
    let of_the_project = || {
        let measured = measured.0.lock();
        let incidents = measured
            .iter()
            .filter(|(project, _)| *project == outage.world.project);
        incidents
            .map(|(_, incident)| incident.to_string())
            .collect::<Vec<_>>()
    };
    let (alert, run) = outage.is_looked_at_again().await?;
    assert_eq!(of_the_project(), std::slice::from_ref(&outage.incident.id));

    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    outage.world.work_off(run, &model).await?;
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    outage.world.investigate(&alert.record, &model).await?;
    let analyses = outage.world.analyses_of(&outage.incident).await?;
    assert_eq!(analyses.len(), 2);
    assert_eq!(of_the_project(), std::slice::from_ref(&outage.incident.id));
    Ok(())
}
