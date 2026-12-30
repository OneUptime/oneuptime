//! One investigation for the alerts of a storm (#17977): what its model is told of them, and
//! what people read of it on each alert and in chat.

use super::chat_products::{in_every_product, places, ChatProducts, PRODUCTS};
use super::{Failure, NewAlert, ScriptedModel, Step, TestResult, World};
use ou_ai::InvestigationTriggerOutcome;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use serde_json::json;
use uuid::Uuid;

/// A monitor that fires for one host after another.
struct Hosts {
    world: World,
    monitor: Uuid,
}

impl Hosts {
    async fn new() -> Result<Option<Self>, Failure> {
        let Some(world) = World::new().await? else {
            return Ok(None);
        };
        sqlx::query(
            r#"UPDATE "Project" SET "enableAutomaticAlertInvestigation" = TRUE WHERE "_id" = $1"#,
        )
        .bind(world.project)
        .execute(&world.pool)
        .await?;
        let monitor = sqlx::query_scalar(
            r#"WITH status AS (
                   INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
                   VALUES (1, $1, 'Operational', 'operational', '#22c55e', 1) RETURNING "_id")
               INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               SELECT 1, $1, 'Hosts', 'hosts', 'Metrics', "_id" FROM status RETURNING "_id""#,
        )
        .bind(world.project)
        .fetch_one(&world.pool)
        .await?;
        Ok(Some(Self { world, monitor }))
    }

    /// Opens the alert of a host: `ALT-1`, `ALT-2` and so on. Without one, of no series.
    async fn opens(&self, host: Option<&str>) -> Result<NewAlert, Failure> {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Alert" (version, "projectId", title, "alertNumber",
                   "alertNumberWithPrefix", "currentAlertStateId", "alertSeverityId", "monitorId",
                   "createdCriteriaId", "seriesFingerprint", "seriesLabels")
               SELECT 1, $1, 'Out of memory', number, 'ALT-' || number, state."_id",
                      severity."_id", $2, 'memory', $3, $4
                 FROM "AlertState" state, "AlertSeverity" severity,
                      (SELECT count(*)::int + 1 AS number FROM "Alert" WHERE "projectId" = $1) next
                WHERE state."projectId" = $1 AND severity."projectId" = $1
               RETURNING "_id""#,
        )
        .bind(self.world.project)
        .bind(self.monitor)
        .bind(host)
        .bind(host.map(|host| json!({ "host.name": host })))
        .fetch_one(&self.world.pool)
        .await?;
        Ok(NewAlert {
            pool: self.world.pool.clone(),
            project: self.world.project,
            record: self.world.record(WorkspaceEventType::Alert, id),
        })
    }

    /// Opens the alert of a host and has it investigated: the alert, and its run.
    async fn fires_first_for(
        &self,
        host: Option<&str>,
    ) -> Result<(WorkspaceRecord, Uuid), Failure> {
        let alert = self.opens(host).await?;
        match alert.arrives().await? {
            InvestigationTriggerOutcome::Queued { run_id } => Ok((alert.record, run_id)),
            other => Err(format!("not investigated: {other:?}").into()),
        }
    }

    /// Opens the alert of another host, which joins the investigation `run`.
    async fn fires_for(&self, host: Option<&str>, run: Uuid) -> Result<WorkspaceRecord, Failure> {
        let alert = self.opens(host).await?;
        match alert.arrives().await? {
            InvestigationTriggerOutcome::Covered {
                covering_run_id, ..
            } if covering_run_id == run => Ok(alert.record),
            other => Err(format!("it did not join: {other:?}").into()),
        }
    }

    /// The analysis on an alert's timeline, which has one.
    async fn analysis_of(&self, alert: &WorkspaceRecord) -> Result<String, Failure> {
        let mut analyses = self.world.analyses_of(alert).await?;
        match (analyses.pop(), analyses.is_empty()) {
            (Some((analysis, _)), true) => Ok(analysis),
            _ => Err("not one analysis".into()),
        }
    }

    async fn count(&self, sql: &'static str) -> Result<i64, Failure> {
        Ok(sqlx::query_scalar(sql)
            .bind(self.world.project)
            .fetch_one(&self.world.pool)
            .await?)
    }

    async fn change(&self, sql: &'static str, alert: &WorkspaceRecord) -> TestResult {
        sqlx::query(sql)
            .bind(&alert.id)
            .execute(&self.world.pool)
            .await?;
        Ok(())
    }
}

/// The text that a call sent the model last, after everything else.
fn told_last(model: &ScriptedModel, call: usize) -> String {
    let asked = model.asked.lock();
    let last = asked.get(call).and_then(|messages| messages.last());
    last.map(|message| message.content.clone())
        .unwrap_or_default()
}

fn alerts_named(text: &str) -> usize {
    text.lines()
        .filter(|line| line.starts_with("- Alert ALT-"))
        .count()
}

const PRIVATE: &str = r#"UPDATE "Alert" SET "isPrivate" = TRUE WHERE "_id" = $1::uuid"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_storm_of_fifty_alerts_is_one_message_in_every_chat_product() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let chat = ChatProducts::connect(&hosts.world).await?;
    let (first, run) = hosts.fires_first_for(Some("web-1")).await?;
    let mut others = Vec::new();
    for number in 2..=50 {
        let host = format!("web-{number}");
        others.push((hosts.fires_for(Some(&host), run).await?, host));
    }
    // Every alert's updates go to a channel for the alerts of the project.
    let alerts: Vec<&WorkspaceRecord> = others
        .iter()
        .map(|(alert, _)| alert)
        .chain([&first])
        .collect();
    chat.give_channels(&alerts, &PRODUCTS, "alerts", "AI")
        .await?;
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    hosts.world.work_off(run, &model).await?;

    let posted = chat.take().await;
    assert_eq!(places(&posted), in_every_product("alerts"), "{posted:#?}");
    let own = hosts.analysis_of(&first).await?;
    assert!(!own.contains("**Covered**"), "{own}");
    for (alert, host) in &others {
        let analysis = hosts.analysis_of(alert).await?;
        let (heading, rest) = own.split_once("\n\n").ok_or("a heading")?;
        assert_eq!(
            analysis,
            format!("{heading}\n\n**Covered** by the investigation of alert ALT-1, which looked at this alert's series `Host: {host}` along with the other series it covers. The report below says which findings hold for which series.\n\n{rest}")
        );
    }
    let notes = r#"SELECT count(*) FROM "AlertInternalNote" WHERE "projectId" = $1"#;
    assert_eq!(hosts.count(notes).await?, 0);

    // Its model knew of all of them when it began, and what to do with them.
    let question = told_last(&model, 0);
    assert_eq!(alerts_named(&question), 49);
    assert!(
        question.contains("This alert's own series is \"Host: web-1\"."),
        "{question}"
    );
    let instructed = model.asked.lock()[0][0]
        .content
        .contains("## Several series");
    assert!(instructed);
    assert!(!told_last(&model, 1).contains("More alerts joined"));
    let recordings = r#"SELECT count(*) FROM "AIRunRecording" WHERE "projectId" = $1"#;
    assert_eq!(hosts.count(recordings).await?, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_that_joins_while_the_model_works_is_named_before_its_next_step() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let (_, run) = hosts.fires_first_for(Some("web-1")).await?;
    let late = hosts.opens(Some("web-2")).await?;
    let read = || Step::Tool("query_incidents", json!({}));
    let script = [Step::Meanwhile(late.clone()), read(), read()];
    let model = ScriptedModel::following(script, "NO_CODE_FIX");
    hosts.world.work_off(run, &model).await?;

    assert!(!told_last(&model, 0).contains("web-2"));
    let told = told_last(&model, 1);
    assert!(
        told.starts_with("More alerts joined this investigation while you worked"),
        "{told}"
    );
    assert!(told.contains("\n- Alert ALT-2: series \"Host: web-2\"\n"));
    assert!(told.contains("\n## Several series\n"));
    // Once.
    assert!(!told_last(&model, 2).contains("web-2"));
    let analysis = hosts.analysis_of(&late.record).await?;
    assert!(
        analysis.contains("which looked at this alert's series `Host: web-2` along with"),
        "{analysis}"
    );
    // A replay could not be told of it at that moment.
    let recordings = r#"SELECT count(*) FROM "AIRunRecording" WHERE "projectId" = $1"#;
    assert_eq!(hosts.count(recordings).await?, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_that_joins_while_the_report_is_written_reads_that_it_came_too_late() -> TestResult
{
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let (_, run) = hosts.fires_first_for(Some("web-1")).await?;
    let late = hosts.opens(Some("web-2")).await?;
    let script = [
        Step::Tool("query_incidents", json!({})),
        Step::Meanwhile(late.clone()),
    ];
    let model = ScriptedModel::following(script, "NO_CODE_FIX");
    hosts.world.work_off(run, &model).await?;

    let analysis = hosts.analysis_of(&late.record).await?;
    assert!(
        analysis.contains("**Covered** by the investigation of alert ALT-1, which was writing its report when this alert's series `Host: web-2` joined it: the findings below are about the other series it covers. To look into this alert on its own, ask OneUptime AI."),
        "{analysis}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_storm_is_named_fifty_alerts_at_a_time() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let (_, run) = hosts.fires_first_for(Some("web-1")).await?;
    for number in 2..=111 {
        hosts.fires_for(Some(&format!("web-{number}")), run).await?;
    }
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    hosts.world.work_off(run, &model).await?;
    // Fifty in the question, and fifty more before the first step.
    assert_eq!(alerts_named(&told_last(&model, 0)), 100);
    assert_eq!(alerts_named(&told_last(&model, 1)), 10);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_of_the_same_series_is_told_that_the_report_is_about_it() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    for (host, lead) in [
        (Some("web-1"), Some("**Covered** by the investigation of alert ALT-1, which is about this alert's series too: `Host: web-1`.\n\n")),
        (None, None),
    ] {
        let (first, run) = hosts.fires_first_for(host).await?;
        let again = hosts.fires_for(host, run).await?;
        let model = ScriptedModel::that_reads("NO_CODE_FIX");
        hosts.world.work_off(run, &model).await?;
        assert_eq!(alerts_named(&told_last(&model, 0)), 0);
        let analysis = hosts.analysis_of(&again).await?;
        assert!(analysis.contains(lead.unwrap_or_default()), "{analysis}");
        assert_eq!(
            analysis.replace(lead.unwrap_or_default(), ""),
            hosts.analysis_of(&first).await?
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_that_became_private_is_neither_named_nor_told() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let (_, run) = hosts.fires_first_for(Some("web-1")).await?;
    let private = hosts.fires_for(Some("payroll-1"), run).await?;
    let public = hosts.fires_for(Some("web-2"), run).await?;
    hosts.change(PRIVATE, &private).await?;
    let model = ScriptedModel::that_reads("NO_CODE_FIX");
    hosts.world.work_off(run, &model).await?;
    for messages in model.asked.lock().iter() {
        assert!(messages
            .iter()
            .all(|message| !message.content.contains("payroll")));
    }
    assert!(hosts.world.analyses_of(&private).await?.is_empty());
    hosts.analysis_of(&public).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_stays_with_its_alert_once_others_do_not_read_the_same() -> TestResult {
    let hosts = ou_testkit::or_skip!(Hosts::new().await?);
    let narrowed = r#"WITH team AS (
                          INSERT INTO "Team" (version, "projectId", name, slug)
                          SELECT 1, "projectId", 'Restricted', 'restricted' FROM "Alert"
                           WHERE "_id" = $1::uuid
                          RETURNING "_id", "projectId")
                      INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, scope, "isBlockPermission")
                      SELECT 1, "projectId", "_id", 'ReadAlert', 'Owned', FALSE FROM team"#;
    for (host, change) in [("web-1", PRIVATE), ("web-2", narrowed)] {
        let (first, run) = hosts.fires_first_for(Some(host)).await?;
        let other = hosts.fires_for(Some("web-3"), run).await?;
        hosts.change(change, &first).await?;
        let model = ScriptedModel::that_reads("NO_CODE_FIX");
        hosts.world.work_off(run, &model).await?;
        hosts.analysis_of(&first).await?;
        assert!(hosts.world.analyses_of(&other).await?.is_empty());
    }
    Ok(())
}
