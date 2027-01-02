//! Removing the discovered devices nothing sees any more, as Node's
//! `DiscoveredDeviceAgeOutPostgres.test.ts`, `DiscoveredDeviceAgeOut.test.ts` and
//! `AgeOutDiscoveredDevices.test.ts` pin it.

use crate::support::{deps, keyless, logged_while, run_job, run_job_with_report, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_domain_core::infra_jobs::discovered_device_age_out::{
    age_out_project, find_due_projects, run, summary_line, AgeOutResult, AgeOutSummary, DueProject,
    AGE_OUT_BATCH_SIZE, AGE_OUT_DISCOVERED_DEVICES, AGE_OUT_PROJECTS_PER_PAGE,
    MAX_AGE_OUT_BATCHES_PER_PROJECT,
};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobKind};
use ou_workers::cron::HandlerError;
use ou_workers::queues::QueueName;
use sqlx::{PgConnection, PgPool};
use std::sync::atomic::{AtomicI64, Ordering};
use uuid::Uuid;

#[tokio::test]
async fn the_job_is_node_s_and_runs_on_a_server_hourly() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &deps(&pool));
    let spec = find_job_spec(AGE_OUT_DISCOVERED_DEVICES, false).ok_or("the catalog has the job")?;
    assert!(registry.runs(spec));
    // RunCron's options: every hour, not on startup, on the Worker queue.
    assert_eq!(
        spec.kind,
        JobKind::ScheduledCron {
            schedule: "0 * * * *",
            dev_schedule: None,
            run_on_startup: false
        }
    );
    assert_eq!(spec.queue, QueueName::Worker);
    Ok(())
}

/// A project keeping a device it no longer sees for `days`.
async fn insert_project(
    conn: &mut PgConnection,
    days: i32,
    deleted: bool,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version", "discoveredDeviceRetentionInDays", "deletedAt")
           VALUES ('Network', 'network-' || gen_random_uuid(), 1, $1, CASE WHEN $2 THEN now() END)
           RETURNING "_id""#,
    )
    .bind(days)
    .bind(deleted)
    .fetch_one(conn)
    .await
}

/// A switch of `project`.
#[derive(Debug, Clone, Copy)]
struct Switch {
    mac: Option<&'static str>,
    archived: bool,
    deleted: bool,
}

const SWITCH: Switch = Switch {
    mac: None,
    archived: false,
    deleted: false,
};

async fn insert_switch(
    conn: &mut PgConnection,
    project: Uuid,
    switch: Switch,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "version",
             "macAddress", "isArchived", "deletedAt")
           VALUES ($1, 'Core switch', 'core-' || gen_random_uuid(), '10.0.0.1', 1, $2, $3,
             CASE WHEN $4 THEN now() END)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(switch.mac)
    .bind(switch.archived)
    .bind(switch.deleted)
    .fetch_one(conn)
    .await
}

/// A device on the list, last seen `seen_days` days before `now`.
#[derive(Debug, Clone, Copy)]
struct Endpoint {
    mac: &'static str,
    seen: Option<Duration>,
    classification: Option<&'static str>,
    edited: bool,
    added_by_person: bool,
}

const ENDPOINT: Endpoint = Endpoint {
    mac: "aa:bb:cc:00:00:01",
    seen: None,
    classification: None,
    edited: false,
    added_by_person: false,
};

/// Writes `endpoint` of `project`, seen by `switch`, as of `now`: last seen `endpoint.seen`
/// before it, the coarse column a day at a time as NetworkEndpointService keeps it.
async fn insert_endpoint(
    conn: &mut PgConnection,
    project: Uuid,
    switch: Uuid,
    now: DateTime<Utc>,
    endpoint: Endpoint,
) -> Result<Uuid, sqlx::Error> {
    let last_seen = endpoint.seen.map(|ago| now - ago);
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkEndpoint" ("projectId", "attachedNetworkDeviceId", "macAddress",
             "version", "lastSeenAt", "coarseLastSeenAt", "classification", "editedAt",
             "createdByUserId")
           VALUES ($1, $2, $3, 1, $4, date_trunc('day', $4 AT TIME ZONE 'UTC') AT TIME ZONE 'UTC',
             $5, CASE WHEN $6 THEN now() END, CASE WHEN $7 THEN gen_random_uuid() END)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(switch)
    .bind(endpoint.mac)
    .bind(last_seen)
    .bind(endpoint.classification)
    .bind(endpoint.edited)
    .bind(endpoint.added_by_person)
    .fetch_one(conn)
    .await
}

/// Whether `endpoint` is still on the list (not soft deleted).
async fn listed(pool: &PgPool, endpoint: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "deletedAt" IS NULL FROM "NetworkEndpoint" WHERE "_id" = $1"#)
        .bind(endpoint)
        .fetch_one(pool)
        .await
}

/// A clock that reads `start` and moves on by `step` at each reading.
fn ticking(start: DateTime<Utc>, step: Duration) -> impl Fn() -> DateTime<Utc> + Send + Sync {
    let readings = AtomicI64::new(0);
    move || {
        let n = readings.fetch_add(1, Ordering::SeqCst);
        start + step * i32::try_from(n).unwrap_or(i32::MAX)
    }
}

/// Days, as a duration.
fn days(n: i64) -> Duration {
    Duration::days(n)
}

/// A project of `retention` days with one switch that saw a device an hour before `now`: it
/// is reporting, so the devices it saw are aged.
async fn project_with_switch(
    rows: &mut PgConnection,
    retention: i32,
    now: DateTime<Utc>,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project = insert_project(rows, retention, false).await?;
    let switch = insert_switch(rows, project, SWITCH).await?;
    let recent = Endpoint {
        mac: "aa:bb:cc:00:00:09",
        seen: Some(Duration::hours(1)),
        ..ENDPOINT
    };
    insert_endpoint(rows, project, switch, now, recent).await?;
    Ok((project, switch))
}

#[tokio::test]
async fn a_device_not_seen_for_its_project_s_days_is_removed_at_the_run_s_time() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (project, switch) = project_with_switch(&mut rows, 30, now).await?;
    let gone = insert_endpoint(
        &mut rows,
        project,
        switch,
        now,
        Endpoint {
            seen: Some(days(31)),
            ..ENDPOINT
        },
    )
    .await?;
    let seen = insert_endpoint(
        &mut rows,
        project,
        switch,
        now,
        Endpoint {
            mac: "aa:bb:cc:00:00:02",
            seen: Some(days(29)),
            ..ENDPOINT
        },
    )
    .await?;
    let summary = run(&pool, &move || now, Duration::minutes(8)).await?;
    assert_eq!(
        summary,
        AgeOutSummary {
            removed: 1,
            unhidden: 0,
            projects: 1,
            failed_projects: 0,
            is_cut_short: false
        }
    );
    assert!(!listed(&pool, gone).await?);
    assert!(listed(&pool, seen).await?);
    let (deleted, updated): (Option<DateTime<Utc>>, DateTime<Utc>) = sqlx::query_as(
        r#"SELECT "deletedAt", "updatedAt" FROM "NetworkEndpoint" WHERE "_id" = $1"#,
    )
    .bind(gone)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        deleted.map(|at| at.timestamp_micros()),
        Some(now.timestamp_micros())
    );
    assert_eq!(updated.timestamp_micros(), now.timestamp_micros());
    // A second run finds nothing due.
    assert_eq!(
        run(&pool, &move || now, Duration::minutes(8)).await?,
        AgeOutSummary::default()
    );
    Ok(())
}

#[tokio::test]
async fn each_project_goes_by_its_own_days_and_never_or_a_deleted_project_keeps_all() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let mut kept = Vec::new();
    let mut gone = Vec::new();
    for (retention, deleted) in [(7, false), (365, false), (0, false), (45, false), (7, true)] {
        let project = insert_project(&mut rows, retention, deleted).await?;
        let switch = insert_switch(&mut rows, project, SWITCH).await?;
        insert_endpoint(
            &mut rows,
            project,
            switch,
            now,
            Endpoint {
                mac: "aa:bb:cc:00:00:09",
                seen: Some(Duration::hours(1)),
                ..ENDPOINT
            },
        )
        .await?;
        let a_week_and_a_day = insert_endpoint(
            &mut rows,
            project,
            switch,
            now,
            Endpoint {
                seen: Some(days(8)),
                ..ENDPOINT
            },
        )
        .await?;
        let a_year_and_a_day = insert_endpoint(
            &mut rows,
            project,
            switch,
            now,
            Endpoint {
                mac: "aa:bb:cc:00:00:02",
                seen: Some(days(366)),
                ..ENDPOINT
            },
        )
        .await?;
        match (retention, deleted) {
            (7, false) => gone.extend([a_week_and_a_day, a_year_and_a_day]),
            (365, false) => {
                kept.push(a_week_and_a_day);
                gone.push(a_year_and_a_day);
            }
            // Never, a number that is no choice, and a deleted project keep every device.
            _ => kept.extend([a_week_and_a_day, a_year_and_a_day]),
        }
    }
    let summary = run(&pool, &move || now, Duration::minutes(8)).await?;
    assert_eq!((summary.removed, summary.projects), (3, 2));
    for id in gone {
        assert!(!listed(&pool, id).await?);
    }
    for id in kept {
        assert!(listed(&pool, id).await?);
    }
    Ok(())
}

/// A number of days no project can choose, as an edit of the database may leave it, keeps that
/// project's devices. Every other project loses the ones it no longer sees.
#[tokio::test]
async fn days_that_are_no_choice_hold_up_no_other_project() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let mut devices = Vec::new();
    for retention in [i32::MAX, 30] {
        let (project, switch) = project_with_switch(&mut rows, retention, now).await?;
        let not_seen = Endpoint {
            seen: Some(days(366)),
            ..ENDPOINT
        };
        devices.push(insert_endpoint(&mut rows, project, switch, now, not_seen).await?);
    }
    let summary = run(&pool, &move || now, Duration::minutes(8)).await?;
    assert_eq!((summary.removed, summary.projects), (1, 1));
    let mut left = Vec::new();
    for device in devices {
        left.push(listed(&pool, device).await?);
    }
    assert_eq!(left, [true, false]);
    Ok(())
}

#[tokio::test]
async fn a_monitored_device_stays_however_either_side_wrote_its_mac() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (project, switch) = project_with_switch(&mut rows, 30, now).await?;
    let other_project = insert_project(&mut rows, 30, false).await?;
    // Monitored: a live device of the project has its MAC, written another way.
    insert_switch(
        &mut rows,
        project,
        Switch {
            mac: Some("AA-BB-CC-00-00-01"),
            ..SWITCH
        },
    )
    .await?;
    // Not monitored: only an archived, a deleted and another project's device have these.
    insert_switch(
        &mut rows,
        project,
        Switch {
            mac: Some("aabb.cc00.0002"),
            archived: true,
            ..SWITCH
        },
    )
    .await?;
    insert_switch(
        &mut rows,
        project,
        Switch {
            mac: Some("aa:bb:cc:00:00:03"),
            deleted: true,
            ..SWITCH
        },
    )
    .await?;
    insert_switch(
        &mut rows,
        other_project,
        Switch {
            mac: Some("aa:bb:cc:00:00:04"),
            ..SWITCH
        },
    )
    .await?;
    let monitored = insert_endpoint(
        &mut rows,
        project,
        switch,
        now,
        Endpoint {
            mac: "aabb.cc00.0001",
            seen: Some(days(40)),
            ..ENDPOINT
        },
    )
    .await?;
    let mut gone = Vec::new();
    for mac in [
        "aa:bb:cc:00:00:02",
        "aa:bb:cc:00:00:03",
        "aa:bb:cc:00:00:04",
    ] {
        gone.push(
            insert_endpoint(
                &mut rows,
                project,
                switch,
                now,
                Endpoint {
                    mac,
                    seen: Some(days(40)),
                    ..ENDPOINT
                },
            )
            .await?,
        );
    }
    assert_eq!(
        run(&pool, &move || now, Duration::minutes(8))
            .await?
            .removed,
        3
    );
    assert!(listed(&pool, monitored).await?);
    for id in gone {
        assert!(!listed(&pool, id).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_device_a_person_cares_about_stays_and_a_blank_classification_is_none() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (project, switch) = project_with_switch(&mut rows, 30, now).await?;
    let old = Endpoint {
        seen: Some(days(40)),
        ..ENDPOINT
    };
    let mut kept = Vec::new();
    // A MAC is the project's own among live devices: each has its own.
    for endpoint in [
        Endpoint {
            mac: "aa:bb:cc:00:00:01",
            classification: Some("Printer"),
            ..old
        },
        Endpoint {
            mac: "aa:bb:cc:00:00:02",
            edited: true,
            ..old
        },
        Endpoint {
            mac: "aa:bb:cc:00:00:03",
            added_by_person: true,
            ..old
        },
        Endpoint {
            mac: "aa:bb:cc:00:00:04",
            seen: None,
            ..old
        },
    ] {
        kept.push(insert_endpoint(&mut rows, project, switch, now, endpoint).await?);
    }
    let blank = insert_endpoint(
        &mut rows,
        project,
        switch,
        now,
        Endpoint {
            mac: "aa:bb:cc:00:00:05",
            classification: Some("  "),
            ..old
        },
    )
    .await?;
    assert_eq!(
        run(&pool, &move || now, Duration::minutes(8))
            .await?
            .removed,
        1
    );
    assert!(!listed(&pool, blank).await?);
    for id in kept {
        assert!(listed(&pool, id).await?);
    }
    Ok(())
}

#[tokio::test]
async fn the_devices_of_a_quiet_switch_wait_for_it_unless_it_is_gone() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let project = insert_project(&mut rows, 30, false).await?;
    let old = Endpoint {
        seen: Some(days(40)),
        ..ENDPOINT
    };
    // A live switch that has seen nothing for a day: its devices wait.
    let quiet = insert_switch(&mut rows, project, SWITCH).await?;
    let waiting = insert_endpoint(
        &mut rows,
        project,
        quiet,
        now,
        Endpoint {
            mac: "aa:bb:cc:00:00:01",
            ..old
        },
    )
    .await?;
    insert_endpoint(
        &mut rows,
        project,
        quiet,
        now,
        Endpoint {
            mac: "aa:bb:cc:00:00:02",
            seen: Some(Duration::hours(25)),
            ..ENDPOINT
        },
    )
    .await?;
    // A deleted, an archived and a missing switch: their devices are no longer looked for.
    let deleted = insert_switch(
        &mut rows,
        project,
        Switch {
            deleted: true,
            ..SWITCH
        },
    )
    .await?;
    let archived = insert_switch(
        &mut rows,
        project,
        Switch {
            archived: true,
            ..SWITCH
        },
    )
    .await?;
    let missing = Uuid::new_v4();
    let mut gone = Vec::new();
    for (switch, mac) in [
        (deleted, "aa:bb:cc:00:00:03"),
        (archived, "aa:bb:cc:00:00:04"),
        (missing, "aa:bb:cc:00:00:05"),
    ] {
        gone.push(insert_endpoint(&mut rows, project, switch, now, Endpoint { mac, ..old }).await?);
    }
    assert_eq!(
        run(&pool, &move || now, Duration::minutes(8))
            .await?
            .removed,
        3
    );
    assert!(listed(&pool, waiting).await?);
    for id in gone {
        assert!(!listed(&pool, id).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_removed_device_s_hide_from_map_goes_with_it_and_no_other() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (project, switch) = project_with_switch(&mut rows, 30, now).await?;
    let gone = insert_endpoint(
        &mut rows,
        project,
        switch,
        now,
        Endpoint {
            seen: Some(days(40)),
            ..ENDPOINT
        },
    )
    .await?;
    let kept = insert_endpoint(
        &mut rows,
        project,
        switch,
        now,
        Endpoint {
            mac: "aa:bb:cc:00:00:02",
            seen: Some(days(1)),
            ..ENDPOINT
        },
    )
    .await?;
    for (owner, node) in [(project, gone), (project, kept), (Uuid::new_v4(), gone)] {
        sqlx::query(
            r#"INSERT INTO "NetworkTopologySuppression" ("projectId", "nodeKey", "version")
               VALUES ($1, 'endpoint:' || $2::text, 1)"#,
        )
        .bind(owner)
        .bind(node)
        .execute(&mut rows)
        .await?;
    }
    let summary = run(&pool, &move || now, Duration::minutes(8)).await?;
    assert_eq!((summary.removed, summary.unhidden), (1, 1));
    let left: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "NetworkTopologySuppression""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(left, 2);
    Ok(())
}

/// Writes `count` devices of `project` seen by `switch`, last seen 40 days and one more
/// second each before `now`, the oldest last.
async fn insert_backlog(
    conn: &mut PgConnection,
    project: Uuid,
    switch: Uuid,
    now: DateTime<Utc>,
    count: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("projectId", "attachedNetworkDeviceId", "macAddress",
             "version", "lastSeenAt", "coarseLastSeenAt")
           SELECT $1, $2, 'backlog-' || n, 1, s.seen,
             date_trunc('day', s.seen AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'
           FROM generate_series(1, $4::bigint) AS n,
             LATERAL (SELECT $3::timestamptz - interval '40 days' - n * interval '1 second' AS seen) s"#,
    )
    .bind(project)
    .bind(switch)
    .bind(now)
    .bind(count)
    .execute(conn)
    .await
    .map(|_| ())
}

#[tokio::test]
async fn a_long_backlog_goes_the_oldest_first_at_most_the_run_s_batches() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (project, switch) = project_with_switch(&mut rows, 30, now).await?;
    let batches = i64::try_from(MAX_AGE_OUT_BATCHES_PER_PROJECT)?;
    // A run's batches, and one device more: the newest of them waits for the next run.
    insert_backlog(
        &mut rows,
        project,
        switch,
        now,
        batches * AGE_OUT_BATCH_SIZE + 1,
    )
    .await?;
    let first = run(&pool, &move || now, Duration::minutes(8)).await?;
    assert_eq!(first.removed, u64::try_from(batches * AGE_OUT_BATCH_SIZE)?);
    let newest: bool = sqlx::query_scalar(
        r#"SELECT "deletedAt" IS NULL FROM "NetworkEndpoint" WHERE "macAddress" = 'backlog-1'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(newest);
    assert_eq!(
        run(&pool, &move || now, Duration::minutes(8))
            .await?
            .removed,
        1
    );
    Ok(())
}

#[tokio::test]
async fn once_the_budget_is_spent_no_new_batch_or_project_is_started() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (first, first_switch) = project_with_switch(&mut rows, 30, now).await?;
    let (second, second_switch) = project_with_switch(&mut rows, 30, now).await?;
    for (project, switch) in [(first, first_switch), (second, second_switch)] {
        insert_backlog(&mut rows, project, switch, now, AGE_OUT_BATCH_SIZE + 1).await?;
    }
    // Every reading of the clock a minute on, against a budget of three minutes: the run, the
    // first page, the first project and its age-out read the clock before the first batch
    // and its own reading; the next is past the budget.
    let clock = ticking(now, Duration::minutes(1));
    let summary = run(&pool, &clock, Duration::minutes(3)).await?;
    // The first project started is worked on: its first batch runs, the second does not
    // once the time is spent, and the second project is not started.
    assert_eq!(summary.removed, u64::try_from(AGE_OUT_BATCH_SIZE)?);
    assert_eq!(summary.projects, 1);
    assert!(summary.is_cut_short);
    Ok(())
}

#[tokio::test]
async fn a_full_page_of_projects_is_followed_by_the_next() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    // A page of projects due, and one more.
    for _ in 0..=AGE_OUT_PROJECTS_PER_PAGE {
        let (project, switch) = project_with_switch(&mut rows, 30, now).await?;
        insert_endpoint(
            &mut rows,
            project,
            switch,
            now,
            Endpoint {
                seen: Some(days(40)),
                ..ENDPOINT
            },
        )
        .await?;
    }
    let first_page = find_due_projects(&pool, now, None).await?;
    let last = first_page.projects.last().map(|project| project.project_id);
    assert_eq!(first_page.next_after_project_id, last);
    let second_page = find_due_projects(&pool, now, last).await?;
    assert_eq!(second_page.projects.len(), 1);
    assert_eq!(second_page.next_after_project_id, None);
    let summary = run(&pool, &move || now, Duration::minutes(8)).await?;
    let all = u64::try_from(AGE_OUT_PROJECTS_PER_PAGE + 1)?;
    assert_eq!((summary.removed, summary.projects), (all, all));
    Ok(())
}

#[tokio::test]
async fn a_setting_below_the_shortest_choice_removes_nothing() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (project, switch) = project_with_switch(&mut rows, 30, now).await?;
    let old = insert_endpoint(
        &mut rows,
        project,
        switch,
        now,
        Endpoint {
            seen: Some(days(40)),
            ..ENDPOINT
        },
    )
    .await?;
    let never = DueProject {
        project_id: project,
        retention_in_days: 0,
    };
    let clock = move || now;
    assert_eq!(
        age_out_project(&pool, &never, &clock, &|| false).await?,
        AgeOutResult::default()
    );
    assert!(listed(&pool, old).await?);
    Ok(())
}

/// Makes every write of a device of `project` fail, as a database that refuses it would.
async fn refuse_writes_of(pool: &PgPool, project: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE FUNCTION refuse_project() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF NEW."projectId" = '{project}'::uuid THEN
               RAISE EXCEPTION 'the disk is full';
             END IF;
             RETURN NEW;
           END $$"#
    )))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER refuse_project BEFORE UPDATE ON "NetworkEndpoint"
           FOR EACH ROW EXECUTE FUNCTION refuse_project()"#,
    )
    .execute(pool)
    .await
    .map(|_| ())
}

#[tokio::test]
async fn the_job_says_what_it_removed_and_a_project_that_failed_fails_the_run() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);

    // Nothing due: nothing is said, and the run did not fail.
    let (ran, lines) = logged_while(run_job(&deps, AGE_OUT_DISCOVERED_DEVICES)).await?;
    let ran = ran??;
    assert_eq!(ran.records_processed, 0);
    assert_eq!(lines, Vec::<String>::new());

    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let (healthy, healthy_switch) = project_with_switch(&mut rows, 30, now).await?;
    let (failing, failing_switch) = project_with_switch(&mut rows, 30, now).await?;
    for (project, switch) in [(healthy, healthy_switch), (failing, failing_switch)] {
        insert_endpoint(
            &mut rows,
            project,
            switch,
            now,
            Endpoint {
                seen: Some(days(40)),
                ..ENDPOINT
            },
        )
        .await?;
    }
    refuse_writes_of(&pool, failing).await?;
    let (ran, lines) = logged_while(run_job_with_report(&deps, AGE_OUT_DISCOVERED_DEVICES)).await?;
    let (ran, report) = ran?;
    let ran = ran?;
    assert_eq!(ran.records_processed, 1);
    assert_eq!(
        lines,
        [
            format!("ERROR Discovered devices: removing the devices project {failing} no longer sees failed. It is tried again next run."),
            "ERROR the disk is full".to_string(),
            " INFO Discovered devices: removed 1 not seen for their project's retention (0 Hide from map preferences with them) across 2 projects; 1 failed and are tried again next run.".to_string(),
        ]
    );
    assert!(report.has_failed());
    Ok(())
}

#[tokio::test]
async fn a_run_that_cannot_read_the_projects_is_logged_and_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);
    pool.close().await;
    let (ran, lines) = logged_while(run_job(&deps, AGE_OUT_DISCOVERED_DEVICES)).await?;
    let ran = ran?;
    assert!(matches!(ran, Err(HandlerError::Failed(_))), "{ran:?}");
    assert_eq!(
        lines,
        ["ERROR Discovered devices: removing the devices no longer seen failed."]
    );
    Ok(())
}

#[test]
fn a_run_cut_short_says_the_rest_wait() {
    let summary = AgeOutSummary {
        removed: 3,
        unhidden: 1,
        projects: 2,
        failed_projects: 0,
        is_cut_short: true,
    };
    assert_eq!(
        summary_line(&summary),
        "Discovered devices: removed 3 not seen for their project's retention (1 Hide from map preferences with them) across 2 projects; the rest wait for the next run."
    );
}
