//! A record that is created already acknowledged or resolved (#17433): somebody is on it, or it is
//! over. Nobody is paged about it. Its feed says so once, with every policy that was not run, and
//! it lists the policies of its on-call rules all the same.

use crate::on_call_world::{
    policies_json, run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, PROJECT,
};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceMessaging, WorkspaceType};
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_workers::RecordOnCallPolicyStarter;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// The states in which a record can be created that nobody is paged about, and what its feed
/// calls them.
const HANDLED: [(State, &str); 2] = [
    (State::Acknowledged, "acknowledged"),
    (State::Resolved, "resolved"),
];

const fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Incident => "incident",
        Kind::Alert => "alert",
        Kind::IncidentEpisode | Kind::AlertEpisode => "episode",
    }
}

/// Creates a critical record in `state`, with `policies` picked for it.
async fn create_in(
    w: &OnCallWorld,
    kind: Kind,
    state: State,
    policies: &[Uuid],
) -> TestResult<Uuid> {
    let record = json!({
        "projectId": PROJECT,
        "title": "Checkout down",
        kind.severity_column(): kind.severity(Severity::Critical),
        kind.state_column(): kind.state(state),
        "onCallDutyPolicies": policies_json(policies),
    });
    w.create_row(kind.table(), record).await
}

/// What the feed of a record says of its policies, about which nobody was paged.
async fn feed_of(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    w.settle().await;
    w.run_job(5).await?;
    let runs = w.runs(kind, record).await?;
    assert!(runs.is_empty(), "{kind:?}: {runs:?}");
    w.feed(kind, record).await
}

/// The policies the record lists, by name.
async fn listed(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let table = kind.table();
    let column = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT policy."name" FROM "{table}OnCallDutyPolicy" listed
           JOIN "OnCallDutyPolicy" policy ON policy."_id" = listed."onCallDutyPolicyId"
           WHERE listed."{column}" = $1 ORDER BY policy."name""#
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// What the feed of a record says that its on-call rules did.
async fn rules_in_feed(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let table = kind.table();
    let column = format!("{}{}", table[..1].to_lowercase(), &table[1..]);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "feedInfoInMarkdown" FROM "{table}Feed"
           WHERE "{column}Id" = $1 AND "{column}FeedEventType" = 'OnCallRuleExecuted'
           ORDER BY "postedAt""#
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?)
}

/// The job that follows a new record, run once more.
async fn follow_up(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    FollowUpPaging::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        RecordFeeds::default(),
        w.run_feed.clone(),
    )
    .start_policies_for_record(kind.table(), PROJECT, record)
    .await?;
    Ok(())
}

/// The feed names the policies that were picked, that a rule adds and that a rule pages as
/// observers. The record lists those that a rule adds, and its feed says which rule did. That
/// nobody was paged is not posted in the project's Slack.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_is_paged_about_a_record_created_handled_and_its_feed_says_so() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let slack = Arc::new(RecordedChannels::connected_to(
        vec![WorkspaceType::Slack],
        Vec::new(),
    ));
    w.chats
        .fill(Arc::clone(&slack) as Arc<dyn WorkspaceMessaging>);
    let picked = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let of_rule = w.policy("Database", &[(&[ADA], 30)]).await?;
    let of_observers = w.policy("Auditors", &[(&[ADA], 30)]).await?;
    for kind in Kind::ALL {
        for (state, stage) in HANDLED {
            let record = create_in(&w, kind, state, &[]).await?;
            let nothing: [&str; 0] = [];
            assert_eq!(feed_of(&w, kind, record).await?, nothing, "{kind:?}");

            let record = create_in(&w, kind, state, &[picked]).await?;
            let said = format!(
                "📞 **No one was paged.** This {} was created already {stage}, so its on-call policy **Payments** was not run.",
                noun(kind)
            );
            assert_eq!(feed_of(&w, kind, record).await?, [said], "{kind:?}");
        }

        let (now, critical) = ("Right Away", Severity::Critical);
        w.on_call_rule(kind, "Critical", now, critical, &[of_rule])
            .await?;
        let informs = w
            .on_call_rule(kind, "Keep informed", now, critical, &[of_observers])
            .await?;
        let as_observers = format!(
            r#"UPDATE "{}OnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{informs}'"#,
            kind.table()
        );
        run_sql(&w.pool, as_observers).await?;
        for (state, stage) in HANDLED {
            let record = create_in(&w, kind, state, &[picked]).await?;
            let said = format!(
                "📞 **No one was paged.** This {} was created already {stage}, so its on-call policies **Payments**, **Database** and **Auditors** were not run.",
                noun(kind)
            );
            assert_eq!(feed_of(&w, kind, record).await?, [said], "{kind:?}");
            assert_eq!(
                listed(&w, kind, record).await?,
                ["Database", "Payments"],
                "{kind:?}"
            );
            let of_rules = rules_in_feed(&w, kind, record).await?;
            assert_eq!(of_rules.len(), 1, "{kind:?}: {of_rules:?}");
            let attached = format!(
                "** **Critical**\n\nAttached the following on-call policy to the {}:\n- Database",
                noun(kind)
            );
            assert!(of_rules[0].ends_with(&attached), "{kind:?}: {of_rules:?}");
        }
    }
    // Slack hears that the incident is over, and of nothing that was not done.
    let record = create_in(&w, Kind::Incident, State::Acknowledged, &[picked]).await?;
    w.move_to(Kind::Incident, record, State::Resolved, &signed_in(ADA))
        .await?;
    w.settle().await;
    let posted = format!("{:?}", slack.posted());
    assert!(posted.contains("Resolved"), "{posted}");
    assert!(!posted.contains("No one was paged"), "{posted}");
    Ok(())
}

/// A record that was over before it was recorded is not investigated, and its AI card says that
/// this is why. One that is only acknowledged goes the way of every other new record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_created_resolved_says_why_it_is_not_investigated() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let on = format!(
        r#"UPDATE "Project" SET "enableAutomaticIncidentInvestigation" = TRUE,
                  "enableAutomaticAlertInvestigation" = TRUE WHERE "_id" = '{PROJECT}'"#
    );
    run_sql(&w.pool, on).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let mut whys = Vec::new();
        for state in [State::Resolved, State::Acknowledged] {
            let record = create_in(&w, kind, state, &[]).await?;
            w.settle().await;
            let why: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "aiInvestigationDecision"->>'code' FROM "{}" WHERE "_id" = $1"#,
                kind.table()
            )))
            .bind(record)
            .fetch_one(&w.pool)
            .await?;
            whys.push(why);
        }
        assert_eq!(whys[0].as_deref(), Some("created_resolved"), "{kind:?}");
        assert_ne!(whys[1].as_deref(), Some("created_resolved"), "{kind:?}");
    }
    Ok(())
}

/// A server that stopped before it wrote the line has it written by the job that follows, and
/// nobody reads it twice. It is what the record was created as that counts: one that was resolved
/// since still says it, and one that was taken after it was opened never does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_line_is_written_once_whoever_writes_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    for kind in Kind::ALL {
        let record = create_in(&w, kind, State::Acknowledged, &[policy]).await?;
        let said = feed_of(&w, kind, record).await?;
        assert_eq!(said.len(), 1, "{kind:?}: {said:?}");
        follow_up(&w, kind, record).await?;
        assert_eq!(feed_of(&w, kind, record).await?, said, "{kind:?}");

        let table = kind.table();
        let column = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
        run_sql(
            &w.pool,
            format!(
                r#"DELETE FROM "{table}Feed" WHERE "{column}" = '{record}';
                   UPDATE "{table}" SET "onCallPoliciesStartedAt" = NULL WHERE "_id" = '{record}'"#
            ),
        )
        .await?;
        w.move_to(kind, record, State::Resolved, &signed_in(ADA))
            .await?;
        for _ in 0..2 {
            follow_up(&w, kind, record).await?;
            assert_eq!(feed_of(&w, kind, record).await?, said, "{kind:?}");
        }

        let taken = w.open(kind, Severity::Critical, &[policy]).await?;
        w.settle().await;
        w.move_to(kind, taken, State::Acknowledged, &signed_in(ADA))
            .await?;
        w.settle().await;
        follow_up(&w, kind, taken).await?;
        let entries = w.feed(kind, taken).await?;
        assert!(
            !entries
                .iter()
                .any(|entry| entry.contains("No one was paged")),
            "{kind:?}: {entries:?}"
        );
    }
    Ok(())
}

/// A grouping rule has the episode paged about instead of the alert. That is not why nobody is
/// paged about an alert that was created already acknowledged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quiet_alert_created_handled_says_that_it_was_handled() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "AlertGroupingRule" ("version", "projectId", "name", "priority",
                   "isEnabled", "enableTimeWindow", "timeWindowMinutes", "suppressAlertNotifications")
               VALUES (1, '{PROJECT}', 'Group all', 1, TRUE, TRUE, 30, TRUE)"#
        ),
    )
    .await?;
    let alert = create_in(&w, Kind::Alert, State::Acknowledged, &[policy]).await?;
    assert_eq!(
        feed_of(&w, Kind::Alert, alert).await?,
        ["📞 **No one was paged.** This alert was created already acknowledged, so its on-call policy **Payments** was not run."]
    );
    Ok(())
}
