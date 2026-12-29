//! A feed says of those a message went to, and of nobody else, that they were notified. It names
//! the others apart, with why nothing reached them, and says when that was everybody.

use super::*;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::{record_or_defer_owner_email, EmailRollupDecision};
use ou_workers::user_notifications::{
    EVENT_ALERT_EPISODE_CREATED, EVENT_INCIDENT_EPISODE_STATE_CHANGED,
};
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

/// What the feed says of whoever has a notification off, and of whoever has it on where nothing
/// is set up, before their names.
const OFF: &str = "Not notified, as this notification is off in their settings: ";
const NOT_SET_UP: &str = "Not notified, as no channel they turned on for it is set up: ";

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
        for owner in owners {
            self.record_owned_by(kind, record, *owner).await?;
        }
        Ok(record)
    }

    /// `owner` owns `record` too, from now on.
    async fn record_owned_by(&self, kind: &Noted, record: Uuid, owner: Uuid) -> TestResult {
        let table = format!("{}OwnerUser", kind.table);
        let column = kind.record_column;
        add_owner(
            &self.pool,
            &table,
            column,
            "userId",
            self.project_id,
            record,
            owner,
        )
        .await?;
        Ok(())
    }

    /// That the on-call page of `incident` reached `person`.
    async fn page_reached(&self, person: Uuid, incident: Uuid) -> TestResult {
        let column = "triggeredByIncidentId";
        page_reached(&self.pool, self.project_id, person, column, incident).await?;
        Ok(())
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
        let why_not = format!("{OFF}Bo Chen.\n\n{NOT_SET_UP}Cy Diaz.\n");
        let names = format!("- Ana Lee\n\n{why_not}");
        let mut said = vec![(
            "Owners were notified of the new private note.".to_string(),
            names.clone(),
        )];
        assert_eq!(world.feed(kind, record).await?, said);

        // Nothing goes to the owners who are left, so the feed says that it did not.
        world.take_off(kind, record, &[ana]).await?;
        let (emailed, rows) = world.note_on(kind, record).await?;
        assert_eq!(emailed, Vec::<String>::new(), "{noun}");
        assert_eq!(rows, rows_of(&[(bo, NOT_NAMED), (cy, NOT_NAMED)]), "{noun}");
        said.push((
            "No owners were notified of the new private note.".to_string(),
            why_not,
        ));
        assert_eq!(world.feed(kind, record).await?, said);

        // With no owners of its own, those of the project are told in their place.
        world.take_off(kind, record, &[bo, cy]).await?;
        let (emailed, rows) = world.note_on(kind, record).await?;
        assert_eq!(emailed, ["ana@acme.test"], "{noun}");
        assert_eq!(rows, of_all, "{noun}");
        said.push((
            format!("The Project Owners were notified of the new private note, as this {noun} has no owners yet."),
            names,
        ));
        assert_eq!(world.feed(kind, record).await?, said);

        world.tell_by(ana, kind.event_type, [false, false]).await?;
        let (emailed, rows) = world.note_on(kind, record).await?;
        assert_eq!(emailed, Vec::<String>::new(), "{noun}");
        let of_nobody = rows_of(&[(ana, NOT_NAMED), (bo, NOT_NAMED), (cy, NOT_NAMED)]);
        assert_eq!(rows, of_nobody, "{noun}");
        said.push((
            format!("None of the Project Owners were notified of the new private note. This {noun} has no owners yet."),
            format!("{OFF}Ana Lee, Bo Chen.\n\n{NOT_SET_UP}Cy Diaz.\n"),
        ));
        assert_eq!(world.feed(kind, record).await?, said);

        // A note is told of only once somebody turned it on: nobody did, and nobody is missed.
        world.tell_by(cy, kind.event_type, [false, false]).await?;
        let (_, rows) = world.note_on(kind, record).await?;
        assert_eq!(rows, of_nobody, "{noun}");
        assert_eq!(world.feed(kind, record).await?, said);
    }
    Ok(())
}

/// A record that is made, or changes state, and what each kind of it is called in its feed.
struct Moved {
    kind: Noted,
    created: &'static str,
    changed: &'static str,
    created_column: &'static str,
    state: &'static str,
    state_column: &'static str,
    /// Whether its owners are told of both until they turn that off.
    is_told_by_default: bool,
}

const fn moved(
    kind: Noted,
    [created, changed]: [&'static str; 2],
    created_column: &'static str,
    [state, state_column]: [&'static str; 2],
) -> Moved {
    Moved {
        kind,
        created,
        changed,
        created_column,
        state,
        state_column,
        is_told_by_default: true,
    }
}

const CREATED_RECORD: &str = "isOwnerNotifiedOfResourceCreation";
const CREATED_EPISODE: &str = "isOwnerNotifiedOfEpisodeCreation";
const INCIDENT_STATE: [&str; 2] = ["IncidentState", "incidentStateId"];
const ALERT_STATE: [&str; 2] = ["AlertState", "alertStateId"];

const MOVED: [Moved; 5] = {
    let [incident, alert, incident_episode, alert_episode, maintenance] = NOTED;
    [
        moved(
            incident,
            [EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_STATE_CHANGED],
            CREATED_RECORD,
            INCIDENT_STATE,
        ),
        moved(
            alert,
            [EVENT_ALERT_CREATED_OWNER, EVENT_ALERT_STATE_CHANGED],
            "isOwnerNotifiedOfAlertCreation",
            ALERT_STATE,
        ),
        moved(
            incident_episode,
            [
                EVENT_INCIDENT_EPISODE_CREATED,
                EVENT_INCIDENT_EPISODE_STATE_CHANGED,
            ],
            CREATED_EPISODE,
            INCIDENT_STATE,
        ),
        moved(
            alert_episode,
            [
                EVENT_ALERT_EPISODE_CREATED,
                EVENT_ALERT_EPISODE_STATE_CHANGED,
            ],
            CREATED_EPISODE,
            ALERT_STATE,
        ),
        Moved {
            is_told_by_default: false,
            ..moved(
                maintenance,
                [
                    EVENT_SCHEDULED_MAINTENANCE_CREATED,
                    EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
                ],
                CREATED_RECORD,
                ["ScheduledMaintenanceState", "scheduledMaintenanceStateId"],
            )
        },
    ]
};

impl World {
    /// `record`'s owners are told that it was made ten minutes ago: who is emailed.
    async fn created(&self, moved: &Moved, record: Uuid) -> Answer<Vec<String>> {
        let table = moved.kind.table;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "{}" = FALSE, "createdAt" = NOW() - INTERVAL '10 minutes'
               WHERE "_id" = $1"#,
            moved.created_column
        )))
        .bind(record)
        .execute(&self.pool)
        .await?;
        run_job(
            &self.deps,
            &format!("{table}Owner:SendCreatedResourceEmail"),
        )
        .await?;
        Ok(self.emailed())
    }

    /// `record`'s owners are told that it is resolved: who is emailed.
    async fn resolved(&self, moved: &Moved, record: Uuid) -> Answer<Vec<String>> {
        let table = moved.kind.table;
        let (pool, project_id) = (&self.pool, self.project_id);
        let resolved = state(pool, moved.state, project_id, "Resolved", "#22c55e").await?;
        state_change(
            pool,
            &format!("{table}StateTimeline"),
            project_id,
            moved.kind.record_column,
            record,
            moved.state_column,
            resolved,
            Utc::now() - ChronoDuration::minutes(1),
            false,
        )
        .await?;
        run_job(&self.deps, &format!("{table}Owner:SendStateChangeEmail")).await?;
        Ok(self.emailed())
    }

    /// What is on its way to an owner of any notification was last tried `minutes` ago.
    async fn let_pass(&self, minutes: i32) -> TestResult {
        sqlx::query(
            r#"UPDATE "OwnerNotificationDelivery"
               SET "attemptedAt" = "attemptedAt" - make_interval(mins => $1)"#,
        )
        .bind(minutes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// That a run which stopped ten minutes ago left `owner`'s row of the notification of `kind`
    /// about `event` as `status` says, its feed item still to write.
    async fn left_at(&self, kind: &str, event: Uuid, owner: Uuid, status: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "OwnerNotificationDelivery"
               ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
                "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "version")
               VALUES ($1, $2, $3, $3, 1, $4, FALSE, $5, 1, NOW() - INTERVAL '10 minutes',
                       'Pending', 1)"#,
        )
        .bind(self.project_id)
        .bind(kind)
        .bind(event)
        .bind(owner)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// The issue itself: everybody has the notification off, so the feed says that nobody was told,
/// and why, each time - where owners are told until they turn it off.
#[tokio::test]
async fn a_feed_says_that_nobody_was_told_of_what_owners_are_told_by_default() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, cy] = world.people;
    for moved in &MOVED {
        let noun = moved.kind.noun;
        for person in world.people {
            for event_type in [moved.created, moved.changed] {
                world.tell_by(person, event_type, [false, false]).await?;
            }
        }
        let record = world.record(&moved.kind, &[ana, bo]).await?;
        assert_eq!(
            world.created(moved, record).await?,
            Vec::<String>::new(),
            "{noun}"
        );
        assert_eq!(
            world.resolved(moved, record).await?,
            Vec::<String>::new(),
            "{noun}"
        );
        let feed = world.feed(&moved.kind, record).await?;
        if !moved.is_told_by_default {
            assert_eq!(
                feed,
                [],
                "{noun}: nobody turned it on, and nobody is missed"
            );
            continue;
        }
        let of_both = format!("{OFF}Ana Lee, Bo Chen.\n");
        let created = format!("No owners were notified that this {noun} was created, as this notification is off in their settings.");
        let resolved = format!("No owners were notified that this {noun} is now **Resolved**, as this notification is off in their settings.");
        let said = [(created, of_both.clone()), (resolved, of_both)];
        assert_eq!(feed, said);

        // Later runs find nobody left to tell, and say it no second time.
        world.let_pass(30).await?;
        for job in ["SendCreatedResourceEmail", "SendStateChangeEmail"] {
            run_job(&world.deps, &format!("{}Owner:{job}", moved.kind.table)).await?;
        }
        assert_eq!(world.feed(&moved.kind, record).await?, said);

        // A record nobody owns, of which the project's owners hear in their place, or do not.
        let record = world.record(&moved.kind, &[]).await?;
        assert_eq!(
            world.created(moved, record).await?,
            Vec::<String>::new(),
            "{noun}"
        );
        assert_eq!(
            world.feed(&moved.kind, record).await?,
            [(
                format!("None of the Project Owners were notified that this {noun} was created, as this notification is off in their settings. It has no owners yet."),
                format!("{OFF}Ana Lee, Bo Chen, Cy Diaz.\n"),
            )]
        );

        // Cy, who has it on, is told; the others are named as they are.
        world.tell_by(cy, moved.changed, [true, false]).await?;
        world.record_owned_by(&moved.kind, record, cy).await?;
        world.record_owned_by(&moved.kind, record, bo).await?;
        assert_eq!(world.resolved(moved, record).await?, ["cy@acme.test"]);
        let feed = world.feed(&moved.kind, record).await?;
        let link = format!(
            "- [Cy Diaz](https://app.example.com/dashboard/{}/users/{cy})\n\n{OFF}Bo Chen.\n",
            world.project_id
        );
        assert_eq!(
            feed.last(),
            Some(&(
                format!("Owners were notified that this {noun} is now **Resolved**."),
                link
            ))
        );
    }
    Ok(())
}

/// Whoever turned off each alert that joins an episode asked to hear less: its feed, which has an
/// entry of the alert itself, does not say each time that they did not hear.
#[tokio::test]
async fn an_episodes_feed_says_nothing_of_members_its_owners_chose_not_to_hear_of() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, _] = world.people;
    for (kind, member_of, event_type, taken) in [
        (
            &NOTED[2],
            "Incident",
            EVENT_INCIDENT_ADDED_TO_EPISODE,
            "isOwnerNotifiedOfIncidentAdded",
        ),
        (
            &NOTED[3],
            "Alert",
            EVENT_ALERT_ADDED_TO_EPISODE,
            "isOwnerNotifiedOfAlertAdded",
        ),
    ] {
        let (table, noun) = (kind.table, member_of.to_lowercase());
        for person in [ana, bo] {
            world.tell_by(person, event_type, [false, false]).await?;
        }
        let episode = world.record(kind, &[ana, bo]).await?;
        let (pool, project_id) = (&world.pool, world.project_id);
        let joins = || async {
            let record = insert_row(pool, member_of, project_id, "title", "Payments").await?;
            let member =
                insert_row(pool, &format!("{table}Member"), project_id, "name", "").await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}Member" SET "{taken}" = "_id" <> $1,
                          "{episode_column}" = CASE WHEN "_id" = $1 THEN $2 ELSE "{episode_column}" END,
                          "{noun}Id" = CASE WHEN "_id" = $1 THEN $3 ELSE "{noun}Id" END"#,
                episode_column = kind.record_column,
            )))
            .bind(member)
            .bind(episode)
            .bind(record)
            .execute(pool)
            .await?;
            run_job(
                &world.deps,
                &format!("{table}Owner:Send{member_of}AddedEmail"),
            )
            .await?;
            Answer::Ok(world.emailed())
        };
        assert_eq!(joins().await?, Vec::<String>::new(), "{noun}");
        assert_eq!(world.feed(kind, episode).await?, [], "{noun}");

        // Bo has it on by text, with no phone to text to: that he did not choose.
        world.tell_by(bo, event_type, [false, true]).await?;
        assert_eq!(joins().await?, Vec::<String>::new(), "{noun}");
        assert_eq!(
            world.feed(kind, episode).await?,
            [(
                format!("No owners were notified that 1 {noun} was added to this episode."),
                format!("{OFF}Ana Lee.\n\n{NOT_SET_UP}Bo Chen.\n"),
            )]
        );
    }
    Ok(())
}

/// Nobody answers the mail server. The feed waits until no attempt is left, and says then that
/// nobody was told; once the server is back within them, it names who was.
#[tokio::test]
async fn a_feed_says_that_every_attempt_failed_once_none_is_left() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, _] = world.people;
    let [incident, ..] = &MOVED;
    for (owner, on) in [(ana, true), (bo, false)] {
        world
            .tell_by(owner, EVENT_INCIDENT_STATE_CHANGED, [on, false])
            .await?;
    }
    let job = "IncidentOwner:SendStateChangeEmail";
    let (failing, back) = (
        world.record(&INCIDENT, &[ana, bo]).await?,
        world.record(&INCIDENT, &[ana]).await?,
    );

    world.mail.is_away.store(true, Ordering::Relaxed);
    world.resolved(incident, failing).await?;
    for attempt in 2..=5 {
        assert_eq!(world.feed(&INCIDENT, failing).await?, [], "try {attempt}");
        world.let_pass(3).await?;
        run_job(&world.deps, job).await?;
    }
    let said = [(
        "No owners were notified that this incident is now **Resolved**.".to_string(),
        format!("{OFF}Bo Chen.\n\nNot notified, as every attempt to reach them failed: Ana Lee.\n"),
    )];
    assert_eq!(world.feed(&INCIDENT, failing).await?, said);
    world.let_pass(3).await?;
    run_job(&world.deps, job).await?;
    assert_eq!(world.feed(&INCIDENT, failing).await?, said, "said once");

    world.resolved(incident, back).await?;
    assert_eq!(world.feed(&INCIDENT, back).await?, []);
    world.mail.is_away.store(false, Ordering::Relaxed);
    world.let_pass(3).await?;
    run_job(&world.deps, job).await?;
    assert_eq!(world.emailed(), ["ana@acme.test"]);
    assert_eq!(
        world.feed(&INCIDENT, back).await?,
        [(
            "Owners were notified that this incident is now **Resolved**.".to_string(),
            format!(
                "- [Ana Lee](https://app.example.com/dashboard/{}/users/{ana})\n",
                world.project_id
            ),
        )]
    );
    Ok(())
}

/// The page told Ana of the incident, and Bo turned the notice off: the page has entries of its
/// own, and that no owner was told would be untrue.
#[tokio::test]
async fn a_feed_does_not_say_that_nobody_was_told_when_the_page_reached_an_owner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, _] = world.people;
    let [incident, ..] = &MOVED;
    world.tell_by(bo, incident.created, [false, false]).await?;
    let paged = world.record(&INCIDENT, &[ana, bo]).await?;
    world.page_reached(ana, paged).await?;
    assert_eq!(world.created(incident, paged).await?, Vec::<String>::new());
    let rows = deliveries(&world.pool, "IncidentCreated", paged).await?;
    assert_eq!(rows.len(), 1, "Bo is written down, and Ana is not");
    assert_eq!(world.feed(&INCIDENT, paged).await?, []);
    Ok(())
}

/// What a run that stopped left: the next one says as much of it as is known, and no more.
#[tokio::test]
async fn what_a_stopped_run_left_is_said_as_far_as_it_is_known() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let [ana, bo, cy] = world.people;
    let [incident, ..] = &MOVED;
    for person in [bo, cy] {
        world
            .tell_by(person, incident.created, [false, false])
            .await?;
    }
    let owners_were = "Owners were notified that this incident was created.".to_string();
    let [named, paged, unknown, alone] = [
        world.record(&INCIDENT, &[ana, bo, cy]).await?,
        world.record(&INCIDENT, &[ana, bo]).await?,
        world.record(&INCIDENT, &[ana, bo]).await?,
        world.record(&INCIDENT, &[bo]).await?,
    ];
    sqlx::query(r#"UPDATE "Incident" SET "isOwnerNotifiedOfResourceCreation" = TRUE"#)
        .execute(&world.pool)
        .await?;
    // Ana was told, Cy was not yet, and the page had reached Bo, whom no row is of.
    world.left_at("IncidentCreated", named, ana, "Sent").await?;
    world
        .left_at("IncidentCreated", named, cy, "Pending")
        .await?;
    world.page_reached(bo, named).await?;
    // The page had reached Ana, and Bo is still to be told.
    world
        .left_at("IncidentCreated", paged, bo, "Pending")
        .await?;
    world.page_reached(ana, paged).await?;
    // It stopped while it told Bo: with Ana, who was told, and alone.
    world
        .left_at("IncidentCreated", unknown, ana, "Sent")
        .await?;
    world
        .left_at("IncidentCreated", unknown, bo, "Sending")
        .await?;
    world
        .left_at("IncidentCreated", alone, bo, "Sending")
        .await?;

    for _ in 0..2 {
        run_job(&world.deps, "IncidentOwner:SendCreatedResourceEmail").await?;
        assert_eq!(world.emailed(), Vec::<String>::new());
        assert_eq!(
            world.feed(&INCIDENT, named).await?,
            [(
                owners_were.clone(),
                format!("- Ana Lee\n\nNot notified again, as the on-call page reached them: Bo Chen.\n\n{OFF}Cy Diaz.\n"),
            )]
        );
        assert_eq!(world.feed(&INCIDENT, paged).await?, []);
        assert_eq!(
            world.feed(&INCIDENT, unknown).await?,
            [(
                owners_were.clone(),
                "- Ana Lee\n\nIt is not known whether this reached them: Bo Chen.\n".to_string(),
            )]
        );
        assert_eq!(world.feed(&INCIDENT, alone).await?, []);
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
            format!("- Ana Lee\n\n{OFF}Bo Chen.\n")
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
    world.page_reached(bo, incident).await?;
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
