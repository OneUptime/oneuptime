//! What becomes of a public note in a project that asks for approval (Node's
//! `PublicNoteApprovalEngine`), over Node's tables. Notes are written through the service every
//! write of the Dashboard and the API runs through, and decided on where people decide: on the
//! note's page, or with the button of a message in a chat. What is looked at is what follows: the
//! note, the feed and the channels of its record, who is asked next, the pictures its readers
//! may open, and the workflows that start.

use super::public_note_approvers_pg::{
    ids, join, object, read_message, TestResult, World, ANA, BOB, CY, DEE, EVE, HOST, INCIDENT,
    LEGAL, MATTERMOST_DM, PROJ, SECRET,
};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_domain_incidents::public_note_approvals::PublicNoteAsks;
use ou_notifications::chat_members::{ChatMember, ChatRefusal};
use ou_notifications::public_note_approval::{
    read_public_note_approval_value, PublicNoteApprovalPresses, PublicNoteApprovalValue,
    PublicNoteKind, PublicNotePress, PublicNotePressed, APPROVE_PUBLIC_NOTE,
};
use ou_notifications::workspace_bot_posts::verify_mattermost_action_press;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgConnection};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

const EPISODE: Uuid = Uuid::from_u128(0x44444444_4444_4444_8444_444444444442);
pub(crate) const EVENT: Uuid = Uuid::from_u128(0x44444444_4444_4444_8444_444444444443);

/// What the approvers are in Slack.
const ACCOUNTS: [(Uuid, &str); 3] = [(BOB, "U0BOB"), (CY, "U0CY"), (DEE, "U0DEE")];

/// The public notes on one kind of record, and the record they are on here.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Notes {
    pub(crate) kind: PublicNoteKind,
    path: &'static str,
    pub(crate) record: Uuid,
    pub(crate) record_column: &'static str,
    /// What the record is called, and where its page is.
    record_name: &'static str,
    page: &'static str,
    feed: &'static str,
}

const INCIDENTS: Notes = Notes {
    kind: PublicNoteKind::Incident,
    path: "/incident-public-note",
    record: INCIDENT,
    record_column: "incidentId",
    record_name: "Incident INC-42",
    page: "incidents",
    feed: "IncidentFeed",
};
pub(crate) const EVERY_KIND: [Notes; 3] = [
    INCIDENTS,
    Notes {
        kind: PublicNoteKind::IncidentEpisode,
        path: "/incident-episode-public-note",
        record: EPISODE,
        record_column: "incidentEpisodeId",
        record_name: "Episode EP-7",
        page: "incidents/episodes",
        feed: "IncidentEpisodeFeed",
    },
    Notes {
        kind: PublicNoteKind::ScheduledMaintenance,
        path: "/scheduled-maintenance-public-note",
        record: EVENT,
        record_column: "scheduledMaintenanceId",
        record_name: "Scheduled Maintenance SM-5",
        page: "scheduled-maintenance-events",
        feed: "ScheduledMaintenanceFeed",
    },
];

impl Notes {
    pub(crate) fn table(self) -> &'static str {
        self.kind.note_table()
    }

    fn record_page(self) -> String {
        format!(
            "https://{HOST}/dashboard/{PROJ}/{}/{}",
            self.page, self.record
        )
    }

    /// The record, as its feed names it.
    fn on(self) -> String {
        format!("[{}]({})", self.record_name, self.record_page())
    }

    /// The record, as a chat names it: a link to its public notes.
    fn on_in_chat(self) -> String {
        format!(
            "[{}]({}/public-notes)",
            self.record_name,
            self.record_page()
        )
    }
}

/// Where a person decides on a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// The note's page in the Dashboard.
    Page,
    /// The message that asks them, in a chat.
    Chat,
}

pub(crate) const PLACES: [Place; 2] = [Place::Page, Place::Chat];

pub(crate) const APPROVE: PublicNotePress<'static> = PublicNotePress::Approve;

pub(crate) fn reject(reason: &str) -> PublicNotePress<'_> {
    PublicNotePress::Reject { reason }
}

/// A note as it is kept.
#[derive(Debug, Clone, PartialEq)]
struct Kept {
    text: String,
    pending: Option<String>,
    is_published: bool,
    status: Option<String>,
    round: Value,
    posted_at: DateTime<Utc>,
}

/// A picture somebody pasted into a text.
struct Picture {
    token: String,
    markdown: String,
}

impl World {
    /// The approvers' world with an episode and a maintenance event beside its incident, whose
    /// notes need approval too, and its approvers asked in Slack.
    pub(crate) async fn of_every_kind() -> TestResult<Option<Self>> {
        let Some(world) = Self::new().await? else {
            return Ok(None);
        };
        world
            .execute(format!(
                r##"UPDATE "Project" SET "requireApprovalForScheduledMaintenancePublicNotes" = TRUE;
                    INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId",
                        "isVisibleOnStatusPage", "episodeNumber", "episodeNumberWithPrefix")
                    SELECT '{EPISODE}', 1, '{PROJ}', 'Payments', "_id", TRUE, 7, 'EP-7' FROM "IncidentState" LIMIT 1;
                    INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState")
                    VALUES ('{EVENT}', 1, '{PROJ}', 'Scheduled', 'scheduled', '#2563eb', 1, TRUE);
                    INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId",
                        "startsAt", "endsAt", "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix")
                    VALUES ('{EVENT}', 1, '{PROJ}', 'New database', 'new-database', '{EVENT}', now(), now() + interval '1 hour', 5, 'SM-5');"##
            ))
            .await?;
        for (user, account) in ACCOUNTS {
            world.asked_in_slack(user, account).await?;
        }
        Ok(Some(world))
    }

    /// Adds an approval step for every kind of note, after the ones there are.
    pub(crate) async fn step_for_all(&self, name: &str, people: &[Uuid]) -> TestResult {
        for event_type in ["Incident", "ScheduledMaintenance"] {
            self.step_for(event_type, name, people, &[]).await?;
        }
        Ok(())
    }

    /// Ana writes a note.
    pub(crate) async fn write(&self, notes: Notes, note: Value) -> TestResult<Uuid> {
        let mut row = object(json!({ "projectId": PROJ, notes.record_column: notes.record }));
        row.extend(object(note));
        self.create(notes.table(), Value::Object(row), Some(ANA))
            .await
    }

    /// Ana writes a note, and each of `approvers` approves it, in their order. The messages that
    /// asked them are off the list.
    async fn write_published(
        &self,
        notes: Notes,
        text: &str,
        approvers: &[Uuid],
    ) -> TestResult<Uuid> {
        let note = self.write(notes, json!({ "note": text })).await?;
        for user in approvers {
            self.asked(*user, note).await?;
            self.decided(Place::Page, notes, note, *user, APPROVE)
                .await?;
        }
        assert!(self.kept(notes, note).await?.is_published);
        self.new_entries(notes).await?;
        self.new_posts();
        Ok(note)
    }

    /// Ana edits a note.
    pub(crate) async fn edit(&self, notes: Notes, note: Uuid, edit: Value) -> TestResult {
        self.update(notes.table(), note, edit, Some(ANA)).await
    }

    async fn kept(&self, notes: Notes, note: Uuid) -> TestResult<Kept> {
        type Row = (
            String,
            Option<String>,
            bool,
            Option<String>,
            Value,
            DateTime<Utc>,
        );
        let (text, pending, is_published, status, round, posted_at): Row =
            sqlx::query_as(AssertSqlSafe(format!(
                r#"SELECT "note", "pendingNote", "isPublished", "approvalStatus",
                       COALESCE("approval", 'null'::jsonb), "postedAt"
                   FROM "{}" WHERE "_id" = $1"#,
                notes.table()
            )))
            .bind(note)
            .fetch_one(&self.pool)
            .await?;
        Ok(Kept {
            text,
            pending,
            is_published,
            status,
            round,
            posted_at,
        })
    }

    /// What was written in the record's feed since this was last asked, and by whom.
    async fn new_entries(&self, notes: Notes) -> TestResult<Vec<(String, Option<Uuid>)>> {
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"WITH new AS (DELETE FROM "{}" RETURNING "feedInfoInMarkdown", "userId", "createdAt")
               SELECT "feedInfoInMarkdown", "userId" FROM new ORDER BY "createdAt""#,
            notes.feed
        )))
        .fetch_all(&self.pool)
        .await?)
    }

    /// What the records' channels were posted since this was last asked.
    fn new_posts(&self) -> Vec<String> {
        let posted = self.channels.take();
        posted.into_iter().map(|message| message.markdown).collect()
    }

    /// How often the workflows of a new note were told of `note`.
    fn creates_told(&self, note: Uuid) -> usize {
        let is_its_create = |event: &&ou_db_pg::service::WorkflowTriggerEvent| {
            event.trigger == "on-create" && event.record_id == note.to_string()
        };
        self.workflows.events().iter().filter(is_its_create).count()
    }

    /// Uploads a picture, as pasting one does.
    async fn picture(&self) -> TestResult<Picture> {
        let token = format!("tok_{}", Uuid::new_v4().simple());
        self.execute(format!(
            r#"INSERT INTO "File" ("version", "file", "name", "fileType", "slug", "isPublic", "imageAccessToken", "projectId")
               VALUES (1, '\x89504e47', 'graph.png', 'image/png', '{token}', FALSE, '{token}', '{PROJ}')"#
        ))
        .await?;
        Ok(Picture {
            markdown: format!("![graph](https://{HOST}/file/image/access-token/{token})"),
            token,
        })
    }

    /// Whether visitors of a status page may open it.
    async fn is_public(&self, picture: &Picture) -> TestResult<bool> {
        Ok(
            sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "imageAccessToken" = $1"#)
                .bind(&picture.token)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// What the buttons carry of the next message that asks `user` about `note` in Slack, which
    /// is waited for and taken off the list.
    pub(crate) async fn asked(
        &self,
        user: Uuid,
        note: Uuid,
    ) -> TestResult<PublicNoteApprovalValue> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(value) = self.take_ask(user, note) {
                return Ok(value);
            }
            if Instant::now() > deadline {
                return Err(format!("nobody asked {user} about {note} for 20 seconds").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// [`Self::asked`], for the approval that publishes the note.
    async fn asked_for_the_last_step(
        &self,
        user: Uuid,
        note: Uuid,
    ) -> TestResult<PublicNoteApprovalValue> {
        loop {
            let value = self.asked(user, note).await?;
            if value.is_final {
                return Ok(value);
            }
        }
    }

    fn take_ask(&self, user: Uuid, note: Uuid) -> Option<PublicNoteApprovalValue> {
        let (_, account) = ACCOUNTS.iter().find(|(approver, _)| *approver == user)?;
        let mut calls = self.slack.lock();
        let (index, value) = calls
            .iter()
            .enumerate()
            .find_map(|(index, (method, sent))| {
                if method != "chat.postMessage" || sent["channel"] != *account {
                    return None;
                }
                let (_, value) = read_message(sent).ok()?;
                value
                    .filter(|value| value.note_id == note)
                    .map(|value| (index, value))
            })?;
        calls.remove(index);
        Some(value)
    }

    /// `user` presses a button of a message that carries `value`.
    async fn press(
        &self,
        user: Uuid,
        value: &PublicNoteApprovalValue,
        press: PublicNotePress<'_>,
    ) -> TestResult<Result<PublicNotePressed, ChatRefusal>> {
        let member = self.member(user).await?;
        let asks = self.teller.public_note_asks();
        Ok(asks.press(&member, value, press).await)
    }

    async fn member(&self, user: Uuid) -> TestResult<ChatMember> {
        Ok(ChatMember {
            project_id: PROJ,
            user_id: user,
            props: self.props(Some(user)).await?,
        })
    }

    /// `user` decides on `note` at `place`: what they are answered, or why they may not. In a
    /// chat they press the message that asks them.
    async fn decide(
        &self,
        place: Place,
        notes: Notes,
        note: Uuid,
        user: Uuid,
        decision: PublicNotePress<'_>,
    ) -> TestResult<Result<String, String>> {
        if place == Place::Chat {
            let value = self.asked(user, note).await?;
            return Ok(answered(self.press(user, &value, decision).await?));
        }
        let (action, body) = match decision {
            PublicNotePress::Reject { reason } => ("reject", json!({ "reason": reason })),
            _ => ("approve", json!({})),
        };
        let path = format!("{}/{note}/{action}", notes.path);
        let (status, body) = self.post_to(user, &path, body).await?;
        let said = |key: &str| body[key].as_str().unwrap_or_default().to_string();
        Ok(if status == StatusCode::OK {
            Ok(said("state"))
        } else {
            Err(said("message"))
        })
    }

    /// [`Self::decide`], where they may.
    pub(crate) async fn decided(
        &self,
        place: Place,
        notes: Notes,
        note: Uuid,
        user: Uuid,
        decision: PublicNotePress<'_>,
    ) -> TestResult<String> {
        Ok(self.decide(place, notes, note, user, decision).await??)
    }

    /// Ana sends a note again, or takes its edit back: where that leaves it.
    pub(crate) async fn act(
        &self,
        notes: Notes,
        note: Uuid,
        action: &str,
    ) -> TestResult<(StatusCode, Value)> {
        let path = format!("{}/{note}/{action}", notes.path);
        self.post_to(ANA, &path, json!({})).await
    }

    /// Where `note` stands, as `user` reads it on its record's page.
    async fn stands(&self, notes: Notes, note: Uuid, user: Uuid) -> TestResult<Value> {
        let path = format!("{}/approval/notes", notes.path);
        let asked = json!({ "noteIds": [note] });
        let (status, body) = self.post_to(user, &path, asked).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        match body["notes"].as_array().map(Vec::as_slice) {
            Some([stands]) => Ok(stands.clone()),
            _ => Err(format!("not one note: {body}").into()),
        }
    }

    /// Whether these notes need approval and who approves them, as the Dashboard reads it.
    async fn policy(&self, notes: Notes) -> TestResult<Value> {
        let path = format!("{}/approval/policy", notes.path);
        let (status, body) = self.post_to(ANA, &path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }

    /// Waits until `count` writes of a note wait for whoever holds it ([`hold`]). What else names
    /// it, such as the copy of a message that asked about it, is written meanwhile and waits too.
    async fn wait_for_writers(&self, count: i64) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let waiting: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM pg_stat_activity
                   WHERE datname = current_database() AND wait_event_type = 'Lock'
                     AND (query LIKE '%UPDATE "IncidentPublicNote"%'
                         OR query LIKE '%FROM "IncidentPublicNote"%FOR NO KEY UPDATE%')"#,
            )
            .fetch_one(&self.pool)
            .await?;
            if waiting == count {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("{waiting} writes wait, not {count}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// What a press in a chat says to whoever made it.
fn answered(pressed: Result<PublicNotePressed, ChatRefusal>) -> Result<String, String> {
    match pressed {
        Ok(PublicNotePressed::Decided(answer) | PublicNotePressed::Answer(answer)) => {
            Ok(answer.into_string())
        }
        Ok(PublicNotePressed::AskForReason) => Ok("Why?".to_string()),
        Err(ChatRefusal::Said(said) | ChatRefusal::Unavailable(said)) => Err(said),
        Err(ChatRefusal::NotConnected) => Err("not connected".to_string()),
    }
}

/// Keeps `note` from being written until the transaction ends.
async fn hold(connection: &mut PgConnection, note: Uuid) -> TestResult {
    sqlx::query(r#"SELECT 1 FROM "IncidentPublicNote" WHERE "_id" = $1 FOR UPDATE"#)
        .bind(note)
        .execute(connection)
        .await?;
    Ok(())
}

// ------------------------------------------------------- what follows a decision

/// A note reaches nobody while it waits: its readers cannot open its picture, its record's
/// channels hear nothing and no workflow starts. Once its last step approved it, on the note's
/// page or in a chat, all of that happens, once, and its record's feed says every turn it took.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_is_told_once_its_last_step_approved_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step_for_all("Support", &[BOB]).await?;
    world.step_for_all("Legal", &[CY]).await?;
    for (notes, place) in every_kind_at_every_place() {
        let (on, picture) = (notes.on(), world.picture().await?);
        let text = format!("Payments **fail**.\n\n{}", picture.markdown);
        let note = world.write(notes, json!({ "note": text })).await?;
        assert_eq!(
            world.new_entries(notes).await?,
            [(
                format!("📝 sent a **public note** on {on} for approval. It is published once it is approved. It waits for step 1 of 2 (Support): Bob.\n\n{text}"),
                Some(ANA)
            )]
        );
        let told = world.creates_told(note);

        let answer = world.decided(place, notes, note, BOB, APPROVE).await?;
        if place == Place::Chat {
            assert_eq!(
                answer,
                format!("✅ You approved a **public note** on {} for step 1 of 2 (Support). It waits for step 2 of 2 (Legal): Cy.", notes.on_in_chat())
            );
        }
        assert_eq!(
            world.new_entries(notes).await?,
            [(
                format!("✅ approved a **public note** on {on} for step 1 of 2 (Support). It waits for step 2 of 2 (Legal): Cy."),
                Some(BOB)
            )]
        );
        assert!(!world.kept(notes, note).await?.is_published);
        assert!(!world.is_public(&picture).await?, "{notes:?} at {place:?}");
        assert_eq!(world.new_posts(), Vec::<String>::new());
        assert_eq!(world.creates_told(note), told);

        let before = Utc::now();
        let answer = world.decided(place, notes, note, CY, APPROVE).await?;
        if place == Place::Chat {
            assert_eq!(
                answer,
                format!(
                    "✅ You approved a **public note** on {}. It is now published on status pages.",
                    notes.on_in_chat()
                )
            );
        }
        let posted = format!("📄 posted **public note** for this {on} on status page:\n\n{text}\n\nApproved by Bob, Cy.");
        assert_eq!(
            world.new_entries(notes).await?,
            [
                (
                    format!("✅ approved a **public note** on {on}. It is now published on status pages."),
                    Some(CY)
                ),
                (posted.clone(), Some(ANA)),
            ]
        );
        assert_eq!(world.new_posts(), [posted], "{notes:?} at {place:?}");
        assert_eq!(world.creates_told(note), told + 1);
        assert!(world.is_public(&picture).await?, "{notes:?} at {place:?}");
        let kept = world.kept(notes, note).await?;
        assert_eq!(
            (kept.is_published, kept.status.as_deref(), &*kept.text),
            (true, Some("Approved"), &*text)
        );
        assert!(kept.posted_at >= before - chrono::Duration::milliseconds(1));
    }
    Ok(())
}

fn every_kind_at_every_place() -> impl Iterator<Item = (Notes, Place)> {
    EVERY_KIND
        .into_iter()
        .flat_map(|notes| PLACES.map(|place| (notes, place)))
}

/// Readers see a note at the time it was published at, or at the one its writer chose, however
/// many steps approve it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_shows_when_it_was_published_or_the_time_its_writer_chose() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    let chosen: DateTime<Utc> = "2026-06-01T10:00:00Z".parse()?;
    for (step, approvers) in [("Support", &[BOB][..]), ("Legal", &[BOB, CY])] {
        world
            .step(step, &approvers[approvers.len() - 1..], &[])
            .await?;
        for place in PLACES {
            for with in [
                json!({ "note": "Payments fail." }),
                json!({ "note": "Payments failed.", "postedAt": chosen }),
            ] {
                let is_chosen = with.get("postedAt").is_some();
                let note = world.write(INCIDENTS, with).await?;
                let before = Utc::now() - chrono::Duration::milliseconds(1);
                for user in approvers {
                    world
                        .decided(place, INCIDENTS, note, *user, APPROVE)
                        .await?;
                }
                let kept = world.kept(INCIDENTS, note).await?;
                assert!(kept.is_published);
                let what = format!("{} steps at {place:?}", approvers.len());
                if is_chosen {
                    assert_eq!(kept.posted_at, chosen, "{what}");
                } else {
                    assert!(kept.posted_at >= before, "{what}: {}", kept.posted_at);
                }
            }
        }
    }
    Ok(())
}

/// An edit of a published note waits while its readers go on seeing the note as it was. Approved,
/// it takes the note's place, with its picture, and the note's channels are told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_takes_the_notes_place_once_it_is_approved() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step_for_all("Support", &[BOB]).await?;
    for (notes, place) in every_kind_at_every_place() {
        let (on, old, new) = (notes.on(), world.picture().await?, world.picture().await?);
        let first = format!("Payments fail.\n\n{}", old.markdown);
        let note = world.write_published(notes, &first, &[BOB]).await?;
        let published = world.kept(notes, note).await?;
        let told = world.creates_told(note);

        let edited = format!("Payments failed.\n\n{}", new.markdown);
        world.edit(notes, note, json!({ "note": edited })).await?;
        assert_eq!(
            world.new_entries(notes).await?,
            [(
                format!("📝 sent an edit of a **public note** on {on} for approval. Status pages keep showing the note as it was approved until the edit is approved. It waits for Support: Bob.\n\n{edited}"),
                Some(ANA)
            )]
        );
        let kept = world.kept(notes, note).await?;
        assert_eq!(
            (&*kept.text, kept.pending.as_deref(), kept.is_published),
            (&*first, Some(&*edited), true)
        );
        assert_eq!(kept.status.as_deref(), Some("WaitingForApproval"));
        assert!(!world.is_public(&new).await?, "{notes:?} at {place:?}");
        assert!(world.is_public(&old).await?);
        assert_eq!(world.new_posts(), Vec::<String>::new());

        let answer = world.decided(place, notes, note, BOB, APPROVE).await?;
        if place == Place::Chat {
            assert_eq!(
                answer,
                format!("✅ You approved the edit of a **public note** on {}. Status pages now show the edited note.", notes.on_in_chat())
            );
        }
        let posted =
            format!("📄 updated **Public Note** for this {on}\n\n{edited}\n\nApproved by Bob.");
        assert_eq!(
            world.new_entries(notes).await?,
            [
                (
                    format!("✅ approved the edit of a **public note** on {on}. Status pages now show the edited note."),
                    Some(BOB)
                ),
                (posted.clone(), Some(ANA)),
            ]
        );
        assert_eq!(world.new_posts(), [posted], "{notes:?} at {place:?}");
        let kept = world.kept(notes, note).await?;
        assert_eq!((&*kept.text, kept.pending), (&*edited, None));
        assert_eq!(kept.status.as_deref(), Some("Approved"));
        assert_eq!(kept.posted_at, published.posted_at);
        assert!(world.is_public(&new).await?, "{notes:?} at {place:?}");
        assert!(!world.is_public(&old).await?);
        // It is no new note.
        assert_eq!(world.creates_told(note), told);
    }
    Ok(())
}

/// A rejected note reaches nobody but its record's feed, which says who stopped it, and why.
/// Whoever approved an earlier step may not approve the next one too, but may still reject.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_note_stays_where_it_is_and_the_feed_says_why() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step_for_all("Support", &[BOB]).await?;
    world.step_for_all("Legal", &[BOB, CY]).await?;
    for (notes, place) in every_kind_at_every_place() {
        let (on, picture) = (notes.on(), world.picture().await?);
        let note = world
            .write(notes, json!({ "note": picture.markdown }))
            .await?;
        world
            .decided(Place::Page, notes, note, BOB, APPROVE)
            .await?;
        // Bob approved it, so the next step asks Cy: Bob reads it over Cy's shoulder.
        let asks_cy = world.asked(CY, note).await?;
        world.new_entries(notes).await?;
        let told = world.creates_told(note);

        let reason = "Say *since when*.";
        let by_bob = async |decision| match place {
            Place::Page => world.decide(place, notes, note, BOB, decision).await,
            Place::Chat => Ok(answered(world.press(BOB, &asks_cy, decision).await?)),
        };
        assert_eq!(
            by_bob(APPROVE).await?.err().as_deref(),
            Some("You approved an earlier step of this public note, so someone else has to approve this one.")
        );
        if place == Place::Chat {
            assert_eq!(by_bob(PublicNotePress::StartReject).await??, "Why?");
        }
        let answer = by_bob(reject(reason)).await??;
        if place == Place::Chat {
            assert_eq!(
                answer,
                format!("↩️ You rejected a **public note** on {}. It is not published, and its author sees your reason.", notes.on_in_chat())
            );
        }
        assert_eq!(
            world.new_entries(notes).await?,
            [(
                format!("↩️ rejected a **public note** on {on}. It is not published.\n\nSay \\*since when\\*."),
                Some(BOB)
            )]
        );
        let kept = world.kept(notes, note).await?;
        assert_eq!(
            (kept.is_published, kept.status.as_deref()),
            (false, Some("Rejected"))
        );
        let rejection = &kept.round["rejection"];
        assert_eq!(rejection["userId"], json!(BOB));
        assert_eq!(rejection["stepName"], "Legal");
        assert_eq!(rejection["reason"], reason);
        assert!(rejection["at"].as_str().is_some_and(|at| at.ends_with('Z')));
        assert!(!world.is_public(&picture).await?);
        assert_eq!(world.new_posts(), Vec::<String>::new());
        assert_eq!(world.creates_told(note), told);
    }
    Ok(())
}

/// Whoever sent a note for approval hears that it is published, or who rejected it and why. They
/// hear nothing while it goes from one step to the next, and nothing once they left the project.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_sent_a_note_hears_how_it_was_decided() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step_for_all("Support", &[BOB]).await?;
    world.step_for_all("Legal", &[CY]).await?;
    let hears = async |notes: Notes, subject: &str, says: &[&str]| -> TestResult {
        let email = world.told_the_decision("ana").await?;
        let subject = format!("{subject}: public note on {} - ", notes.record_name);
        assert!(email.subject.starts_with(&subject), "{}", email.subject);
        let page = format!("{}/public-notes", notes.record_page());
        for said in says.iter().copied().chain([page.as_str()]) {
            assert!(email.html.contains(said), "{said} is not in {}", email.html);
        }
        Ok(())
    };
    for (notes, place) in every_kind_at_every_place() {
        let on = format!("on {}", notes.record_name);
        let text = json!({ "note": "Checkout is **slow**." });
        let note = world.write(notes, text).await?;
        world.decided(place, notes, note, BOB, APPROVE).await?;
        let why = reject("Say *since when*.");
        world.decided(place, notes, note, CY, why).await?;
        let rejected = format!("Your public note {on} was rejected by Cy. It is not published. Change it and send it again from the Dashboard.");
        let says = [
            rejected.as_str(),
            "Say *since when*.",
            "<strong>slow</strong>",
        ];
        hears(notes, "Rejected", &says).await?;

        let (status, body) = world.act(notes, note, "resubmit").await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        for user in [BOB, CY] {
            world.decided(place, notes, note, user, APPROVE).await?;
        }
        let approved = format!(
            "Your public note {on} was approved by Cy and is now published on status pages."
        );
        hears(notes, "Approved", &[&approved]).await?;

        world
            .edit(notes, note, json!({ "note": "Checkout is **up**." }))
            .await?;
        for user in [BOB, CY] {
            world.decided(place, notes, note, user, APPROVE).await?;
        }
        let edited = format!(
            "Your edit of a public note {on} was approved by Cy. Status pages now show the edited note."
        );
        hears(notes, "Approved", &[&edited, "<strong>up</strong>"]).await?;
    }

    let note = world.write(INCIDENTS, json!({ "note": "Bye." })).await?;
    let left = format!(r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = '{ANA}'"#);
    world.execute(left).await?;
    let why = reject("Too short.");
    world
        .decided(Place::Page, INCIDENTS, note, BOB, why)
        .await?;
    assert!(!world.everybody_emailed().await?.contains("ana@acme.test"));
    Ok(())
}

/// What a decision is kept as is the same wherever it was made: as Node keeps it, which leaves out
/// an approval that does not say when it was given.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_is_kept_the_same_wherever_it_was_made() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    let support = world.step("Support", &[BOB], &[]).await?;
    let legal = world.step("Legal", &[CY], &[]).await?;
    for place in PLACES {
        let note = world
            .write(INCIDENTS, json!({ "note": "Payments fail." }))
            .await?;
        world.decided(place, INCIDENTS, note, BOB, APPROVE).await?;
        world
            .decided(place, INCIDENTS, note, CY, reject("Too vague."))
            .await?;
        let mut round = world.kept(INCIDENTS, note).await?.round;
        for decision in ["/approvals/0/at", "/rejection/at", "/submittedAt"] {
            let at = round.pointer_mut(decision).ok_or(decision)?;
            let written: DateTime<Utc> = at.as_str().ok_or(decision)?.parse()?;
            assert!((Utc::now() - written).num_minutes() < 1, "{decision}");
            *at = json!("just now");
        }
        assert_eq!(
            round,
            json!({
                "submittedAt": "just now",
                "submittedByUserId": ANA,
                "isEdit": false,
                "approvals": [{ "stepId": support, "stepName": "Support", "userId": BOB, "at": "just now" }],
                "rejection": { "stepId": legal, "stepName": "Legal", "userId": CY, "at": "just now", "reason": "Too vague." },
            }),
            "{place:?}"
        );
    }
    Ok(())
}

/// Taken back, an edit leaves no trace in its note: the approval is the one the note had, or none
/// for a note from before the project asked for approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_taken_back_leaves_the_approval_there_was() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step_for_all("Support", &[BOB]).await?;
    for notes in EVERY_KIND {
        let approved = world
            .write_published(notes, "Payments fail.", &[BOB])
            .await?;
        let older = world
            .write_published(notes, "Payments fail.", &[BOB])
            .await?;
        world
            .execute(format!(
                r#"UPDATE "{}" SET "approvalStatus" = NULL, "approval" = NULL WHERE "_id" = '{older}'"#,
                notes.table()
            ))
            .await?;
        for (note, is_rejected, is_written_back) in [
            (approved, false, false),
            (approved, true, false),
            (approved, false, true),
            (older, false, false),
            (older, true, false),
        ] {
            let before = world.kept(notes, note).await?;
            let edit = json!({ "note": "Payments failed." });
            world.edit(notes, note, edit).await?;
            if is_rejected {
                let not_yet = reject("They still do.");
                world
                    .decided(Place::Page, notes, note, BOB, not_yet)
                    .await?;
            }
            world.new_entries(notes).await?;
            if is_written_back {
                let back = json!({ "note": "Payments fail." });
                world.edit(notes, note, back).await?;
            } else {
                assert_eq!(
                    world.act(notes, note, "discard-edit").await?,
                    (
                        StatusCode::OK,
                        json!({ "noteId": note, "state": "Published", "isPublished": true })
                    )
                );
            }
            assert_eq!(world.kept(notes, note).await?, before);
            assert_eq!(
                world.new_entries(notes).await?,
                [(
                    format!("↩️ withdrew the waiting edit of a **public note** on {}. Status pages keep showing the note as it was approved.", notes.on()),
                    Some(ANA)
                )]
            );
            assert_eq!(world.new_posts(), Vec::<String>::new());
        }
    }
    Ok(())
}

/// Once a project asks for no approval any more, whoever may post a note publishes one that was
/// held back: a note that waits or was rejected, and an edit. It says that nobody approved it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_that_waited_is_published_once_no_approval_is_needed() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step_for_all("Support", &[BOB]).await?;
    world.step_for_all("Legal", &[CY]).await?;
    let chosen: DateTime<Utc> = "2026-06-01T10:00:00Z".parse()?;
    let need_approval = async |is_needed: bool| {
        let needed = format!(
            r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = {is_needed},
                   "requireApprovalForScheduledMaintenancePublicNotes" = {is_needed}"#
        );
        world.execute(needed).await
    };
    for notes in EVERY_KIND {
        let (on, picture) = (notes.on(), world.picture().await?);
        need_approval(true).await?;
        let text = format!("Payments fail.\n\n{}", picture.markdown);
        let waits = json!({ "note": text, "postedAt": chosen });
        let waits = world.write(notes, waits).await?;
        // One of its two steps approved it: that is not what publishes it.
        world
            .decided(Place::Page, notes, waits, BOB, APPROVE)
            .await?;
        let rejected = world.write(notes, json!({ "note": text })).await?;
        world
            .decided(Place::Page, notes, rejected, BOB, reject("Too vague."))
            .await?;
        let edited = world
            .write_published(notes, "Payments fail.", &[BOB, CY])
            .await?;
        world.edit(notes, edited, json!({ "note": text })).await?;
        need_approval(false).await?;
        world.new_entries(notes).await?;
        assert!(!world.is_public(&picture).await?);

        for (note, opening, told, is_new) in [
            (
                waits,
                "published a waiting",
                "posted **public note** for this {on} on status page:",
                true,
            ),
            (
                rejected,
                "published a waiting",
                "posted **public note** for this {on} on status page:",
                true,
            ),
            (
                edited,
                "published the waiting edit of a",
                "updated **Public Note** for this {on}",
                false,
            ),
        ] {
            let creates = world.creates_told(note);
            let before = Utc::now() - chrono::Duration::milliseconds(1);
            assert_eq!(
                world.act(notes, note, "resubmit").await?,
                (
                    StatusCode::OK,
                    json!({ "noteId": note, "state": "Published", "isPublished": true })
                )
            );
            let kept = world.kept(notes, note).await?;
            assert_eq!(
                (
                    &*kept.text,
                    kept.pending,
                    kept.is_published,
                    kept.status,
                    kept.round
                ),
                (&*text, None, true, None, Value::Null)
            );
            if note == waits {
                assert_eq!(kept.posted_at, chosen);
            } else if is_new {
                assert!(kept.posted_at >= before);
            }
            let told = format!("📄 {}\n\n{text}", told.replace("{on}", &on));
            assert_eq!(
                world.new_entries(notes).await?,
                [
                    (
                        format!("📄 {opening} **public note** on {on}. Public notes no longer need approval, so it was not approved."),
                        Some(ANA)
                    ),
                    (told.clone(), Some(ANA)),
                ]
            );
            assert_eq!(world.new_posts(), [told]);
            assert_eq!(world.creates_told(note), creates + usize::from(is_new));
            assert!(world.is_public(&picture).await?);
            let (status, body) = world.act(notes, note, "resubmit").await?;
            assert_eq!(
                (status, body["message"].as_str()),
                (
                    StatusCode::BAD_REQUEST,
                    Some("This public note is not waiting for approval.")
                )
            );
        }
    }
    Ok(())
}

// ------------------------------------------------------------ two at the same moment

/// Of two decisions made at the same moment one is made, and whoever made the other is told: on
/// the note's page to look again, in a chat what was decided.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_decisions_at_once_one_is_made() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step("Support", &[BOB, CY], &[]).await?;
    for place in PLACES {
        let note = world
            .write(INCIDENTS, json!({ "note": "Payments fail." }))
            .await?;
        world.asked(BOB, note).await?;
        let asks_cy = world.asked(CY, note).await?;
        world.new_entries(INCIDENTS).await?;

        let mut holder = world.pool.begin().await?;
        hold(&mut holder, note).await?;
        let (approval, rejection, held) = tokio::join!(
            world.decide(Place::Page, INCIDENTS, note, BOB, APPROVE),
            async {
                // Both read the note as it waits; Bob writes first.
                world.wait_for_writers(1).await?;
                let too_vague = reject("Too vague.");
                match place {
                    Place::Page => world.decide(place, INCIDENTS, note, CY, too_vague).await,
                    Place::Chat => Ok(answered(world.press(CY, &asks_cy, too_vague).await?)),
                }
            },
            async {
                world.wait_for_writers(2).await?;
                holder.rollback().await?;
                TestResult::Ok(())
            },
        );
        held?;
        assert_eq!(approval?.as_deref(), Ok("Published"));
        match (place, rejection?) {
            (Place::Page, Err(refusal)) => assert_eq!(
                refusal,
                "Somebody decided on this public note a moment ago. Refresh to see what they chose."
            ),
            (Place::Chat, Ok(answer)) => {
                let approved = format!(
                    "✅ This public note on {} was already approved by **Bob** at ",
                    INCIDENTS.on_in_chat()
                );
                assert!(answer.starts_with(&approved), "{answer}");
                assert!(
                    answer.ends_with(". It is published on status pages."),
                    "{answer}"
                );
            }
            (_, said) => return Err(format!("{said:?} at {place:?}").into()),
        }
        let kept = world.kept(INCIDENTS, note).await?;
        assert_eq!(
            (kept.is_published, kept.status.as_deref()),
            (true, Some("Approved"))
        );
        assert_eq!(kept.round.get("rejection"), None);
        let said: Vec<Option<Uuid>> = world
            .new_entries(INCIDENTS)
            .await?
            .into_iter()
            .map(|(_, by)| by)
            .collect();
        assert_eq!(said, [Some(BOB), Some(ANA)]);
    }
    Ok(())
}

/// Somebody who saves an edit of a note at the moment it is approved is told that the edit was
/// not saved: the note is not the one they edited any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_that_lost_against_a_decision_is_not_saved() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step("Support", &[BOB], &[]).await?;
    let note = world
        .write(INCIDENTS, json!({ "note": "Payments fail." }))
        .await?;
    world.asked(BOB, note).await?;
    world.new_entries(INCIDENTS).await?;

    let mut holder = world.pool.begin().await?;
    hold(&mut holder, note).await?;
    let (approval, edit, held) = tokio::join!(
        world.decide(Place::Page, INCIDENTS, note, BOB, APPROVE),
        async {
            world.wait_for_writers(1).await?;
            let edit = json!({ "note": "Payments failed." });
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                world.edit(INCIDENTS, note, edit).await,
            )
        },
        async {
            world.wait_for_writers(2).await?;
            holder.rollback().await?;
            TestResult::Ok(())
        },
    );
    held?;
    assert_eq!(approval?.as_deref(), Ok("Published"));
    let refusal = edit?.err().ok_or("the edit was saved")?.to_string();
    assert!(
        refusal.contains("This public note changed a moment ago, so your edit was not saved. Refresh to see it as it is now, then make your edit again."),
        "{refusal}"
    );
    let kept = world.kept(INCIDENTS, note).await?;
    assert_eq!(
        (&*kept.text, kept.pending, kept.is_published),
        ("Payments fail.", None, true)
    );
    assert_eq!(world.new_entries(INCIDENTS).await?.len(), 2);
    Ok(())
}

// ------------------------------------------------------------- the steps, in a chat

/// A step put before one that approved is the one a note waits for, in a chat as on its page: the
/// message that asked for the last approval publishes nothing any more, and the people of the new
/// step are asked, and decide. Then the step after it is asked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_step_put_first_approves_before_an_old_message_can_publish() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    let on = INCIDENTS.on_in_chat();
    let legal = world.step("Legal", &[BOB], &[]).await?;
    world.step("Communications", &[CY], &[]).await?;
    let note = world
        .write(INCIDENTS, json!({ "note": "Payments fail." }))
        .await?;
    world
        .decided(Place::Chat, INCIDENTS, note, BOB, APPROVE)
        .await?;
    let asks_cy = world.asked(CY, note).await?;
    assert!(asks_cy.is_final);

    let security = world.step("Security", &[DEE], &[]).await?;
    world.move_step(security, legal).await?;
    let asks_dee = world.asked(DEE, note).await?;
    assert_eq!(
        answered(world.press(CY, &asks_cy, APPROVE).await?),
        Ok(format!("The approval steps of this public note on {on} changed after you were asked about it, so nothing was decided. It waits for step 1 of 3 (Security): Dee."))
    );
    assert_eq!(
        world
            .decide(Place::Page, INCIDENTS, note, CY, APPROVE)
            .await?,
        Err("You are not an approver of step 1 (\"Security\"), which this public note is waiting for.".to_string())
    );
    assert!(!world.kept(INCIDENTS, note).await?.is_published);

    assert_eq!(
        answered(world.press(DEE, &asks_dee, APPROVE).await?),
        Ok(format!("✅ You approved a **public note** on {on} for step 1 of 3 (Security). It waits for step 3 of 3 (Communications): Cy."))
    );
    assert!(!world.kept(INCIDENTS, note).await?.is_published);
    let asks_cy = world.asked_for_the_last_step(CY, note).await?;
    assert_eq!(
        answered(world.press(CY, &asks_cy, APPROVE).await?),
        Ok(format!(
            "✅ You approved a **public note** on {on}. It is now published on status pages."
        ))
    );
    assert!(world.kept(INCIDENTS, note).await?.is_published);
    // Everybody was asked by now, and nobody is asked about a note that is published.
    world.settle().await?;
    for (user, _) in ACCOUNTS {
        assert_eq!(world.take_ask(user, note).filter(|ask| ask.is_final), None);
    }
    Ok(())
}

/// The step a note waits for is taken out once every other step approved it: nothing publishes it
/// by itself. Its last step is asked again, and somebody else of it approves in a chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_step_is_asked_again_once_the_open_one_is_gone() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step("Support", &[BOB, DEE], &[]).await?;
    let legal = world.step("Legal", &[CY], &[]).await?;
    let note = world
        .write(INCIDENTS, json!({ "note": "Payments fail." }))
        .await?;
    world
        .decided(Place::Chat, INCIDENTS, note, BOB, APPROVE)
        .await?;
    world.asked(CY, note).await?;

    world.delete("PublicNoteApprovalStep", legal).await?;
    let asks_dee = world.asked_for_the_last_step(DEE, note).await?;
    assert!(!world.kept(INCIDENTS, note).await?.is_published);
    assert_eq!(
        answered(world.press(BOB, &asks_dee, APPROVE).await?),
        Err("You approved an earlier step of this public note, so someone else has to approve this one.".to_string())
    );
    assert!(answered(world.press(DEE, &asks_dee, APPROVE).await?).is_ok());
    assert!(world.kept(INCIDENTS, note).await?.is_published);
    Ok(())
}

/// In Mattermost an approver gets the note with Approve and Reject, which hold in their direct
/// messages with the bot alone. Once the note is decided, deleted or edited, the message says so
/// and asks nothing any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approver_decides_with_the_message_they_got_in_mattermost() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.asked_in_mattermost(BOB).await?;
    world.step("Support", &[BOB], &[]).await?;
    for (became, says) in [
        ("approved", "was approved by **Bob**"),
        ("deleted", "was deleted"),
        ("edited", "changed after you were asked about it"),
    ] {
        let note = json!({ "note": "Checkout is slow." });
        let note = world.write(INCIDENTS, note).await?;
        let post = world.mattermost_got("posts").await?;
        assert_eq!(post["channel_id"], MATTERMOST_DM);
        let message = post["message"].as_str().unwrap_or_default();
        assert!(message.contains("Checkout is slow."), "{post}");
        let under_it = &post["props"]["attachments"][0];
        let link = under_it["text"].as_str().unwrap_or_default();
        assert!(link.contains("View in OneUptime"), "{post}");
        let buttons = under_it["actions"].as_array().ok_or("no buttons")?;
        let titles: Vec<&Value> = buttons.iter().map(|button| &button["name"]).collect();
        assert_eq!(titles, ["Approve and publish", "Reject"]);

        // Read back as the server reads a press, which names no team in a direct message.
        let button = &buttons[0]["integration"];
        let url = button["url"].as_str().unwrap_or_default();
        assert!(url.ends_with("/api/mattermost/interactive"), "{post}");
        let pressed_in = |channel: &str| {
            verify_mattermost_action_press(
                SECRET,
                Some(&button["context"]),
                Some(""),
                Some(channel),
            )
        };
        assert_eq!(pressed_in("directmessages000000000002"), None);
        let pressed = pressed_in(MATTERMOST_DM).ok_or("no button of this server")?;
        assert_eq!(pressed.action_id, APPROVE_PUBLIC_NOTE);
        let value = read_public_note_approval_value(&pressed.value, SECRET)
            .ok_or("no value of this server")?;
        assert_eq!((value.note_id, value.is_final), (note, true));

        world.wait_for_copies(1).await?;
        match became {
            "approved" => {
                answered(world.press(BOB, &value, APPROVE).await?)?;
                assert!(world.kept(INCIDENTS, note).await?.is_published);
            }
            "deleted" => world.delete(INCIDENTS.table(), note).await?,
            _ => {
                let edit = json!({ "note": "Checkout is down." });
                world.edit(INCIDENTS, note, edit).await?;
            }
        }
        let id = post["id"].as_str().unwrap_or_default();
        let said = world.mattermost_got(&format!("posts/{id}/patch")).await?;
        let message = said["message"].as_str().unwrap_or_default();
        assert!(message.contains(says), "{became}: {said}");
        let under_it = &said["props"]["attachments"][0];
        assert_eq!(under_it["actions"], Value::Null, "{became}: {said}");
    }
    Ok(())
}

/// Whoever may not decide a note in a chat is told why, in the words of the note's page, before
/// they are asked for a reason; and somebody who presses too late what became of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_says_why_somebody_may_not_decide() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step("Support", &[ANA, BOB, EVE], &[]).await?;
    let note = world
        .write(INCIDENTS, json!({ "note": "Payments fail." }))
        .await?;
    let value = world.asked(BOB, note).await?;
    for (user, refusal) in [
        (ANA, "You sent this public note for approval, so someone else has to approve or reject it."),
        (DEE, "You are not an approver of the approval step \"Support\", which this public note is waiting for."),
    ] {
        for press in [APPROVE, PublicNotePress::StartReject, reject("No.")] {
            assert_eq!(
                answered(world.press(user, &value, press).await?),
                Err(refusal.to_string())
            );
        }
    }
    // Eve may not read the incident, so she is told nothing of its note.
    for (press, action) in [(APPROVE, "approve"), (reject("No."), "reject")] {
        let refusal = answered(world.press(EVE, &value, press).await?).err();
        let refusal = refusal.ok_or("Eve decided")?;
        let refused = format!("You do not have permission to {action} this public note.");
        assert!(refusal.starts_with(&refused), "{refusal}");
    }
    assert_eq!(
        answered(world.press(BOB, &value, reject("  ")).await?),
        Err("Say why the public note is rejected: its author sees the reason.".to_string())
    );

    answered(world.press(BOB, &value, reject("Too vague.")).await?)?;
    let late = answered(world.press(BOB, &value, APPROVE).await?)?;
    let rejected = format!(
        "↩️ This public note on {} was already rejected by **Bob** at ",
        INCIDENTS.on_in_chat()
    );
    assert!(late.starts_with(&rejected), "{late}");
    assert!(late.ends_with(". It is not published."), "{late}");
    world.delete(INCIDENTS.table(), note).await?;
    assert_eq!(
        answered(world.press(BOB, &value, APPROVE).await?),
        Ok("This public note is no longer in OneUptime. It may have been deleted.".to_string())
    );
    Ok(())
}

/// While Incidents is switched off on the server, a press in a chat decides no note of an
/// incident, and is answered in the words of the note's page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_decides_no_note_of_a_product_that_is_switched_off() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    world.step("Support", &[BOB], &[]).await?;
    let note = json!({ "note": "Payments fail." });
    let note = world.write(INCIDENTS, note).await?;
    let value = world.asked(BOB, note).await?;
    let bob = world.member(BOB).await?;

    let products = ServerProducts::new(Arc::clone(&world.service), "monitors", false);
    let service = (*world.service).clone().with_server_products(products);
    let cache = Arc::new(LocalCacheBackend::new(100));
    let deps = ExecutorDeps::new(world.pool.clone(), Arc::new(service), cache);
    let asks = PublicNoteAsks::from_executor_deps(&deps);
    let off = "Incidents is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.";
    for press in [APPROVE, PublicNotePress::StartReject, reject("No.")] {
        let told = answered(asks.press(&bob, &value, press).await);
        assert_eq!(told, Err(off.to_string()), "{press:?}");
    }
    assert!(!world.kept(INCIDENTS, note).await?.is_published);
    // Once it is on again, the same message decides it.
    answered(world.press(BOB, &value, APPROVE).await?)?;
    assert!(world.kept(INCIDENTS, note).await?.is_published);
    Ok(())
}

// ---------------------------------------------------------- what the Dashboard reads

/// The Dashboard's answers about notes that need approval (`PublicNoteApprovalNoteSummary`,
/// `PublicNoteApprovalPolicySummary`): it shows Approve and Reject to whoever may, and to
/// everybody whom a note waits for, who sent it, who approved it and why it was rejected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_dashboard_reads_where_a_note_stands() -> TestResult {
    let world = ou_testkit::or_skip!(World::of_every_kind().await?);
    join(&world, DEE, LEGAL, true).await?;
    let mut steps = BTreeMap::new();
    for event_type in ["Incident", "ScheduledMaintenance"] {
        let support = world.step_for(event_type, "Support", &[BOB], &[]).await?;
        let legal = world.step_for(event_type, "Legal", &[CY], &[LEGAL]).await?;
        steps.insert(event_type, (support, legal));
    }
    let support = json!({
        "number": 1, "count": 2, "name": "Support", "isFinal": false, "isAskedAgain": false,
        "people": ["Bob"], "teams": [], "activeApproverCount": 1, "eligibleApproverCount": 1,
    });
    let legal = json!({
        "number": 2, "count": 2, "name": "Legal", "isFinal": true, "isAskedAgain": false,
        "people": ["Cy"], "teams": ["Legal"], "activeApproverCount": 2, "eligibleApproverCount": 2,
    });
    for notes in EVERY_KIND {
        let (first, second) = steps[notes.kind.approval_event_type()];
        assert_eq!(
            world.policy(notes).await?,
            json!({
                "isRequired": true,
                "steps": [
                    { "id": first, "number": 1, "name": "Support", "people": ["Bob"], "teams": [], "activeApproverCount": 1 },
                    { "id": second, "number": 2, "name": "Legal", "people": ["Cy"], "teams": ["Legal"], "activeApproverCount": 2 },
                ],
            })
        );

        // A new note that waits, for somebody who approves its step and for somebody who does not.
        let note = world
            .write(notes, json!({ "note": "Payments fail." }))
            .await?;
        let round = world.kept(notes, note).await?.round;
        let mut stands = json!({
            "noteId": note, "state": "WaitingForApproval", "isEdit": false,
            "submittedAt": round["submittedAt"], "submittedBy": "Ana",
            "step": support, "approvals": [], "canApprove": true, "canReject": true,
        });
        assert_eq!(world.stands(notes, note, BOB).await?, stands);
        for (key, value) in [
            ("canApprove", json!(false)),
            ("canReject", json!(false)),
            (
                "decisionRefusal",
                json!("You are not an approver of step 1 (\"Support\"), which this public note is waiting for."),
            ),
        ] {
            stands[key] = value;
        }
        assert_eq!(world.stands(notes, note, CY).await?, stands);

        // One of its two steps approved it.
        let path = format!("{}/{note}/approve", notes.path);
        let fine = json!({ "comment": " Fine. " });
        let (status, body) = world.post_to(BOB, &path, fine).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let round = world.kept(notes, note).await?.round;
        let approvals = json!([{
            "by": "Bob", "at": round["approvals"][0]["at"], "stepName": "Support", "comment": "Fine.",
        }]);
        assert_eq!(
            world.stands(notes, note, CY).await?,
            json!({
                "noteId": note, "state": "WaitingForApproval", "isEdit": false,
                "submittedAt": round["submittedAt"], "submittedBy": "Ana",
                "step": legal, "approvals": approvals, "canApprove": true, "canReject": true,
            })
        );

        // The other rejected it.
        world
            .decided(Place::Page, notes, note, CY, reject("Too vague."))
            .await?;
        let round = world.kept(notes, note).await?.round;
        assert_eq!(
            world.stands(notes, note, ANA).await?,
            json!({
                "noteId": note, "state": "Rejected", "isEdit": false,
                "submittedAt": round["submittedAt"], "submittedBy": "Ana", "approvals": approvals,
                "rejection": { "by": "Cy", "at": round["rejection"]["at"], "stepName": "Legal", "reason": "Too vague." },
                "canApprove": false, "canReject": false,
            })
        );

        // An edit of a published note, which waits and is rejected.
        let note = world
            .write_published(notes, "Payments fail.", &[BOB, CY])
            .await?;
        world
            .edit(notes, note, json!({ "note": "Payments failed." }))
            .await?;
        let round = world.kept(notes, note).await?.round;
        assert_eq!(
            world.stands(notes, note, BOB).await?,
            json!({
                "noteId": note, "state": "EditWaitingForApproval", "isEdit": true,
                "submittedAt": round["submittedAt"], "submittedBy": "Ana",
                "step": support, "approvals": [], "canApprove": true, "canReject": true,
            })
        );
        world
            .decided(Place::Page, notes, note, BOB, reject("They still do."))
            .await?;
        let round = world.kept(notes, note).await?.round;
        assert_eq!(
            world.stands(notes, note, BOB).await?,
            json!({
                "noteId": note, "state": "EditRejected", "isEdit": true,
                "submittedAt": round["submittedAt"], "submittedBy": "Ana", "approvals": [],
                "rejection": { "by": "Bob", "at": round["rejection"]["at"], "stepName": "Support", "reason": "They still do." },
                "canApprove": false, "canReject": false,
            })
        );
    }

    // A step whose only approver sent the note: the Dashboard says that nobody can approve it.
    let (first, _) = steps["Incident"];
    let note = world
        .write(INCIDENTS, json!({ "note": "Payments fail." }))
        .await?;
    world
        .update(
            "PublicNoteApprovalStep",
            first,
            json!({ "approverUsers": ids(&[ANA]) }),
            None,
        )
        .await?;
    let stands = world.stands(INCIDENTS, note, ANA).await?;
    let mut anas = support.clone();
    anas["people"] = json!(["Ana"]);
    anas["eligibleApproverCount"] = json!(0);
    assert_eq!(stands["step"], anas);
    assert_eq!(
        (&stands["canApprove"], &stands["decisionRefusal"]),
        (
            &json!(false),
            &json!("You sent this public note for approval, so someone else has to approve or reject it.")
        )
    );
    // Approval is switched off: the composer says no more that a note needs it.
    world
        .execute(r#"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = FALSE"#)
        .await?;
    let policy = world.policy(INCIDENTS).await?;
    assert_eq!(policy["isRequired"], false);
    assert_eq!(policy["steps"].as_array().map(Vec::len), Some(2));
    Ok(())
}
