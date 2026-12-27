//! Which email says what a subject or a finding says, how long it speaks for
//! it, and whom that leaves to be emailed.

use async_trait::async_trait;
use ou_admin::health_catalogue::finding_kind;
use ou_admin::postgres_health::{
    postgres_health_findings, IdleSlot, PostgresHealthSettings, PostgresHealthSnapshot,
    PostgresVolume, PostgresVolumeSource,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_config::setup::InstallKind;
use ou_db_pg::disk_full_writes::DiskFullWrite;
use parking_lot::Mutex;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::executors::finding_alerts::{
    state_json, tell_findings, FindingAlertsOut, FindingsTold, ServerAlertSenders,
    ServerAlertSettings,
};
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
    })
}

#[test]
fn three_subjects_have_a_capacity_email_that_says_the_same() {
    let with_email: Vec<_> = SUBJECTS_TOLD
        .into_iter()
        .filter_map(|subject| Some((subject, email_of_subject(subject)?)))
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

#[test]
fn a_finding_s_email_is_the_one_that_says_the_same() -> TestResult {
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
        let period = period(key, json!({ "id": key }), json!({ "id": key }))?;
        assert_eq!(email_of_finding(&period), email, "{key}");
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
            email_of_finding(&period),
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
    let over = json!({ "resolvedEmailDelivered": true });
    let hour = Duration::hours(1);
    let moment = Duration::milliseconds(1);
    for (stream, status, metadata, age, needs_fixing, is_over) in [
        // On for days: it said what needs fixing, and is to say when it is over.
        (
            DISK,
            "NotificationActive",
            None,
            Duration::days(3),
            true,
            true,
        ),
        // Another email said it in its place, which says nothing when it is over.
        (
            DISK,
            "NotificationActive",
            Some(json!({ "toldElsewhere": true })),
            hour,
            true,
            false,
        ),
        // No capacity email: none says that it is over.
        (WRAPAROUND, "NotificationActive", None, hour, true, false),
        (CERTIFICATE, "NotificationActive", None, hour, true, false),
        // It said that it is over, for an hour.
        (
            DISK,
            "Resolved",
            Some(over.clone()),
            Duration::zero(),
            false,
            true,
        ),
        (
            DISK,
            "Resolved",
            Some(over.clone()),
            hour - moment,
            false,
            true,
        ),
        (DISK, "Resolved", Some(over.clone()), hour, false, false),
        // It went out while this message was on its way.
        (DISK, "Resolved", Some(over.clone()), -moment, false, true),
        (
            DISK,
            "Resolved",
            Some(over.clone()),
            moment - hour,
            false,
            true,
        ),
        // From a clock far ahead of this one.
        (DISK, "Resolved", Some(over.clone()), -hour, false, false),
        // Over, and no email said so.
        (
            DISK,
            "Resolved",
            Some(json!({ "resolvedEmailDelivered": false })),
            moment,
            false,
            false,
        ),
        (DISK, "Resolved", None, moment, false, false),
        // On its way, or taken by nobody.
        (DISK, "Running", None, moment, false, false),
        (DISK, "Failed", Some(over), moment, false, false),
    ] {
        let row = (status.to_string(), metadata, now - age);
        assert_eq!(
            (
                is_told_by(stream, &row, ServerAlertCondition::Failing, now),
                is_told_by(stream, &row, ServerAlertCondition::Working, now),
            ),
            (needs_fixing, is_over),
            "{stream}: {row:?}"
        );
    }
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
    seed_stream_row(&pool, DISK, "Resolved", over.clone(), earlier).await?;
    seed_stream_row(&pool, DISK, "NotificationActive", json!({}), now).await?;
    seed_stream_row(&pool, WRAPAROUND, "NotificationActive", json!({}), earlier).await?;
    seed_stream_row(&pool, QUEUE, "NotificationActive", json!({}), earlier).await?;
    seed_stream_row(&pool, QUEUE, "Resolved", over, now).await?;
    let deleted = seed_stream_row(&pool, CERTIFICATE, "NotificationActive", json!({}), now).await?;
    sqlx::query(r#"UPDATE "InstanceHealthLog" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted.parse::<Uuid>()?)
        .execute(&pool)
        .await?;

    let streams: [(&[Option<&'static str>], bool, bool); 9] = [
        (&[], false, false),
        (&[None], false, false),
        (&[Some(DISK)], true, true),
        (&[Some(WRAPAROUND)], true, false),
        (&[Some(QUEUE)], false, true),
        (&[Some(CERTIFICATE)], false, false),
        (&[Some(DISK), Some(WRAPAROUND)], true, false),
        (&[Some(DISK), Some(QUEUE)], false, true),
        (&[Some(DISK), None], false, false),
    ];
    for (streams, needs_fixing, is_over) in streams {
        assert_eq!(
            (
                is_told_by_email(&pool, streams, ServerAlertCondition::Failing, now).await,
                is_told_by_email(&pool, streams, ServerAlertCondition::Working, now).await,
            ),
            (needs_fixing, is_over),
            "{streams:?}"
        );
    }
    // Not to be read: their own email says it.
    let unreachable = unreachable_pg_pool()?;
    assert!(
        !is_told_by_email(
            &unreachable,
            &[Some(DISK)],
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

/// PostgreSQL's disk at 90% was emailed twice: by its capacity email, and as
/// a finding to fix. Now once; and what the capacity email does not say, that
/// a write was refused or that a slot fills the disk, is emailed too, and so
/// is that it is over.
#[tokio::test]
async fn postgres_s_disk_is_emailed_once_and_a_refused_write_on_its_own() -> TestResult {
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
    let opened_at = now - Duration::minutes(30);

    for (what, finding, says) in [
        ("how full it is", disk(92.0)?, None),
        (
            "a write refused",
            disk_refused()?,
            Some("PostgreSQL refused a write"),
        ),
        (
            "a slot that fills it",
            disk_with_slot(92.0, 30.0)?,
            Some("replica_1"),
        ),
    ] {
        sqlx::query(r#"DELETE FROM "InstanceHealthFindingPeriod""#)
            .execute(&pool)
            .await?;
        sqlx::query(r#"DELETE FROM "InstanceHealthLog""#)
            .execute(&pool)
            .await?;
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "InstanceHealthFindingPeriod"
               ("_id", "findingKey", "findingId", "level", "lastLevel", "openedAt", "lastSeenAt",
                "checkCount", "clearCheckCount", "worstFinding", "lastFinding", "version",
                "createdAt", "updatedAt")
               VALUES ($1, 'postgres-disk', 'postgres-disk', 'fix', 'fix', $2, $3, 6, 0,
                       $4::jsonb, $4::jsonb, 1, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(opened_at)
        .bind(now)
        .bind(&finding)
        .execute(&pool)
        .await?;
        seed_stream_row(&pool, DISK, "NotificationActive", json!({}), opened_at).await?;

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
            told.state
                .get("postgres-disk")
                .is_some_and(|told| told.told == condition)
        };
        assert!(is_told(&told, ServerAlertCondition::Failing), "{what}");

        // It has room again. The capacity email's own turn is still to come,
        // or it said so already: once is enough either way.
        let later = now + Duration::minutes(20);
        sqlx::query(
            r#"UPDATE "InstanceHealthFindingPeriod"
               SET "clearedAt" = $2, "closedAt" = $2 WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(later)
        .execute(&pool)
        .await?;
        for is_capacity_email_sent in [false, true] {
            if is_capacity_email_sent {
                seed_stream_row(
                    &pool,
                    DISK,
                    "Resolved",
                    json!({ "resolvedEmailDelivered": true }),
                    later,
                )
                .await?;
            }
            let over = look(&pool, Some(&told), &emails, later).await;
            assert!(is_told(&over, ServerAlertCondition::Working), "{what}");
            assert_eq!(
                emails.take().len(),
                usize::from(says.is_some()),
                "{what}, that it is over; the capacity email said so: {is_capacity_email_sent}"
            );
        }
    }
    Ok(())
}
