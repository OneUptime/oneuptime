//! An episode's own on-call policy pages as long as somebody has to look at it. Once every alert
//! or incident in it is acknowledged or resolved nobody has to, and it is acknowledged in the
//! same moment, not with the next run of a job (#16917).

use crate::on_call_world::{
    run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, DAN, PROJECT,
};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_domain_incidents::domain_jobs::auto_resolve_episodes;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const MEMBERS: [Kind; 2] = [Kind::Alert, Kind::Incident];

/// What an episode's State Timeline says of its moves after the first: the state, and why.
async fn moves(w: &OnCallWorld, kind: Kind, episode: Uuid) -> TestResult<Vec<(String, String)>> {
    let (table, episode_column, state_column) = kind.state_timeline();
    let states = if kind.is_of_alerts() {
        "AlertState"
    } else {
        "IncidentState"
    };
    let mut moves: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT state."name", COALESCE(moved."rootCause", '')
           FROM "{table}" moved JOIN "{states}" state ON state."_id" = moved."{state_column}"
           WHERE moved."{episode_column}" = $1 AND moved."deletedAt" IS NULL
           ORDER BY moved."startsAt""#
    )))
    .bind(episode)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        moves.first().map(|(state, _)| state.as_str()),
        Some("Created")
    );
    Ok(moves.split_off(1))
}

fn acknowledged(member: Kind) -> (String, String) {
    let noun = if member.is_of_alerts() {
        "alert"
    } else {
        "incident"
    };
    (
        "Acknowledged".to_string(),
        format!("Acknowledged because every {noun} in it is acknowledged."),
    )
}

fn resolved(member: Kind) -> (String, String) {
    let noun = if member.is_of_alerts() {
        "alert"
    } else {
        "incident"
    };
    (
        "Resolved".to_string(),
        format!("Resolved because every {noun} in it is resolved."),
    )
}

/// The job that settles the episodes, as it runs every minute.
pub(crate) async fn settle_episodes(w: &OnCallWorld, member: Kind) -> TestResult {
    let deps = ExecutorDeps::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        Arc::new(LocalCacheBackend::new(100)),
    );
    auto_resolve_episodes(&deps, &JobDeadline::none(), !member.is_of_alerts()).await?;
    w.settle().await;
    Ok(())
}

/// Two alerts, or incidents, in an episode whose policy pages Ada, and Dan a minute later.
struct Open {
    episode: Uuid,
    records: [Uuid; 2],
}

async fn open_two(w: &OnCallWorld, member: Kind, policy: Uuid) -> TestResult<Open> {
    let records = [
        w.open(member, Severity::Critical, &[]).await?,
        w.open(member, Severity::Critical, &[]).await?,
    ];
    let episode = w.open_episode_of(member, &records, &[policy]).await?;
    let paged = w.wait_for_people(member.episode(), episode, 1).await?;
    assert_eq!(paged, ["Ada"]);
    w.settle().await;
    Ok(Open { episode, records })
}

/// Nobody but Ada was paged about the episode, however late it gets, and its run is over.
async fn assert_only_ada_was_paged(w: &OnCallWorld, kind: Kind, episode: Uuid) -> TestResult {
    w.run_job(2).await?;
    w.run_job(30).await?;
    assert_eq!(w.people_notified(kind, episode).await?, ["Ada"], "{kind:?}");
    let runs = w.runs(kind, episode).await?;
    assert!(
        runs.iter().all(|run| run.status == "Execution Completed"),
        "{kind:?}: {runs:?}"
    );
    Ok(())
}

/// The second level is due a second after the last of them is acknowledged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_pages_nobody_once_all_its_records_are_acknowledged() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 1), (&[DAN], 1)]).await?;
    for member in MEMBERS {
        let kind = member.episode();
        let Open { episode, records } = open_two(&w, member, policy).await?;

        w.move_to(member, records[0], State::Acknowledged, &signed_in(BOB))
            .await?;
        w.settle().await;
        assert_eq!(moves(&w, kind, episode).await?, [], "{member:?}");

        w.move_to(member, records[1], State::Acknowledged, &signed_in(BOB))
            .await?;
        w.settle().await;
        assert_eq!(
            moves(&w, kind, episode).await?,
            [acknowledged(member)],
            "{member:?}"
        );
        assert_only_ada_was_paged(&w, kind, episode).await?;

        // The job finds nothing left to do.
        settle_episodes(&w, member).await?;
        assert_eq!(
            moves(&w, kind, episode).await?,
            [acknowledged(member)],
            "{member:?}"
        );
    }
    Ok(())
}

/// Both are acknowledged at the same moment, and one of them is in a second episode of its own:
/// each episode is acknowledged, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_episode_of_a_record_is_acknowledged_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 1), (&[DAN], 1)]).await?;
    for member in MEMBERS {
        let kind = member.episode();
        let Open { episode, records } = open_two(&w, member, policy).await?;
        let alone = w.open_episode_of(member, &records[..1], &[policy]).await?;
        w.wait_for_people(kind, alone, 1).await?;
        w.settle().await;

        let bob = signed_in(BOB);
        let (first, second) = tokio::join!(
            w.move_to(member, records[0], State::Acknowledged, &bob),
            w.move_to(member, records[1], State::Acknowledged, &bob),
        );
        first?;
        second?;
        w.settle().await;

        for episode in [episode, alone] {
            assert_eq!(
                moves(&w, kind, episode).await?,
                [acknowledged(member)],
                "{member:?}"
            );
            assert_only_ada_was_paged(&w, kind, episode).await?;
        }
    }
    Ok(())
}

/// An episode acknowledged by hand takes its records along, and is not acknowledged once more
/// by them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_acknowledged_by_hand_is_acknowledged_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 1), (&[DAN], 1)]).await?;
    for member in MEMBERS {
        let kind = member.episode();
        let Open { episode, records } = open_two(&w, member, policy).await?;

        w.move_to(kind, episode, State::Acknowledged, &signed_in(BOB))
            .await?;
        w.settle().await;

        for record in records {
            assert_eq!(
                w.state_of(member, record).await?,
                Some(member.state(State::Acknowledged)),
                "{member:?}"
            );
        }
        assert_eq!(
            w.moved_by(kind, episode, State::Acknowledged).await?,
            [Some(BOB)],
            "{member:?}"
        );
    }
    Ok(())
}

/// Puts the episode under a grouping rule that keeps it open for five minutes after its last
/// record is resolved: as a resolve delay, or as an alert episode's cooldown while it flaps.
async fn keep_open(w: &OnCallWorld, kind: Kind, episode: Uuid, flaps: bool) -> TestResult {
    let table = kind.table();
    let (rules, rule_column) = if kind.is_of_alerts() {
        ("AlertGroupingRule", "alertGroupingRuleId")
    } else {
        ("IncidentGroupingRule", "incidentGroupingRuleId")
    };
    let rule = Uuid::new_v4();
    let (delay, values) = if flaps {
        (
            r#""enableFlappingDetection", "flappingCooldownMinutes""#,
            "true, 5",
        )
    } else {
        (r#""enableResolveDelay", "resolveDelayMinutes""#, "true, 5")
    };
    let is_flapping = if flaps {
        r#", "isFlapping" = true"#
    } else {
        ""
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{rules}" ("_id", "version", "projectId", "name", {delay})
           VALUES ('{rule}', 1, '{PROJECT}', 'By service', {values});
           UPDATE "{table}" SET "{rule_column}" = '{rule}'{is_flapping} WHERE "_id" = '{episode}';"#
    )))
    .execute(&w.pool)
    .await?;
    Ok(())
}

/// Everything is over, and the episode waits a while before it says so. Nobody is paged in that
/// time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_that_waits_to_be_resolved_pages_nobody() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 1), (&[DAN], 1)]).await?;
    for (member, flaps) in [
        (Kind::Alert, false),
        (Kind::Alert, true),
        (Kind::Incident, false),
    ] {
        let kind = member.episode();
        let Open { episode, records } = open_two(&w, member, policy).await?;
        keep_open(&w, kind, episode, flaps).await?;

        for record in records {
            w.move_to(member, record, State::Resolved, &signed_in(BOB))
                .await?;
        }
        w.settle().await;
        assert_eq!(
            moves(&w, kind, episode).await?,
            [acknowledged(member)],
            "{member:?} {flaps}"
        );
        assert_only_ada_was_paged(&w, kind, episode).await?;

        // It is resolved once the five minutes are over.
        settle_episodes(&w, member).await?;
        assert_eq!(
            moves(&w, kind, episode).await?,
            [acknowledged(member)],
            "{member:?} {flaps}"
        );
        let column = if member.is_of_alerts() {
            "allAlertsResolvedAt"
        } else {
            "allIncidentsResolvedAt"
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{}" SET "{column}" = $2 WHERE "_id" = $1 AND "{column}" IS NOT NULL"#,
            kind.table()
        )))
        .bind(episode)
        .bind(Utc::now() - Duration::minutes(6))
        .execute(&w.pool)
        .await?;
        settle_episodes(&w, member).await?;
        assert_eq!(
            moves(&w, kind, episode).await?,
            [acknowledged(member), resolved(member)],
            "{member:?} {flaps}"
        );
    }
    Ok(())
}

/// With nothing to wait for, the episode is resolved, and never was acknowledged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_that_is_about_to_be_resolved_is_not_acknowledged_first() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 5), (&[DAN], 5)]).await?;
    for member in MEMBERS {
        let kind = member.episode();
        let Open { episode, records } = open_two(&w, member, policy).await?;
        for record in records {
            w.move_to(member, record, State::Resolved, &signed_in(BOB))
                .await?;
        }
        w.settle().await;
        assert_eq!(moves(&w, kind, episode).await?, [], "{member:?}");

        settle_episodes(&w, member).await?;
        assert_eq!(
            moves(&w, kind, episode).await?,
            [resolved(member)],
            "{member:?}"
        );
        assert_only_ada_was_paged(&w, kind, episode).await?;
    }
    Ok(())
}

/// The one alert nobody acknowledged is taken out of the episode, or deleted: no alert changes
/// its state, and the job that runs every minute acknowledges the episode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_job_acknowledges_an_episode_that_its_last_open_record_left() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 5), (&[DAN], 5)]).await?;
    for member in MEMBERS {
        for is_deleted in [false, true] {
            let kind = member.episode();
            let Open { episode, records } = open_two(&w, member, policy).await?;
            w.move_to(member, records[0], State::Acknowledged, &signed_in(BOB))
                .await?;
            settle_episodes(&w, member).await?;
            assert_eq!(moves(&w, kind, episode).await?, [], "{member:?}");

            if is_deleted {
                w.delete(member.table(), records[1]).await?;
            } else {
                let (table, record_column) = member.membership();
                let membership: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "_id" FROM "{table}" WHERE "{record_column}" = $1"#
                )))
                .bind(records[1])
                .fetch_one(&w.pool)
                .await?;
                w.delete(table, membership).await?;
            }
            settle_episodes(&w, member).await?;
            assert_eq!(
                moves(&w, kind, episode).await?,
                [acknowledged(member)],
                "{member:?} {is_deleted}"
            );
            assert_only_ada_was_paged(&w, kind, episode).await?;
        }
    }
    Ok(())
}

/// Has the first entry of the record's State Timeline begin `minutes` ago.
async fn begin(w: &OnCallWorld, kind: Kind, record: Uuid, minutes: i64) -> TestResult {
    let (table, record_column, _) = kind.state_timeline();
    let at = (Utc::now() - Duration::minutes(minutes)).to_rfc3339();
    run_sql(
        &w.pool,
        format!(r#"UPDATE "{table}" SET "startsAt" = '{at}' WHERE "{record_column}" = '{record}'"#),
    )
    .await
}

/// The states of the record's State Timeline, the first first. Each ends where the next begins,
/// and the last goes on.
async fn states(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let (table, record_column, state_column) = kind.state_timeline();
    let states = if kind.is_of_alerts() {
        "AlertState"
    } else {
        "IncidentState"
    };
    let entries: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT state."name", moved."startsAt", moved."endsAt"
               FROM "{table}" moved JOIN "{states}" state ON state."_id" = moved."{state_column}"
               WHERE moved."{record_column}" = $1 AND moved."deletedAt" IS NULL
               ORDER BY moved."startsAt""#
        )))
        .bind(record)
        .fetch_all(&w.pool)
        .await?;
    let ends: Vec<_> = entries.iter().map(|(_, _, ends_at)| *ends_at).collect();
    let next: Vec<_> = entries
        .iter()
        .skip(1)
        .map(|(_, starts_at, _)| Some(*starts_at))
        .chain([None])
        .collect();
    assert_eq!(ends, next, "{kind:?}: {entries:?}");
    Ok(entries.into_iter().map(|(state, _, _)| state).collect())
}

/// An episode is recorded as resolved half an hour ago. One of its records was acknowledged since
/// then, one began since then, and the last entry of one lies ahead: all are resolved, after what
/// their timelines say already, and nobody else is paged about any of them (#18005).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_resolved_as_of_earlier_resolves_what_changed_since() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 5), (&[DAN], 5)]).await?;
    for member in MEMBERS {
        let kind = member.episode();
        let changed = w.open(member, Severity::Critical, &[policy]).await?;
        let began = w.open(member, Severity::Critical, &[policy]).await?;
        let ahead = w.open(member, Severity::Critical, &[policy]).await?;
        let records = [changed, began, ahead];
        let episode = w.open_episode_of(member, &records, &[]).await?;
        for record in records {
            w.wait_for_people(member, record, 1).await?;
        }
        begin(&w, kind, episode, 60).await?;
        begin(&w, member, changed, 60).await?;
        begin(&w, member, began, 10).await?;
        begin(&w, member, ahead, -10).await?;
        w.move_to(member, changed, State::Acknowledged, &signed_in(BOB))
            .await?;
        w.settle().await;

        let (table, episode_column, state_column) = kind.state_timeline();
        let resolve = json!({
            "projectId": PROJECT,
            episode_column: episode,
            state_column: kind.state(State::Resolved),
            "startsAt": (Utc::now() - Duration::minutes(30)).to_rfc3339(),
        });
        w.create_row_as(table, resolve, &signed_in(BOB)).await?;
        w.settle().await;

        for (record, expected) in [
            (changed, &["Created", "Acknowledged", "Resolved"][..]),
            (began, &["Created", "Resolved"]),
            (ahead, &["Created", "Resolved"]),
        ] {
            assert_eq!(
                w.state_of(member, record).await?,
                Some(member.state(State::Resolved)),
                "{member:?} {expected:?}"
            );
            assert_eq!(states(&w, member, record).await?, expected, "{member:?}");
        }
        w.run_job(6).await?;
        w.run_job(30).await?;
        for record in records {
            assert_eq!(
                w.people_notified(member, record).await?,
                ["Ada"],
                "{member:?}"
            );
            let runs = w.runs(member, record).await?;
            assert!(
                runs.iter().all(|run| run.status == "Execution Completed"),
                "{member:?}: {runs:?}"
            );
        }
    }
    Ok(())
}
