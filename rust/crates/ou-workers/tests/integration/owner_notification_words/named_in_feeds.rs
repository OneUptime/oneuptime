//! A feed says of those a message went to that they were notified, and names nobody else.

use super::*;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::{record_or_defer_owner_email, EmailRollupDecision};
use std::collections::BTreeMap;

type Answer<T> = Result<T, Box<dyn std::error::Error>>;

/// A kind of record whose owners are told of its private notes.
struct Noted {
    table: &'static str,
    record_column: &'static str,
    event_type: &'static str,
    noun: &'static str,
}

const INCIDENT: Noted = Noted {
    table: "Incident",
    record_column: "incidentId",
    event_type: EVENT_INCIDENT_NOTE_POSTED,
    noun: "incident",
};

const NOTED: [Noted; 5] = [
    INCIDENT,
    Noted {
        table: "Alert",
        record_column: "alertId",
        event_type: EVENT_ALERT_NOTE_POSTED,
        noun: "alert",
    },
    Noted {
        table: "IncidentEpisode",
        record_column: "incidentEpisodeId",
        event_type: EVENT_INCIDENT_EPISODE_NOTE_POSTED,
        noun: "incident episode",
    },
    Noted {
        table: "AlertEpisode",
        record_column: "alertEpisodeId",
        event_type: EVENT_ALERT_EPISODE_NOTE_POSTED,
        noun: "alert episode",
    },
    Noted {
        table: "ScheduledMaintenance",
        record_column: "scheduledMaintenanceId",
        event_type: EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED,
        noun: "maintenance event",
    },
];

/// What the row of an owner a message went to says once the feed names them.
const NAMED: &str = "Sent, Written";
/// What the row of an owner says whom nothing went to.
const NOT_NAMED: &str = "Sent, NotWritten";

/// A project owned by Ana, Bo and Cy, and the mail that goes out of it.
struct World {
    pool: PgPool,
    deps: ExecutorDeps,
    mail: Arc<RecordingMail>,
    project_id: Uuid,
    people: [Uuid; 3],
}

impl World {
    async fn new(pool: PgPool) -> Answer<Self> {
        configure_smtp(&pool).await?;
        let (project_id, ana) = project_with_member(
            &pool,
            "Ana Lee",
            "ana@acme.test",
            EVENT_INCIDENT_CREATED_OWNER,
        )
        .await?;
        let bo = another_member(&pool, project_id, "Bo Chen", "bo@acme.test").await?;
        let cy = another_member(&pool, project_id, "Cy Diaz", "cy@acme.test").await?;
        let mail = Arc::new(RecordingMail::default());
        Ok(Self {
            deps: deps_with_mail(&pool, Arc::clone(&mail)),
            pool,
            mail,
            project_id,
            people: [ana, bo, cy],
        })
    }

    /// Whether `person` is told of `event_type` by email, and by text. By nothing else.
    async fn tell_by(
        &self,
        person: Uuid,
        event_type: &str,
        [by_email, by_text]: [bool; 2],
    ) -> TestResult {
        sqlx::query(
            r#"DELETE FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3"#,
        )
        .bind(self.project_id)
        .bind(person)
        .bind(event_type)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting"
               ("projectId", "userId", "eventType", "alertByEmail", "alertBySMS", "version")
               VALUES ($1, $2, $3, $4, $5, 1)"#,
        )
        .bind(self.project_id)
        .bind(person)
        .bind(event_type)
        .bind(by_email)
        .bind(by_text)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A record of `kind` that `owners` own.
    async fn record(&self, kind: &Noted, owners: &[Uuid]) -> Answer<Uuid> {
        let (pool, project_id) = (&self.pool, self.project_id);
        let record = insert_row(pool, kind.table, project_id, "title", "Payments").await?;
        let table = format!("{}OwnerUser", kind.table);
        for owner in owners {
            add_owner(
                pool,
                &table,
                kind.record_column,
                "userId",
                project_id,
                record,
                *owner,
            )
            .await?;
        }
        Ok(record)
    }

    /// `owners` no longer own `record`.
    async fn take_off(&self, kind: &Noted, record: Uuid, owners: &[Uuid]) -> TestResult {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{}OwnerUser" WHERE "{}" = $1 AND "userId" = ANY($2)"#,
            kind.table, kind.record_column
        )))
        .bind(record)
        .bind(owners)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Who is emailed of a private note on `record`, and what the row of each owner says then.
    async fn note_on(
        &self,
        kind: &Noted,
        record: Uuid,
    ) -> Answer<(Vec<String>, BTreeMap<Uuid, String>)> {
        let table = kind.table;
        let posted = note(
            &self.pool,
            &format!("{table}InternalNote"),
            self.project_id,
            kind.record_column,
            record,
            "Rolled back",
        )
        .await?;
        run_job(&self.deps, &format!("{table}Owner:SendsNotePostedEmail")).await?;
        let rows = deliveries(&self.pool, &format!("{table}InternalNotePosted"), posted).await?;
        let rows = rows.into_iter().map(|(owner, status, feed)| {
            let feed = feed.unwrap_or_default();
            (owner, format!("{status}, {feed}"))
        });
        Ok((self.emailed(), rows.collect()))
    }

    fn emailed(&self) -> Vec<String> {
        let sent = self.mail.take_sent().into_iter();
        sent.map(|email| email.to).collect()
    }

    /// What the feed of `record` says of its owners, with whom it names.
    async fn feed(&self, kind: &Noted, record: Uuid) -> Answer<Vec<(String, String)>> {
        let table = format!("{}Feed", kind.table);
        let items = owner_feed(&self.pool, &table, kind.record_column, record).await?;
        let said = items
            .into_iter()
            .map(|(said, names, _)| (said, names.unwrap_or_default()));
        Ok(said.collect())
    }
}

/// What the row of each owner says.
fn rows_of(rows: &[(Uuid, &str)]) -> BTreeMap<Uuid, String> {
    let rows = rows.iter();
    rows.map(|(owner, says)| (*owner, (*says).to_string()))
        .collect()
}

#[tokio::test]
async fn a_feed_names_only_the_owners_a_message_went_to() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, cy] = world.people;
    for kind in &NOTED {
        let noun = kind.noun;
        // Bo has it off on every channel, and Cy on by text, with no phone to text to.
        world.tell_by(ana, kind.event_type, [true, false]).await?;
        world.tell_by(bo, kind.event_type, [false, false]).await?;
        world.tell_by(cy, kind.event_type, [false, true]).await?;
        let record = world.record(kind, &[ana, bo, cy]).await?;

        let of_all = rows_of(&[(ana, NAMED), (bo, NOT_NAMED), (cy, NOT_NAMED)]);
        let (emailed, rows) = world.note_on(kind, record).await?;
        assert_eq!(emailed, ["ana@acme.test"], "{noun}");
        assert_eq!(rows, of_all, "{noun}");
        let owners_told = (
            "Owners were notified of the new private note.".to_string(),
            "- Ana Lee\n".to_string(),
        );
        assert_eq!(
            world.feed(kind, record).await?,
            std::slice::from_ref(&owners_told)
        );

        // Nothing goes to the owners who are left, so the feed does not say that it did.
        world.take_off(kind, record, &[ana]).await?;
        let (emailed, rows) = world.note_on(kind, record).await?;
        assert_eq!(emailed, Vec::<String>::new(), "{noun}");
        assert_eq!(rows, rows_of(&[(bo, NOT_NAMED), (cy, NOT_NAMED)]), "{noun}");
        assert_eq!(world.feed(kind, record).await?.len(), 1, "{noun}");

        // With no owners of its own, those of the project are told in their place.
        world.take_off(kind, record, &[bo, cy]).await?;
        let (emailed, rows) = world.note_on(kind, record).await?;
        assert_eq!(emailed, ["ana@acme.test"], "{noun}");
        assert_eq!(rows, of_all, "{noun}");
        let in_their_place = (
            format!("The Project Owners were notified of the new private note, as this {noun} has no owners yet."),
            "- Ana Lee\n".to_string(),
        );
        assert_eq!(
            world.feed(kind, record).await?,
            [owners_told, in_their_place]
        );

        world.tell_by(ana, kind.event_type, [false, false]).await?;
        let (emailed, rows) = world.note_on(kind, record).await?;
        assert_eq!(emailed, Vec::<String>::new(), "{noun}");
        let of_nobody = rows_of(&[(ana, NOT_NAMED), (bo, NOT_NAMED), (cy, NOT_NAMED)]);
        assert_eq!(rows, of_nobody, "{noun}");
        assert_eq!(world.feed(kind, record).await?.len(), 2, "{noun}");
    }
    Ok(())
}

#[tokio::test]
async fn an_owner_whose_email_waits_for_the_rollup_is_named() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, _] = world.people;
    world
        .tell_by(ana, INCIDENT.event_type, [true, false])
        .await?;
    world
        .tell_by(bo, INCIDENT.event_type, [false, false])
        .await?;
    sqlx::query(r#"UPDATE "UserNotificationEmailRollupSetting" SET "isEnabled" = TRUE"#)
        .execute(&world.pool)
        .await?;
    let envelope = EmailEnvelope::default();
    for _ in 0..4 {
        let sent = record_or_defer_owner_email(
            &world.pool,
            world.project_id,
            ana,
            "ana@acme.test",
            INCIDENT.event_type,
            &envelope,
            Utc::now(),
        );
        assert_eq!(sent.await, EmailRollupDecision::SendNow);
    }

    let incident = world.record(&INCIDENT, &[ana, bo]).await?;
    let (emailed, rows) = world.note_on(&INCIDENT, incident).await?;
    assert_eq!(emailed, Vec::<String>::new(), "it waits for the others");
    assert_eq!(rows, rows_of(&[(ana, NAMED), (bo, NOT_NAMED)]));
    assert_eq!(
        world.feed(&INCIDENT, incident).await?,
        [(
            "Owners were notified of the new private note.".to_string(),
            "- Ana Lee\n".to_string()
        )]
    );
    Ok(())
}

/// A run that stopped before it took the incident wrote down that Bo is told of it. The page
/// reached him since, and he has the notice off.
#[tokio::test]
async fn an_owner_the_page_reached_stands_apart_though_nothing_else_went_to_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, _] = world.people;
    world
        .tell_by(bo, EVENT_INCIDENT_CREATED_OWNER, [false, false])
        .await?;
    let incident = world.record(&INCIDENT, &[ana, bo]).await?;
    sqlx::query(
        r#"UPDATE "Incident"
           SET "isOwnerNotifiedOfResourceCreation" = FALSE,
               "createdAt" = NOW() - INTERVAL '10 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(incident)
    .execute(&world.pool)
    .await?;
    page_reached(
        &world.pool,
        world.project_id,
        bo,
        "triggeredByIncidentId",
        incident,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
            "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "version")
           VALUES ($1, 'IncidentCreated', $2, $2, 1, $3, FALSE, 'Pending', 0, NOW(), 'Pending', 1)"#,
    )
    .bind(world.project_id)
    .bind(incident)
    .bind(bo)
    .execute(&world.pool)
    .await?;

    run_job(&world.deps, "IncidentOwner:SendCreatedResourceEmail").await?;
    assert_eq!(world.emailed(), ["ana@acme.test"]);
    assert_eq!(
        world.feed(&INCIDENT, incident).await?,
        [(
            "Owners were notified that this incident was created.".to_string(),
            "- Ana Lee\n\nNot notified again, as the on-call page reached them: Bo Chen.\n"
                .to_string()
        )]
    );
    Ok(())
}
