//! Which email says what a subject or a finding says, how long it speaks for
//! it, and whom that leaves to be emailed.

use async_trait::async_trait;
use ou_admin::health_catalogue::{finding, finding_kind};
use ou_admin::instance_capacity::{
    evaluate_pgbouncer, evaluate_postgres, evaluate_queues, is_critical, CapacityResult,
    PgBouncerReading, PostgresReading, QueueReading,
};
use ou_admin::postgres_health::{
    postgres_health_findings, IdleSlot, PostgresHealthSettings, PostgresHealthSnapshot,
    PostgresVolume, PostgresVolumeSource,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::tls_certificates::{
    served_certificate_findings, ServedCertificateFact, ServedCertificateState,
};
use ou_admin::valkey_health::ValkeyPressure;
use ou_config::setup::InstallKind;
use ou_db_pg::disk_full_writes::DiskFullWrite;
use parking_lot::Mutex;
use uuid::Uuid;

use super::*;
use crate::executors::finding_alerts::{
    state_json, tell_findings, FindingAlertsOut, FindingsTold, ServerAlertSenders,
    ServerAlertSettings,
};
use crate::executors::served_certificate::to_served_certificate_check_result;
use crate::executors::server_alert_destinations::{
    DestinationLinks, ServerAlertDestinationSender, TellDestinations,
};
use crate::executors::server_alert_subjects::SUBJECTS_TOLD;
use crate::executors::server_sending_states::{state_of, ServerSendingStates};
use crate::test_helpers::{seed_row, test_deps, unreachable_pg_pool};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DISK: &str = "PostgresDiskCapacityNotification";
const QUEUE: &str = "QueueBacklogNotification";
const WRAPAROUND: &str = "PostgresWraparoundNotification";
const CERTIFICATE: &str = "ServedCertificateNotification";

const GIGABYTE: f64 = 1_000_000_000.0;

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// What OneUptime Health says of PostgreSQL's disk of 100 GB, `percent` full,
/// with a replication slot nothing uses that keeps `slot_gigabytes` of it.
fn disk_with_slot(percent: f64, slot_gigabytes: f64) -> TestResult<Value> {
    disk_as_read(PostgresHealthSnapshot {
        databases_bytes: Some(percent * GIGABYTE),
        idle_slot: Some(IdleSlot {
            name: "replica_1".to_string(),
            retained_bytes: slot_gigabytes * GIGABYTE,
        }),
        ..PostgresHealthSnapshot::default()
    })
}

/// What it says of one `percent` full.
fn disk(percent: f64) -> TestResult<Value> {
    disk_as_read(PostgresHealthSnapshot {
        databases_bytes: Some(percent * GIGABYTE),
        ..PostgresHealthSnapshot::default()
    })
}

/// What it says of one that PostgreSQL refused a write for.
fn disk_refused() -> TestResult<Value> {
    disk_as_read(PostgresHealthSnapshot {
        databases_bytes: Some(92.0 * GIGABYTE),
        disk_full_write: Some(DiskFullWrite {
            at: "2026-12-16T09:40:00.000Z".to_string(),
            error: "could not extend file: No space left on device".to_string(),
        }),
        ..PostgresHealthSnapshot::default()
    })
}

fn disk_as_read(snapshot: PostgresHealthSnapshot) -> TestResult<Value> {
    let settings = PostgresHealthSettings {
        volume: Some(PostgresVolume {
            size_bytes: 100_000_000_000,
            source: PostgresVolumeSource::External,
        }),
        ..PostgresHealthSettings::default()
    };
    let finding = postgres_health_findings(&snapshot, &settings, InstallKind::DockerCompose)
        .into_iter()
        .find(|finding| finding.id == "postgres-disk")
        .ok_or("nothing is said of the disk")?;
    Ok(serde_json::to_value(finding)?)
}

/// A finding on record, open: what it said last, and at its worst.
fn period(key: &str, last: Value, worst: Value) -> TestResult<HistoryPeriod> {
    Ok(HistoryPeriod {
        finding_key: key.to_string(),
        kind: finding_kind(key),
        level: InstallationHealthLevel::Fix,
        last_level: InstallationHealthLevel::Fix,
        opened_at: at("2026-12-16T09:00:00Z")?,
        last_seen_at: at("2026-12-16T10:00:00Z")?,
        cleared_at: None,
        closed_at: None,
        check_count: 12,
        finding: last,
        worst_finding: worst,
        fix_since: None,
    })
}

/// No subject read yet.
fn no_signals() -> SubjectSignals {
    SubjectSignals::of_sending(ServerSendingStates::default())
}

#[test]
fn three_subjects_have_a_capacity_email_that_says_the_same() {
    let with_email: Vec<_> = SUBJECTS_TOLD
        .into_iter()
        .filter_map(|subject| Some((subject, email_of_subject(subject, &no_signals())?.stream)))
        .collect();
    assert_eq!(
        with_email,
        [
            (
                ServerAlertSubject::ValkeyPressure,
                "ValkeyCapacityNotification"
            ),
            (
                ServerAlertSubject::PostgresConnections,
                "PostgresConnectionCapacityNotification"
            ),
            (
                ServerAlertSubject::ClickhouseDisk,
                "ClickHouseCapacityNotification"
            ),
        ]
    );
}

/// The email of its capacity says that its memory is full. That it may evict what it must keep, or
/// does, no email says.
#[test]
fn valkey_s_email_speaks_for_its_memory_alone() {
    let pressure = |is_failing: bool, is_of_memory: bool| {
        let signals = SubjectSignals {
            valkey_pressure: Some(ValkeyPressure {
                is_failing,
                reason: is_failing.then(|| "why".to_string()),
                is_of_memory,
            }),
            ..no_signals()
        };
        email_of_subject(ServerAlertSubject::ValkeyPressure, &signals).is_some()
    };
    assert!(pressure(true, true));
    assert!(!pressure(true, false));
    // That it is over, the email says too.
    assert!(pressure(false, false));
}

#[test]
fn a_finding_s_email_is_the_one_that_says_the_same() -> TestResult {
    let says = |key: &str| {
        json!({
            "id": key,
            "values": { "queue": "Worker", "state": "expired", "address": "oneuptime.example.com" },
        })
    };
    for (key, email) in [
        ("queue-backlog-Worker", Some(QUEUE)),
        (
            "clickhouse-disk-forecast-default",
            Some("ClickHouseCapacityNotification"),
        ),
        ("tls-served-certificate", Some(CERTIFICATE)),
        (
            "valkey-persistence-failed",
            Some("RedisPersistenceFailureNotification"),
        ),
        ("postgres-wraparound", Some(WRAPAROUND)),
        // No email says these.
        ("postgres", None),
        ("postgres-table-bloat", None),
        ("postgres-slot-retaining-wal", None),
        ("clickhouse-disk-default", None),
    ] {
        let said = email_of_finding(&period(key, says(key), says(key))?);
        assert_eq!(said.map(|said| said.stream), email, "{key}");
    }
    // Which queue, or what is wrong with the certificate, is not known: no email said that.
    for key in ["queue-backlog-Worker", "tls-served-certificate"] {
        let unnamed = period(key, json!({ "id": key }), json!({ "id": key }))?;
        assert_eq!(email_of_finding(&unnamed), None, "{key}");
    }
    Ok(())
}

#[test]
fn postgres_s_disk_s_email_says_how_full_it_is_and_no_more() -> TestResult {
    let unread = json!({ "id": "postgres-disk", "sentence": "PostgreSQL's disk is 92% full." });
    for (what, last, worst, is_said) in [
        ("near its limit", disk(85.0)?, disk(85.0)?, true),
        ("to fix", disk(92.0)?, disk(92.0)?, true),
        // A slot that is not what to fix has a finding of its own.
        (
            "a small slot",
            disk_with_slot(92.0, 2.0)?,
            disk_with_slot(92.0, 2.0)?,
            true,
        ),
        (
            "a slot that fills it",
            disk_with_slot(92.0, 30.0)?,
            disk_with_slot(92.0, 30.0)?,
            false,
        ),
        ("a write refused", disk_refused()?, disk_refused()?, false),
        ("refused since", disk_refused()?, disk(92.0)?, false),
        ("refused before", disk(92.0)?, disk_refused()?, false),
        ("no values kept", unread.clone(), unread, false),
    ] {
        let period = period("postgres-disk", last, worst)?;
        assert_eq!(
            email_of_finding(&period).map(|said| said.stream),
            is_said.then_some(DISK),
            "{what}: {}",
            period.finding
        );
    }
    Ok(())
}

#[test]
fn an_email_speaks_for_what_it_said_and_no_longer() -> TestResult {
    let now = at("2026-12-16T12:00:00Z")?;
    let critical = || Some(json!({ "notifiedAsCritical": true }));
    let warning = || Some(json!({ "notifiedAsCritical": false }));
    let over = || Some(json!({ "resolvedEmailDelivered": true }));
    let disk = || SaidByEmail::new(DISK, Warning::SaidAgain);
    let wraparound = || SaidByEmail::new(WRAPAROUND, Warning::SaidOnce);
    let persistence = || SaidByEmail::new("RedisPersistenceFailureNotification", Warning::None);
    let hour = Duration::hours(1);
    let moment = Duration::milliseconds(1);
    let zero = Duration::zero();
    let days = Duration::days(3);
    for (email, status, metadata, age, needs_fixing, is_over) in [
        // On for days: it said what needs fixing, and is to say when it is over.
        (disk(), "NotificationActive", critical(), days, true, true),
        // It said that it is worth a look, and is sent again within minutes once it needs fixing.
        (disk(), "NotificationActive", warning(), days, true, true),
        // An older release kept nothing of what it said: it is not sent again.
        (disk(), "NotificationActive", None, days, false, true),
        // Another email said it in its place, which says nothing when it is over.
        (
            disk(),
            "NotificationActive",
            Some(json!({ "toldElsewhere": true, "notifiedAsCritical": true })),
            hour,
            true,
            false,
        ),
        // No capacity email: none says that it is over.
        (
            wraparound(),
            "NotificationActive",
            critical(),
            hour,
            true,
            false,
        ),
        // It said that it is worth a look, and is not sent again.
        (
            wraparound(),
            "NotificationActive",
            warning(),
            hour,
            false,
            false,
        ),
        // Always something to fix: there is no warning of it.
        (persistence(), "NotificationActive", None, hour, true, false),
        // It said that it is over, for an hour.
        (disk(), "Resolved", over(), zero, false, true),
        (disk(), "Resolved", over(), hour - moment, false, true),
        (disk(), "Resolved", over(), hour, false, false),
        // It went out while this message was on its way.
        (disk(), "Resolved", over(), -moment, false, true),
        (disk(), "Resolved", over(), moment - hour, false, true),
        // From a clock far ahead of this one.
        (disk(), "Resolved", over(), -hour, false, false),
        // Over, and no email said so.
        (
            disk(),
            "Resolved",
            Some(json!({ "resolvedEmailDelivered": false })),
            moment,
            false,
            false,
        ),
        (disk(), "Resolved", None, moment, false, false),
        // On its way, or taken by nobody.
        (disk(), "Running", critical(), moment, false, false),
        (disk(), "Failed", critical(), moment, false, false),
    ] {
        let row = (status.to_string(), metadata, now - age);
        assert_eq!(
            (
                email.is_told(&row, ServerAlertCondition::Failing, now),
                email.is_told(&row, ServerAlertCondition::Working, now),
            ),
            (needs_fixing, is_over),
            "{email:?}: {row:?}"
        );
    }
    Ok(())
}

/// What a capacity email's row keeps of `result`.
fn capacity_row(result: &CapacityResult) -> Value {
    json!({ "capacityCheck": result, "notifiedAsCritical": is_critical(result) })
}

/// All queues share one email, which names the one furthest behind.
#[test]
fn the_email_of_the_queues_speaks_for_the_queue_it_names() -> TestResult {
    use ServerAlertCondition::{Failing, Working};
    let now = at("2026-12-16T12:00:00Z")?;
    let queue = |name: &str, minutes: f64| QueueReading {
        queue: name.to_string(),
        oldest_waiting_ms: Some(minutes * 60_000.0),
    };
    let email = |name: &str| {
        let key = format!("queue-backlog-{name}");
        let found = json!({ "id": key, "values": { "queue": name } });
        Ok::<_, Box<dyn std::error::Error>>(
            email_of_finding(&period(&key, found.clone(), found)?).ok_or("an email")?,
        )
    };
    let is_told = |readings: &[QueueReading], name: &str, condition| {
        let row = (
            "NotificationActive".to_string(),
            Some(capacity_row(&evaluate_queues(readings, false, false))),
            now - Duration::minutes(5),
        );
        Ok::<_, Box<dyn std::error::Error>>(email(name)?.is_told(&row, condition, now))
    };

    // The Workflow queue's oldest job has waited an hour, and the email said so.
    let behind = [queue("Workflow", 61.0), queue("Telemetry", 2.0)];
    assert!(is_told(&behind, "Workflow", Failing)?);
    assert!(is_told(&behind, "Workflow", Working)?);
    // Of the Telemetry queue it said nothing.
    assert!(!is_told(&behind, "Telemetry", Failing)?);
    assert!(!is_told(&behind, "Telemetry", Working)?);
    // Fifteen minutes behind is a warning.
    assert!(!is_told(&[queue("Workflow", 15.0)], "Workflow", Failing)?);
    Ok(())
}

/// Expired is not expiring, and another name is not another authority: each state of the
/// certificate that people get is something of its own, and so is another address.
#[test]
fn the_email_of_the_certificate_speaks_for_the_state_it_named() -> TestResult {
    use ServedCertificateState::{Expired, ExpiringSoon, Placeholder, Untrusted, WrongName};
    let now = at("2026-12-16T12:00:00Z")?;
    let served = |state: ServedCertificateState, address: &str| ServedCertificateFact {
        state,
        address: address.to_string(),
        issuer: Some("Acme CA".to_string()),
        expires_at: Some(now),
        days_until_expiry: Some(0),
        reason: None,
        checked_at: now,
        is_own_certificate: None,
    };
    let is_told = |said: &ServedCertificateFact, is: &ServedCertificateFact| {
        let row = (
            "NotificationActive".to_string(),
            to_served_certificate_check_result(Some(said), false, None).map(|said| said.metadata),
            now - Duration::days(14),
        );
        let found = served_certificate_findings(Some(is), &[], InstallKind::DockerCompose);
        let found = serde_json::to_value(found.first().ok_or("a finding")?)?;
        let email = email_of_finding(&period("tls-served-certificate", found.clone(), found)?);
        Ok::<_, Box<dyn std::error::Error>>(email.ok_or("an email")?.is_told(
            &row,
            ServerAlertCondition::Failing,
            now,
        ))
    };
    let here = "oneuptime.example.com";
    let states = [Placeholder, Untrusted, WrongName, Expired, ExpiringSoon];
    for said in states {
        for is in states {
            assert_eq!(
                is_told(&served(said, here), &served(is, here))?,
                said == is,
                "said {said:?}, is {is:?}"
            );
        }
        let elsewhere = served(said, "status.example.com");
        assert!(!is_told(&elsewhere, &served(said, here))?, "{said:?}");
    }
    Ok(())
}

/// Behind PgBouncer its email says who waits for a connection there, not how many PostgreSQL has.
#[test]
fn the_email_of_postgresql_s_connections_speaks_for_its_own_count() -> TestResult {
    let now = at("2026-12-16T12:00:00Z")?;
    let email = email_of_subject(ServerAlertSubject::PostgresConnections, &no_signals())
        .ok_or("an email")?;
    let is_told = |result: &CapacityResult| {
        let row = (
            "NotificationActive".to_string(),
            Some(capacity_row(result)),
            now - Duration::minutes(5),
        );
        email.is_told(&row, ServerAlertCondition::Failing, now)
    };
    let count =
        |in_use: f64| evaluate_postgres(Some(PostgresReading { in_use, max: 100.0 }), false);
    assert!(is_told(&count(95.0)));
    // A warning: it is sent again within minutes once PostgreSQL's connections are nearly full.
    assert!(is_told(&count(85.0)));
    let waiting = evaluate_pgbouncer(
        Some(&PgBouncerReading {
            clients_waiting: vec![40.0, 42.0],
            max_wait_ms: 60_000.0,
            server_connections: Some(95.0),
            pool_size: Some(95.0),
        }),
        false,
    );
    assert!(is_critical(&waiting));
    assert!(!is_told(&waiting));
    Ok(())
}

/// A row of an email's stream.
async fn seed_stream_row(
    pool: &PgPool,
    stream: &str,
    status: &str,
    metadata: Value,
    created_at: DateTime<Utc>,
) -> Result<String, sqlx::Error> {
    seed_row(
        pool,
        "",
        "InstanceHealthLog",
        json!({
            "eventType": stream,
            "status": status,
            "message": "What the log says",
            "metadata": metadata,
            "createdAt": created_at.to_rfc3339(),
        }),
    )
    .await
}

#[tokio::test]
async fn every_thing_a_message_says_must_have_been_told_by_its_newest_email() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let earlier = now - Duration::minutes(30);
    let over = json!({ "resolvedEmailDelivered": true });
    let critical = || json!({ "notifiedAsCritical": true });
    seed_stream_row(&pool, DISK, "Resolved", over.clone(), earlier).await?;
    seed_stream_row(&pool, DISK, "NotificationActive", critical(), now).await?;
    seed_stream_row(&pool, WRAPAROUND, "NotificationActive", critical(), earlier).await?;
    seed_stream_row(&pool, QUEUE, "NotificationActive", critical(), earlier).await?;
    seed_stream_row(&pool, QUEUE, "Resolved", over, now).await?;
    let deleted =
        seed_stream_row(&pool, CERTIFICATE, "NotificationActive", critical(), now).await?;
    sqlx::query(r#"UPDATE "InstanceHealthLog" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted.parse::<Uuid>()?)
        .execute(&pool)
        .await?;

    let by = |stream: &'static str| Some(SaidByEmail::new(stream, Warning::SaidOnce));
    for (emails, needs_fixing, is_over) in [
        (vec![], false, false),
        (vec![None], false, false),
        (vec![by(DISK)], true, true),
        (vec![by(WRAPAROUND)], true, false),
        (vec![by(QUEUE)], false, true),
        (vec![by(CERTIFICATE)], false, false),
        (vec![by(DISK), by(WRAPAROUND)], true, false),
        (vec![by(DISK), by(QUEUE)], false, true),
        (vec![by(DISK), None], false, false),
    ] {
        assert_eq!(
            (
                is_told_by_email(&pool, &emails, ServerAlertCondition::Failing, now).await,
                is_told_by_email(&pool, &emails, ServerAlertCondition::Working, now).await,
            ),
            (needs_fixing, is_over),
            "{emails:?}"
        );
    }
    // Not to be read: their own email says it.
    let unreachable = unreachable_pg_pool()?;
    assert!(
        !is_told_by_email(
            &unreachable,
            &[by(DISK)],
            ServerAlertCondition::Failing,
            now
        )
        .await
    );
    Ok(())
}

/// Master admins whom nothing but their own email reaches, and what it took.
#[derive(Default)]
struct OwnEmail {
    sent: Mutex<Vec<(String, String)>>,
}

impl OwnEmail {
    /// What was emailed since it was last asked: to whom, and the words.
    fn take(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.sent.lock())
    }
}

#[async_trait]
impl ServerAlertSenders for OwnEmail {
    async fn push(&self, _title: &str, _body: &str, _click_action: &str, _tag: &str) -> bool {
        false
    }

    async fn sms(&self, _to: &str, _text: &str) -> bool {
        false
    }

    async fn email(&self, to: &str, title: &str, body: &str) -> bool {
        self.sent
            .lock()
            .push((to.to_string(), format!("{title}. {body}")));
        true
    }
}

/// One look of the job at what OneUptime Health found.
async fn look(
    pool: &PgPool,
    told: Option<&FindingsTold>,
    emails: &OwnEmail,
    now: DateTime<Utc>,
) -> FindingsTold {
    let deps = test_deps(pool.clone());
    let sender = ServerAlertDestinationSender::new(&deps);
    let mut destinations = TellDestinations::new(
        Vec::new(),
        None,
        &sender,
        "oneuptime.example.com",
        DestinationLinks::of(&deps),
        now,
    );
    let can_send = || state_of(None, None);
    tell_findings(
        pool,
        told.map(|told| state_json(&told.state)).as_ref(),
        &ServerAlertSettings::of(None, None, None, false, None),
        &ServerSendingStates {
            email: can_send(),
            sms: can_send(),
            call: can_send(),
            push: can_send(),
        },
        FindingAlertsOut {
            server_name: "oneuptime.example.com",
            health_url: None,
            is_enterprise_edition: false,
            senders: emails,
        },
        &mut destinations,
        now,
    )
    .await
}

/// A finding on record that needs fixing since `since`.
async fn seed_period(
    pool: &PgPool,
    finding: &Value,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let key = finding["id"].as_str().ok_or("a finding's id")?;
    sqlx::query(
        r#"INSERT INTO "InstanceHealthFindingPeriod"
           ("_id", "findingKey", "findingId", "level", "lastLevel", "openedAt", "lastSeenAt",
            "checkCount", "clearCheckCount", "worstFinding", "lastFinding", "fixSince", "version",
            "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'fix', 'fix', $4, $5, 6, 0, $6::jsonb, $6::jsonb, $4, 1, NOW(),
                   NOW())"#,
    )
    .bind(id)
    .bind(key)
    .bind(finding_kind(key))
    .bind(since)
    .bind(now)
    .bind(finding)
    .execute(pool)
    .await?;
    Ok(id)
}

/// What OneUptime Health says of a queue whose oldest job has waited an hour.
fn queue_behind(name: &str) -> TestResult<Value> {
    let found = finding(
        &format!("queue-backlog-{name}"),
        InstallationHealthLevel::Fix,
        InstallKind::DockerCompose,
    );
    Ok(serde_json::to_value(
        found.value("queue", name).value("count", "3").build(),
    )?)
}

/// What it says of PostgreSQL's transaction IDs, `percent` of the way to where it stops.
fn wraparound(percent: f64) -> TestResult<Value> {
    let snapshot = PostgresHealthSnapshot {
        transaction_id_age: Some(percent * 20_000_000.0),
        ..PostgresHealthSnapshot::default()
    };
    let finding = postgres_health_findings(
        &snapshot,
        &PostgresHealthSettings::default(),
        InstallKind::DockerCompose,
    )
    .into_iter()
    .find(|finding| finding.id == "postgres-wraparound")
    .ok_or("nothing is said of the transaction IDs")?;
    Ok(serde_json::to_value(finding)?)
}

/// PostgreSQL's disk at 90% was emailed twice: by its capacity email, and as a finding to fix. What
/// an email said is said once. What it did not say, though it is of the same kind, is emailed as
/// well: that a write was refused or that a slot fills the disk, that another queue is behind, that
/// what was a warning needs fixing. And so is that it is over, unless the email says that too.
#[tokio::test]
async fn what_an_email_said_is_not_emailed_again_and_what_it_did_not_say_is() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed_row(
        &pool,
        "",
        "User",
        json!({
            "email": "ada@example.com",
            "name": "Ada",
            "isMasterAdmin": true,
            "isDisabled": false,
            "isBlocked": false,
        }),
    )
    .await?;
    let now = Utc::now();
    let since = now - Duration::minutes(30);
    let critical = || json!({ "notifiedAsCritical": true });
    let warning = || json!({ "notifiedAsCritical": false });
    // The email of the queues named the Workflow queue, an hour behind.
    let workflow = [QueueReading {
        queue: "Workflow".to_string(),
        oldest_waiting_ms: Some(61.0 * 60_000.0),
    }];
    let named = || capacity_row(&evaluate_queues(&workflow, false, false));

    // What the finding's own message says when it is emailed; and whether that it is over is
    // emailed while the notification of the other email is on, and once that said it is over.
    for (what, finding, stream, row, says, is_over_emailed) in [
        (
            "how full the disk is",
            disk(92.0)?,
            DISK,
            critical(),
            None,
            [false, false],
        ),
        (
            "a disk that was a warning: its email says itself that it needs fixing",
            disk(92.0)?,
            DISK,
            warning(),
            None,
            [false, false],
        ),
        (
            "a write refused",
            disk_refused()?,
            DISK,
            critical(),
            Some("PostgreSQL refused a write"),
            [true, true],
        ),
        (
            "a slot that fills it",
            disk_with_slot(92.0, 30.0)?,
            DISK,
            critical(),
            Some("replica_1"),
            [true, true],
        ),
        (
            "the queue it named",
            queue_behind("Workflow")?,
            QUEUE,
            named(),
            None,
            [false, false],
        ),
        (
            "another queue",
            queue_behind("Telemetry")?,
            QUEUE,
            named(),
            Some("Telemetry"),
            // Once every queue is worked again, its email says so of all of them.
            [true, false],
        ),
        (
            "transaction IDs to fix",
            wraparound(80.0)?,
            WRAPAROUND,
            critical(),
            None,
            [true, true],
        ),
        (
            "transaction IDs that were a warning",
            wraparound(80.0)?,
            WRAPAROUND,
            warning(),
            Some("80%"),
            [true, true],
        ),
    ] {
        sqlx::query(r#"DELETE FROM "InstanceHealthFindingPeriod""#)
            .execute(&pool)
            .await?;
        sqlx::query(r#"DELETE FROM "InstanceHealthLog""#)
            .execute(&pool)
            .await?;
        let id = seed_period(&pool, &finding, since, now).await?;
        seed_stream_row(&pool, stream, "NotificationActive", row, since).await?;

        let emails = OwnEmail::default();
        let told = look(&pool, None, &emails, now).await;
        let sent = emails.take();
        assert_eq!(told.messages_told, 1, "{what}");
        match says {
            None => assert!(sent.is_empty(), "{what}: {sent:?}"),
            Some(says) => {
                assert_eq!(sent.len(), 1, "{what}: {sent:?}");
                for (to, words) in &sent {
                    assert_eq!(to, "ada@example.com");
                    assert!(words.contains(says), "{what}: {words}");
                }
            }
        }
        let is_told = |told: &FindingsTold, condition: ServerAlertCondition| {
            finding["id"]
                .as_str()
                .and_then(|key| told.state.get(key))
                .is_some_and(|told| told.told == condition)
        };
        assert!(is_told(&told, ServerAlertCondition::Failing), "{what}");
        // Said once: the next look emails nothing.
        look(&pool, Some(&told), &emails, now + Duration::minutes(5)).await;
        assert!(emails.take().is_empty(), "{what}");

        // It is over. The capacity email's own turn to say it is still to come, or it did.
        let later = now + Duration::minutes(20);
        sqlx::query(
            r#"UPDATE "InstanceHealthFindingPeriod"
               SET "clearedAt" = $2, "closedAt" = $2 WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(later)
        .execute(&pool)
        .await?;
        for (is_said_to_be_over, is_emailed) in [false, true].into_iter().zip(is_over_emailed) {
            if is_said_to_be_over {
                // Of the transaction IDs no email says it.
                let over = json!({ "resolvedEmailDelivered": stream != WRAPAROUND });
                seed_stream_row(&pool, stream, "Resolved", over, later).await?;
            }
            let over = look(&pool, Some(&told), &emails, later).await;
            assert!(is_told(&over, ServerAlertCondition::Working), "{what}");
            assert_eq!(
                emails.take().len(),
                usize::from(is_emailed),
                "{what}, that it is over; an email said so: {is_said_to_be_over}"
            );
        }
    }
    Ok(())
}
