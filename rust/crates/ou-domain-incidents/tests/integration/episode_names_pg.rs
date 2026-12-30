//! An episode that a grouping rule opens is named by the first of its records (#18518): by the
//! rule's templates, or, where the rule has none, after that record's monitor.

use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, PROJECT};
use crate::private_records_in_episodes_pg::{grouping_rule, GROUPED};
use crate::raised_episodes_pg::episode_of;
use serde_json::json;
use uuid::Uuid;

/// An incident or an alert as it comes.
#[derive(Clone, Copy)]
struct Came {
    title: &'static str,
    description: &'static str,
    /// Which of [`MONITORS`] it is about.
    monitor: Option<usize>,
    severity: Severity,
}

const MONITORS: [&str; 3] = ["Checkout API", "Login", "Search"];

const SLOW: Came = Came {
    title: "High latency on Checkout API: p95 1840 ms over 500 ms",
    description: "Payments take a minute.",
    monitor: Some(0),
    severity: Severity::Low,
};
const DOWN: Came = Came {
    title: "Login is down",
    description: "Nobody gets in.",
    monitor: Some(1),
    severity: Severity::Critical,
};
const FULL: Came = Came {
    title: "Disk full",
    description: "Full of logs.",
    monitor: Some(2),
    severity: Severity::Low,
};
const WITHOUT_MONITOR: Came = Came {
    monitor: None,
    ..SLOW
};

/// What comes to a rule, and the texts its episode opens with.
struct Case {
    /// The rule's templates for the title and the description.
    templates: [Option<&'static str>; 2],
    /// As many as the rule waits for, in the order they come.
    records: &'static [Came],
    title: &'static str,
    description: Option<&'static str>,
}

const CASES: [Case; 5] = [
    Case {
        templates: [None, None],
        records: &[SLOW],
        title: "Checkout API",
        description: None,
    },
    Case {
        templates: [None, None],
        records: &[WITHOUT_MONITOR],
        title: "High latency on Checkout API: p95 1840 ms over 500",
        description: None,
    },
    Case {
        templates: [None, None],
        records: &[DOWN, SLOW, FULL],
        title: "Login",
        description: None,
    },
    Case {
        templates: [
            Some("{{monitorName}} ({{recordSeverity}}) x{{recordCount}}"),
            Some("{{recordTitle}}: {{recordDescription}}"),
        ],
        records: &[FULL, DOWN, SLOW],
        title: "Search (Low) x3",
        description: Some("Disk full: Full of logs."),
    },
    Case {
        templates: [Some("{{monitorName}}"), Some("{{monitorName}}")],
        records: &[WITHOUT_MONITOR],
        title: "Untitled Episode",
        description: None,
    },
];

/// The monitors of the project that are named in [`MONITORS`].
async fn monitors(w: &OnCallWorld) -> TestResult<[Uuid; MONITORS.len()]> {
    let first = w.monitor().await?;
    let monitors = [first, Uuid::new_v4(), Uuid::new_v4()];
    for (monitor, name) in monitors.into_iter().zip(MONITORS).skip(1) {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               SELECT $1, 1, "projectId", $2, $2, "monitorType", "currentMonitorStatusId"
               FROM "Monitor" WHERE "_id" = $3"#,
        )
        .bind(monitor)
        .bind(name)
        .bind(first)
        .execute(&w.pool)
        .await?;
    }
    Ok(monitors)
}

async fn open(
    w: &OnCallWorld,
    kind: Kind,
    came: Came,
    monitors: [Uuid; MONITORS.len()],
) -> TestResult<Uuid> {
    let mut record = json!({
        "projectId": PROJECT,
        "title": came.title,
        "description": came.description,
        kind.severity_column(): kind.severity(came.severity),
    });
    if let Some(monitor) = came.monitor.map(|index| monitors[index]) {
        if kind.is_of_alerts() {
            record["monitorId"] = json!(monitor);
        } else {
            record["monitors"] = json!([{ "_id": monitor }]);
        }
    }
    w.create_row(kind.table(), record).await
}

/// The title, the description and the severity of the episode.
async fn read(
    w: &OnCallWorld,
    episodes: Kind,
    episode: Uuid,
) -> TestResult<(String, Option<String>, Uuid)> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "title", "description", "{}" FROM "{}" WHERE "_id" = $1"#,
        episodes.severity_column(),
        episodes.table()
    )))
    .bind(episode)
    .fetch_one(&w.pool)
    .await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_is_named_by_the_first_of_its_records_pg() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let monitors = monitors(&w).await?;
    for kind in GROUPED {
        let episodes = kind.episode();
        for case in CASES {
            let said = format!("{kind:?}: {}", case.title);
            let count = case.records.len();
            let rule = grouping_rule(&w, kind, case.templates, count, &[]).await?;
            let mut last = None;
            for came in case.records {
                last = Some(open(&w, kind, *came, monitors).await?);
            }
            let episode = episode_of(&w, kind, last.ok_or("no record")?).await?;
            // It is as severe as the worst of them, whichever names it.
            let is_critical = case
                .records
                .iter()
                .any(|came| came.severity == Severity::Critical);
            let severity = kind.severity(if is_critical {
                Severity::Critical
            } else {
                Severity::Low
            });
            let description = case.description.map(str::to_string);
            assert_eq!(
                read(&w, episodes, episode).await?,
                (case.title.to_string(), description.clone(), severity),
                "{said}"
            );

            // One more joins: only how many there are changes.
            let joined = open(&w, kind, SLOW, monitors).await?;
            assert_eq!(episode_of(&w, kind, joined).await?, episode, "{said}");
            assert_eq!(
                read(&w, episodes, episode).await?,
                (case.title.replace("x3", "x4"), description, severity),
                "{said}"
            );
            w.settle().await;
            w.delete(&format!("{}GroupingRule", kind.table()), rule)
                .await?;
        }
    }
    Ok(())
}
