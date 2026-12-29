//! A grouping rule that waits for several alerts or incidents opens its episode, and pages, once
//! that many of them are ongoing (#17459). One that is over does not count, and with the rule's
//! time window on only those count that each came within it of the next.

use crate::grouping_rule_episodes_pg::{create, execute, on_a_deep_stack, seed, service};
use crate::rule_patterns_pg::{a_project, row};
use serde_json::json;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The two that came before the one that arrives now, each by its state and how many minutes ago
/// it came.
type Before = [(&'static str, i64); 2];

/// Those that came before; the rule's time window in minutes; and how many are in the episode
/// then, none when none opens.
const CASES: [(Before, Option<i64>, i64); 8] = [
    // A monitor that fails and recovers is one at a time, also in a state after resolved.
    ([("Resolved", 50), ("Resolved", 25)], None, 0),
    ([("Closed", 50), ("Created", 25)], None, 0),
    ([("Resolved", 6), ("Created", 3)], Some(10), 0),
    // However long ago they came, and acknowledged or not, all that go on count.
    ([("Acknowledged", 60 * 24 * 90), ("Created", 25)], None, 3),
    // Each came within ten minutes of the next one.
    ([("Created", 14), ("Acknowledged", 7)], Some(10), 3),
    // A longer gap between the two, or before the one that arrives now.
    ([("Created", 14), ("Created", 2)], Some(10), 0),
    ([("Created", 18), ("Created", 12)], Some(10), 0),
    // What is over does not bridge a gap.
    ([("Created", 14), ("Resolved", 7)], Some(10), 0),
];

#[test]
fn an_episode_opens_once_enough_alerts_are_ongoing_pg() -> TestResult {
    on_a_deep_stack(|| an_episode_opens(["Alert", "AlertState", "AlertSeverity"]))
}

#[test]
fn an_episode_opens_once_enough_incidents_are_ongoing_pg() -> TestResult {
    on_a_deep_stack(|| an_episode_opens(["Incident", "IncidentState", "IncidentSeverity"]))
}

/// `kind` is a table of records, and those of their states and severities.
async fn an_episode_opens(kind: [&'static str; 3]) -> TestResult {
    let [table, state_table, severity_table] = kind;
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    for (waiting, window, expected) in CASES {
        let rows = a_project(&pool).await?;
        let project = rows["Project"];
        let mut states = vec![("Created", rows[state_table])];
        for (name, order, flag) in [
            ("Acknowledged", 2, Some("isAcknowledgedState")),
            ("Resolved", 3, Some("isResolvedState")),
            ("Closed", 4, None),
        ] {
            let mut state = json!({ "name": name, "color": "#00ff00", "order": order });
            if let Some(flag) = flag {
                state[flag] = json!(true);
            }
            states.push((name, row(&pool, state_table, Some(&project), state).await?));
        }
        let mut rule = json!({ "projectId": project, "name": "Outages", "priority": 1,
            "isEnabled": true, "onCallDutyPolicies": [rows["OnCallDutyPolicy"]],
            "enableTimeWindow": window.is_some(), "timeWindowMinutes": window.unwrap_or(60) });
        rule[format!("enableMinimum{table}Count")] = json!(true);
        rule[format!("minimum{table}Count")] = json!(3);
        create(&service, &format!("{table}GroupingRule"), rule).await?;

        let mut record = json!({ "projectId": project, "title": "It is down" });
        record[format!("{}SeverityId", table.to_lowercase())] = json!(rows[severity_table]);
        for (state, minutes) in waiting {
            let id = create(&service, table, record.clone()).await?;
            let state = states.iter().find(|(name, _)| *name == state);
            let (_, state) = state.ok_or("no such state")?;
            execute(
                &pool,
                &format!(
                    r#"UPDATE "{table}" SET "current{table}StateId" = '{state}',
                           "createdAt" = now() - INTERVAL '{minutes} minutes'
                       WHERE "_id" = '{id}'"#
                ),
            )
            .await?;
        }
        create(&service, table, record).await?;

        let counted: (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT (SELECT COUNT(*) FROM "{table}EpisodeMember" WHERE "projectId" = $1),
                      (SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
                       WHERE "projectId" = $1 AND "triggeredBy{table}EpisodeId" IS NOT NULL)"#
        )))
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let case = format!("{table}: {waiting:?} within {window:?}");
        assert_eq!(counted, (expected, i64::from(expected > 0)), "{case}");
    }
    Ok(())
}

/// An alert grouping rule with both minimum alert count and flapping detection enabled marks
/// the newly opened episode as flapping as soon as the buffered batch meets the flapping
/// threshold (#21649).
#[test]
fn an_alert_episode_opened_from_waiting_alerts_is_marked_flapping_pg() -> TestResult {
    on_a_deep_stack(|| async {
        let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        seed(&pool).await?;
        let service = service(&pool, &Arc::default(), &Arc::default())?;
        let rows = a_project(&pool).await?;
        let project = rows["Project"];

        create(
            &service,
            "AlertGroupingRule",
            json!({
                "projectId": project,
                "name": "Flapping burst",
                "priority": 1,
                "isEnabled": true,
                "enableMinimumAlertCount": true,
                "minimumAlertCount": 3,
                "enableFlappingDetection": true,
                "flappingAlertCountThreshold": 3,
                "flappingWindowMinutes": 15,
                "flappingCooldownMinutes": 20,
            }),
        )
        .await?;

        let alert = json!({
            "projectId": project,
            "title": "Checkout 502",
            "alertSeverityId": rows["AlertSeverity"],
        });
        for _ in 0..3 {
            create(&service, "Alert", alert.clone()).await?;
        }

        let episode: (uuid::Uuid, bool, Option<chrono::DateTime<chrono::Utc>>, i32) =
            sqlx::query_as(
                r#"SELECT "_id", COALESCE("isFlapping", FALSE), "flappingDetectedAt", "alertCount"
                   FROM "AlertEpisode"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project)
            .fetch_one(&pool)
            .await?;
        assert!(
            episode.1,
            "opened alert episode must be marked isFlapping=true"
        );
        assert!(
            episode.2.is_some(),
            "opened alert episode must stamp flappingDetectedAt"
        );
        assert_eq!(episode.3, 3);

        let feed_texts: Vec<String> = sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown"
               FROM "AlertEpisodeFeed"
               WHERE "alertEpisodeId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(episode.0)
        .fetch_all(&pool)
        .await?;
        assert!(
            feed_texts
                .iter()
                .any(|text| text.contains("Flapping detected") && text.contains("3 alerts")),
            "expected flapping feed entry, got {feed_texts:?}"
        );
        Ok(())
    })
}
