//! Many alerts at once, half of them on each of two servers, start one investigation (#17977).

use std::collections::BTreeSet;

use futures::future::join_all;
use ou_ai::InvestigationTriggerOutcome;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use crate::alerts::{AlertProject, Signal};
use crate::support::{Failure, TestResult};

/// The most alerts one run covers.
const MOST_COVERED: usize = 200;

/// Opens `alerts`, then has all of them up for investigation at once.
async fn storm(
    project: &AlertProject,
    alerts: impl IntoIterator<Item = Signal<'_>>,
) -> Result<Vec<(Uuid, InvestigationTriggerOutcome)>, Failure> {
    let mut opened = Vec::new();
    for about in alerts {
        opened.push(project.alert(about).await?);
    }
    let pool = &project.fixture.pool;
    let other_server = PgPoolOptions::new()
        .max_connections(8)
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let servers = [pool, &other_server];
    let arrivals =
        opened
            .into_iter()
            .zip(servers.into_iter().cycle())
            .map(|(alert, server)| async move {
                Ok((alert, project.investigate_on(server, alert).await?))
            });
    join_all(arrivals).await.into_iter().collect()
}

/// Names of hosts, `web-1` and so on.
fn hosts(count: usize) -> Vec<String> {
    (1..=count).map(|number| format!("web-{number}")).collect()
}

/// The locks that a transaction still holds in the test's database.
async fn locks_held(project: &AlertProject) -> Result<i64, Failure> {
    Ok(sqlx::query_scalar(
        r#"SELECT count(*) FROM pg_locks
            WHERE locktype = 'advisory'
              AND database = (SELECT oid FROM pg_database WHERE datname = current_database())"#,
    )
    .fetch_one(&project.fixture.pool)
    .await?)
}

#[tokio::test]
async fn fifty_alerts_of_one_signal_start_one_investigation_that_covers_the_others() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let of_a_host = Signal {
        criteria: Some("cpu"),
        host: Some("web-1"),
        ..Signal::default()
    };
    let arrived = storm(&project, vec![of_a_host; 50]).await?;

    let runs = project.runs().await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = &runs[0];
    assert_eq!(project.fixture.sent().await?, [run.id.to_string()]);
    for (alert, outcome) in &arrived {
        let expected = if *alert == run.alert {
            InvestigationTriggerOutcome::Queued { run_id: run.id }
        } else {
            InvestigationTriggerOutcome::Covered {
                covering_run_id: run.id,
                covering_alert_id: run.alert,
            }
        };
        assert_eq!(outcome, &expected);
    }
    // Every other alert, once.
    assert_eq!(run.covered.len(), 49);
    let investigated: BTreeSet<Uuid> = run.covered.iter().copied().chain([run.alert]).collect();
    assert_eq!(
        investigated,
        arrived.iter().map(|(alert, _)| *alert).collect()
    );
    assert_eq!(locks_held(&project).await?, 0);
    Ok(())
}

/// The alert of one criteria about `host`.
fn cpu_of(host: &str) -> Signal<'_> {
    Signal {
        criteria: Some("cpu"),
        host: Some(host),
        ..Signal::default()
    }
}

#[tokio::test]
async fn fifty_series_of_one_criteria_start_one_investigation() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let hosts = hosts(50);
    storm(&project, hosts[..30].iter().map(|host| cpu_of(host))).await?;
    // It runs by the time the other hosts report.
    for run in project.runs().await? {
        project.set_run_status(run.id, "Running").await?;
    }
    storm(&project, hosts[30..].iter().map(|host| cpu_of(host))).await?;

    let runs = project.runs().await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].covered.len(), 49);
    Ok(())
}

#[tokio::test]
async fn two_criteria_of_one_monitor_are_two_investigations() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let hosts = hosts(40);
    let of_two = hosts
        .iter()
        .zip(["cpu", "memory"].into_iter().cycle())
        .map(|(host, criteria)| Signal {
            criteria: Some(criteria),
            host: Some(host),
            ..Signal::default()
        });
    storm(&project, of_two).await?;

    let runs = project.runs().await?;
    assert_eq!(runs.len(), 2, "{runs:?}");
    for run in &runs {
        assert_eq!(run.covered.len(), 19);
        let alerts: Vec<Uuid> = run.covered.iter().copied().chain([run.alert]).collect();
        let criteria: i64 = sqlx::query_scalar(
            r#"SELECT count(DISTINCT "createdCriteriaId") FROM "Alert" WHERE "_id" = ANY($1)"#,
        )
        .bind(alerts)
        .fetch_one(&project.fixture.pool)
        .await?;
        assert_eq!(criteria, 1);
    }
    Ok(())
}

#[tokio::test]
async fn an_episode_of_three_monitors_starts_one_investigation() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let episode = Some(project.episode().await?);
    let monitors = [
        project.monitor,
        project.monitor("Queues").await?,
        project.monitor("Databases").await?,
    ];
    let hosts = hosts(60);
    let of_three = hosts
        .iter()
        .zip(monitors.into_iter().cycle())
        .map(|(host, monitor)| Signal {
            monitor: Some(monitor),
            criteria: Some("cpu"),
            host: Some(host),
            episode,
        });
    storm(&project, of_three).await?;

    let runs = project.runs().await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].covered.len(), 59);
    Ok(())
}

#[tokio::test]
async fn one_criteria_whose_alerts_fall_into_two_episodes_starts_one_investigation() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let episodes = [project.episode().await?, project.episode().await?];
    let hosts = hosts(30);
    let of_two = hosts
        .iter()
        .zip(episodes.into_iter().cycle())
        .map(|(host, episode)| Signal {
            criteria: Some("cpu"),
            host: Some(host),
            episode: Some(episode),
            ..Signal::default()
        });
    storm(&project, of_two).await?;

    let runs = project.runs().await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].covered.len(), 29);
    Ok(())
}

#[tokio::test]
async fn a_storm_larger_than_one_run_covers_starts_the_next_when_the_first_is_full() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let of_one = Signal {
        criteria: Some("cpu"),
        ..Signal::default()
    };
    let arrived = storm(&project, vec![of_one; MOST_COVERED + 21]).await?;

    let runs = project.runs().await?;
    let mut covered: Vec<usize> = runs.iter().map(|run| run.covered.len()).collect();
    covered.sort_unstable();
    assert_eq!(covered, [19, MOST_COVERED]);
    // Each alert is in one of them.
    let investigated: BTreeSet<Uuid> = runs
        .iter()
        .flat_map(|run| run.covered.iter().copied().chain([run.alert]))
        .collect();
    assert_eq!(investigated.len(), arrived.len());
    Ok(())
}

#[tokio::test]
async fn once_an_investigation_is_over_the_next_alerts_share_a_new_one() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let of_one = Signal {
        criteria: Some("cpu"),
        ..Signal::default()
    };
    let first = project.alert(of_one).await?;
    project.investigate(first).await?;
    let over = project.run_of(first).await?.id;
    project.set_run_status(over, "Completed").await?;

    storm(&project, vec![of_one; 10]).await?;

    let runs = project.runs().await?;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[0].id, over);
    assert!(runs[0].covered.is_empty());
    assert_eq!(runs[1].covered.len(), 9);
    Ok(())
}
