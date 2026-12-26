use std::collections::BTreeSet;

use crate::health_catalogue::finding;
use crate::status_health::InstallationHealthLevel;
use crate::support_bundle_probes::SUPPORT_QUEUE_NAMES;

use super::*;
use ou_config::EnvSource;

#[test]
fn the_migration_facts_are_read_as_node_reads_them() -> Result<(), chrono::ParseError> {
    let answer = serde_json::json!({
        "postgres": {
            "connected": true,
            "totalPending": 1,
            "pendingMigrations": ["Schema1700000000000"],
            "migrationsAhead": ["Newer9999999999990"],
            "recentFailures": [
                { "migrationName": "AppliedLongAgo", "errorMessage": "old" },
                { "migrationName": "Schema1700000000000", "errorMessage": "  ", "attemptedAt": "2026-12-01T10:00:00.000Z" },
            ],
        },
        "dataMigrations": {
            "connected": true,
            "totalPending": 2,
            "pendingMigrations": ["DataOne", "DataTwo"],
            "recentFailures": [{ "migrationName": "DataTwo", "errorMessage": "boom" }],
            "migratedBy": { "version": "19.0.0", "at": "2026-12-01T09:00:00.000Z" },
        },
        "startupMigrations": {
            "recentFailures": [
                { "migrationName": " ", "errorMessage": "nameless" },
                { "migrationName": "ApplyKey", "errorMessage": "refused" },
            ],
        },
    });
    let facts = MigrationFacts::read(&answer);
    assert_eq!(facts.pending, 3);
    // The schema migrations' failure first; one whose migration is
    // applied is no failure of a pending one.
    assert_eq!(
        facts.failure,
        Some(PendingMigrationFailure {
            name: "Schema1700000000000".to_string(),
            reason: "no error was recorded".to_string(),
            at: Some(DateTime::parse_from_rfc3339("2026-12-01T10:00:00Z")?.with_timezone(&Utc)),
        })
    );
    assert_eq!(
        facts
            .startup_failure
            .map(|failure| (failure.name, failure.reason, failure.at)),
        Some(("ApplyKey".to_string(), "refused".to_string(), None))
    );
    assert_eq!(
        facts.ahead,
        Some(MigrationsAhead {
            count: 1,
            migrated_by: Some((
                "19.0.0".to_string(),
                DateTime::parse_from_rfc3339("2026-12-01T09:00:00Z")?.with_timezone(&Utc)
            )),
        })
    );
    assert!(facts.unread.is_empty());

    // A runner PostgreSQL did not answer for counts nothing, and says why.
    let unread = MigrationFacts::read(&serde_json::json!({
        "postgres": { "connected": false, "totalPending": 4, "error": "relation \"migrations\" does not exist" },
        "dataMigrations": { "connected": true, "totalPending": 0, "pendingMigrations": [] },
    }));
    assert_eq!(unread.pending, 0);
    assert_eq!(unread.failure, None);
    assert_eq!(unread.ahead, None);
    assert_eq!(
        unread.unread,
        vec!["relation \"migrations\" does not exist (schema migrations)".to_string()]
    );
    // The data migrations' failure when no schema migration failed.
    let data_failed = MigrationFacts::read(&serde_json::json!({
        "postgres": { "connected": true, "totalPending": 0, "pendingMigrations": [] },
        "dataMigrations": answer["dataMigrations"].clone(),
    }));
    assert_eq!(
        data_failed
            .failure
            .map(|failure| (failure.name, failure.reason)),
        Some(("DataTwo".to_string(), "boom".to_string()))
    );
    Ok(())
}

#[test]
fn each_kind_this_release_finds_is_found_by_a_check_it_makes() {
    let catalogue = catalogue();
    let of_check = |kinds: &'static [&'static str], check: &'static str| {
        kinds.iter().map(move |kind| (*kind, check))
    };
    let kinds = CHECK_OF_FINDING
        .iter()
        .copied()
        .chain(of_check(&VALKEY_HEALTH_FINDINGS, VALKEY_HEALTH_CHECK))
        .chain(of_check(&POSTGRES_HEALTH_FINDINGS, POSTGRES_HEALTH_CHECK))
        .chain(of_check(
            &CLICKHOUSE_HEALTH_FINDINGS,
            CLICKHOUSE_HEALTH_CHECK,
        ))
        .chain(of_check(&RECEIVING_FINDINGS, RECEIVING_CHECK))
        .chain(of_check(&SCHEDULED_JOBS_FINDINGS, SCHEDULED_JOBS_CHECK))
        .chain(of_check(&PROBE_FLEET_FINDINGS, PROBE_FLEET_CHECK));
    for (kind, check) in kinds {
        assert!(
            catalogue.findings.contains_key(kind),
            "{kind} is a finding of OneUptime Health"
        );
        assert!(
            CHECKS_MADE.contains(&check),
            "{check} is made by this release"
        );
        assert_eq!(check_of_finding(kind), Some(check));
    }
    assert_eq!(
        check_of_finding("clickhouse-inserts-refused"),
        Some(CLICKHOUSE_HEALTH_CHECK)
    );
    assert_eq!(
        check_of_finding("retention-not-applied"),
        Some(CLICKHOUSE_HEALTH_CHECK)
    );
    assert_eq!(check_of_finding("update-available"), Some("version"));
}

#[test]
fn the_monitored_queues_are_all_but_those_oneuptime_puts_no_job_in() {
    let monitored: BTreeSet<&str> = MONITORED_QUEUES.into_iter().collect();
    assert_eq!(monitored.len(), MONITORED_QUEUES.len());
    let others: Vec<&str> = SUPPORT_QUEUE_NAMES
        .into_iter()
        .filter(|queue| !monitored.contains(queue))
        .collect();
    assert_eq!(others, ["Telemetry", "SessionReplay"]);
}

#[test]
fn a_migration_is_dated_by_its_row_else_by_the_digits_its_name_ends_with() {
    assert_eq!(
        migration_timestamp("AddThing1717171717171", None),
        Some(1_717_171_717_171)
    );
    assert_eq!(
        migration_timestamp("AddThing1717171717171", Some(1_800_000_000_000)),
        Some(1_800_000_000_000)
    );
    assert_eq!(
        migration_timestamp("AddThing1717171717171", Some(0)),
        Some(1_717_171_717_171)
    );
    assert_eq!(migration_timestamp("AddThing123", None), None);
    assert_eq!(migration_timestamp("NoDigits", None), None);
}

#[test]
fn migrations_ahead_are_those_a_newer_release_applied_oldest_first() {
    let known: BTreeSet<String> = ["Old1700000000000", "Newest1800000000000"]
        .iter()
        .map(|name| name.to_string())
        .collect();
    let applied = vec![
        ("Old1700000000000".to_string(), Some(1_700_000_000_000)),
        ("Newest1800000000000".to_string(), Some(1_800_000_000_000)),
        // Dropped by a later release: older than this one's newest.
        ("Dropped1750000000000".to_string(), Some(1_750_000_000_000)),
        ("Later1900000000002".to_string(), Some(1_900_000_000_002)),
        ("Later1900000000001".to_string(), None),
        // Dated by its row, whatever its name says.
        ("Renamed".to_string(), Some(1_900_000_000_000)),
    ];
    assert_eq!(
        schema_migrations_ahead(&known, &applied),
        vec!["Renamed", "Later1900000000001", "Later1900000000002"]
    );
    let undated: BTreeSet<String> = ["NoTime".to_string()].into_iter().collect();
    assert!(schema_migrations_ahead(&undated, &applied).is_empty());
    assert_eq!(
        newest_migration_timestamp(["A1700000000000", "B123", "C1800000000000"]),
        Some(1_800_000_000_000)
    );
}

#[test]
fn the_newest_release_that_migrated_the_database_ahead_is_read_from_its_records() {
    let at = |text: &str| {
        DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    };
    let rows = [
        (
            "MigratedBy:1900000000000: 19.0.0 ",
            at("2026-12-01T10:00:00Z"),
        ),
        (
            "MigratedBy:1950000000000:19.1.0",
            at("2026-12-02T10:00:00Z"),
        ),
        // Written at the same millisecond: the first is kept.
        (
            "MigratedBy:1950000000000:19.1.1",
            at("2026-12-02T10:00:00.000400Z"),
        ),
        // Not ahead of this release's newest migration.
        (
            "MigratedBy:1800000000000:18.8.0",
            at("2026-12-03T10:00:00Z"),
        ),
        // No version, or none that can be named.
        (
            "MigratedBy:1990000000000:unknown",
            at("2026-12-04T10:00:00Z"),
        ),
        (
            "MigratedBy:1990000000000:19.2.0\n",
            at("2026-12-04T10:00:00Z"),
        ),
        ("MigratedBy:123:19.3.0", at("2026-12-04T10:00:00Z")),
        ("MigratedBy:1990000000000:19.4.0", None),
        ("SomeDataMigration", at("2026-12-05T10:00:00Z")),
    ];
    let latest = migrated_by_ahead(
        rows.iter().map(|(name, at)| (*name, *at)),
        1_800_000_000_000,
    );
    assert_eq!(
        latest.map(|(version, at)| (version, at.to_rfc3339())),
        Some((
            "19.1.0".to_string(),
            "2026-12-02T10:00:00+00:00".to_string()
        ))
    );
    let first = migrated_by_ahead(rows.iter().take(1).map(|(name, at)| (*name, *at)), 1);
    assert_eq!(
        first.map(|(version, _)| version),
        Some("19.0.0".to_string())
    );
    assert_eq!(
        migrated_by_ahead(
            rows.iter().map(|(name, at)| (*name, *at)),
            1_999_999_999_999
        ),
        None
    );
}

#[test]
fn a_migration_fix_names_the_migrate_job_only_on_kubernetes_with_one() {
    let compose = migration_fix_on(InstallKind::DockerCompose, None, "18.8.0");
    assert_eq!(compose.install_kind, Some(InstallKind::DockerCompose));
    assert!(compose.values.is_empty());

    // On Kubernetes without a migrate Job, the fix for any install.
    let no_job = migration_fix_on(InstallKind::Kubernetes, None, "18.8.0");
    assert_eq!(no_job.install_kind, Some(InstallKind::Unknown));

    let env = EnvSource::from_pairs([
        ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
        ("HELM_RELEASE_NAME", "oneuptime"),
        ("POD_NAMESPACE", "Not A Name"),
    ]);
    let job = MigrateJob::from_env(&env);
    assert_eq!(
        job,
        Some(MigrateJob {
            release: Some("oneuptime".to_string()),
            namespace: None,
        })
    );
    let with_job = migration_fix_on(InstallKind::Kubernetes, job.as_ref(), "18.8.0");
    assert_eq!(with_job.install_kind, Some(InstallKind::Kubernetes));
    assert_eq!(
        with_job.values,
        vec![
            ("release".to_string(), "oneuptime".to_string()),
            ("namespace".to_string(), "<namespace>".to_string()),
            ("chartVersion".to_string(), "18.8.0".to_string()),
        ]
    );
    // Its fix has every placeholder filled.
    let built = finding(
        "migrations-pending",
        InstallationHealthLevel::Warn,
        InstallKind::Kubernetes,
    )
    .value("count", "2")
    .value("release", "oneuptime")
    .value("namespace", "<namespace>")
    .value("chartVersion", "18.8.0")
    .build();
    assert!(built.fix_sentence.is_some_and(|fix| !fix.contains("{{")));

    // The app runs the migrations itself unless told it does not.
    assert_eq!(
        MigrateJob::from_env(&EnvSource::from_pairs([(
            "RUN_DATABASE_MIGRATIONS_ON_BOOT",
            "FALSE"
        )])),
        None
    );
    assert_eq!(MigrateJob::from_env(&EnvSource::new()), None);
}
