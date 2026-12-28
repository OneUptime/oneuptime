//! An episode somebody makes by hand has the time of its last incident or alert from the start
//! (#18975): when it was made, or the one the request gives.

use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, PROJECT};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_made_by_hand_has_the_time_of_its_last_record_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for (episodes, column) in [
        (Kind::IncidentEpisode, "lastIncidentAddedAt"),
        (Kind::AlertEpisode, "lastAlertAddedAt"),
    ] {
        let before = Utc::now().trunc_subsecs(3);
        let given = before - Duration::hours(3);
        for asked in [None, Some(given)] {
            let mut episode = json!({
                "projectId": PROJECT,
                "title": "Payments are slow",
                episodes.severity_column(): episodes.severity(Severity::Critical),
            });
            if let Some(asked) = asked {
                episode[column] = json!(asked);
            }
            let episode = w.create_row(episodes.table(), episode).await?;
            let stored: Option<DateTime<Utc>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "{column}" FROM "{}" WHERE "_id" = $1"#,
                episodes.table()
            )))
            .bind(episode)
            .fetch_one(&w.pool)
            .await?;
            let stored = stored.ok_or_else(|| format!("{column} is empty"))?;
            match asked {
                Some(asked) => assert_eq!(stored, asked, "{column}"),
                None => assert!(
                    stored >= before && stored <= Utc::now(),
                    "{column}: {stored}"
                ),
            }
        }
    }
    Ok(())
}
