//! A subscriber hears of one record in the order in which it happened, also when several of its
//! notifications wait at the same time (#20880).

use super::sendings::{
    cut_off, kept, paths, queued, record, state_called, two_minutes_later, until, Webhooks,
    FOUR_AT_ONCE,
};
use super::skip_reasons::waiting;
use super::subscribed::{merged, Subscribed, TestResult};
use super::SubscriberNotificationJobKind as Kind;
use super::*;
use futures::future::try_join_all;
use std::time::Duration;

/// What is told of a record that there is already: a new state, a note, and a note that was edited.
const CHANGES: [[Kind; 3]; 3] = [
    [
        Kind::IncidentStateChanged,
        Kind::IncidentNoteCreated,
        Kind::IncidentNoteUpdated,
    ],
    [
        Kind::EpisodeStateChanged,
        Kind::EpisodeNoteCreated,
        Kind::EpisodeNoteUpdated,
    ],
    [
        Kind::ScheduledMaintenanceStateChanged,
        Kind::ScheduledMaintenanceNoteCreated,
        Kind::ScheduledMaintenanceNoteUpdated,
    ],
];

/// A run that looks often, and that ends when all that is left waits for what another run has.
fn quick() -> Pace {
    Pace {
        looks_every: Duration::from_millis(20),
        keeps_every: Duration::from_millis(10),
        looks_for: Duration::ZERO,
        ..Pace::default()
    }
}

/// One that waits for the other runs.
fn patient() -> Pace {
    Pace {
        looks_for: Pace::default().looks_for,
        ..quick()
    }
}

/// The notification that there is a new record of `subject`.
fn created(subject: Subject) -> TestResult<Kind> {
    let mut kinds = Kind::ALL.into_iter();
    let created = kinds.find(|kind| kind.is_of_new_record() && kind.subject() == subject);
    Ok(created.ok_or("no such kind")?)
}

/// Something that happened to `record` at `at` and waits to be told: it moved to the state
/// `word`, or a note says `word`.
pub(super) async fn happened(
    shop: &Subscribed,
    kind: Kind,
    record: Uuid,
    word: &str,
    at: DateTime<Utc>,
) -> TestResult<Uuid> {
    let change = if kind.is_state_change() {
        let state = state_called(shop, kind.subject(), word).await?;
        merged(state, json!({ "startsAt": at }))
    } else {
        json!({ "note": word, "postedAt": at, "updatedAt": at })
    };
    let of = json!({ kind.record_column(): record });
    let change = merged(merged(change, of), waiting(kind));
    shop.row(kind.meta().table, change).await
}

/// Writes the notification of `kind` of the row `id` down as `status`.
pub(super) async fn is_now(shop: &Subscribed, kind: Kind, id: Uuid, status: &str) -> TestResult {
    let meta = kind.meta();
    let sql = format!(
        r#"UPDATE "{}" SET "{}" = $2 WHERE "_id" = $1"#,
        meta.table, meta.status_col
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(status)
        .execute(&shop.pool)
        .await?;
    Ok(())
}

/// What a message tells: a note, a state or a postmortem, or that there is a new record.
fn word_of(message: &Value) -> String {
    let data = &message["data"];
    let word = [
        "note",
        "incidentState",
        "scheduledMaintenanceState",
        "postmortemNote",
    ]
    .into_iter()
    .find_map(|name| data[name].as_str())
    .or_else(|| message["eventType"].as_str());
    word.unwrap_or_default().to_owned()
}

/// What was told since the last time, one thing after the other, with the paths it went to.
fn heard(webhooks: &Webhooks) -> TestResult<Vec<(String, Vec<String>)>> {
    let mut heard: Vec<(String, Vec<String>)> = Vec::new();
    for (path, message) in webhooks.told()? {
        let word = word_of(&message);
        match heard.last_mut() {
            Some((last, paths)) if *last == word => paths.push(path),
            _ => heard.push((word, vec![path])),
        }
    }
    for (_, paths) in &mut heard {
        paths.sort();
    }
    Ok(heard)
}

/// Each of `words` told to all `subscribers`, one after the other.
fn each(words: &[&str], subscribers: usize) -> Vec<(String, Vec<String>)> {
    let words = words.iter();
    words
        .map(|word| ((*word).to_owned(), paths(subscribers)))
        .collect()
}

/// Two changes of one record wait together, and each of them takes several turns: everybody hears
/// of the first, and then of the second.
#[tokio::test]
async fn two_changes_of_a_record_are_told_one_after_the_other() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::from_millis(10)).await?;
    let shop = shop.with_settings(FOUR_AT_ONCE);
    let shop = shop.with_webhooks(&webhooks.url, 30).await?;
    // About twelve messages are the most that one of them sends in a turn.
    let pace = Pace {
        turn: Duration::from_millis(30),
        ..quick()
    };
    let deadline = JobDeadline::none();
    for kind in CHANGES.concat() {
        let id = record(&shop, kind.subject(), json!({})).await?;
        // They were entered the other way round.
        let now = Utc::now();
        let before = now - ChronoDuration::minutes(5);
        let second = happened(&shop, kind, id, "Resolved", now).await?;
        let first = happened(&shop, kind, id, "Acknowledged", before).await?;
        let ran = run_at_pace(&shop.deps, &deadline, kind, pace).await?;
        assert_eq!(ran, 2, "{kind:?}");
        let expected = each(&["Acknowledged", "Resolved"], 30);
        assert_eq!(heard(&webhooks)?, expected, "{kind:?}");
        for change in [first, second] {
            assert_eq!(shop.ended(kind, change).await?.0, "Success", "{kind:?}");
        }
    }
    Ok(())
}

/// The server that tells of the first one is killed: the second waits until a run has gone on
/// with the first.
#[tokio::test]
async fn a_change_waits_for_an_older_one_that_was_cut_off() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_settings(FOUR_AT_ONCE);
    let shop = shop.with_webhooks(&webhooks.url, 30).await?;
    let deadline = JobDeadline::none();
    for kind in CHANGES.concat() {
        let id = record(&shop, kind.subject(), json!({})).await?;
        let first = happened(&shop, kind, id, "Acknowledged", Utc::now()).await?;
        webhooks.answer(10);
        let is_there = || async { Ok(kept(&shop, first).await? == (10, 4)) };
        cut_off(&shop, &webhooks, kind, is_there).await?;
        webhooks.answer_all();
        let second = happened(&shop, kind, id, "Resolved", Utc::now()).await?;

        // Another server may have the first one still.
        let ran = run_at_pace(&shop.deps, &deadline, kind, quick()).await?;
        assert_eq!(ran, 0, "{kind:?}");
        let waits = ("Pending".to_owned(), None);
        assert_eq!(shop.ended(kind, second).await?, waits, "{kind:?}");

        two_minutes_later(&shop).await?;
        let ran = run_at_pace(&shop.deps, &deadline, kind, quick()).await?;
        assert_eq!(ran, 2, "{kind:?}");
        let expected = each(&["Acknowledged", "Resolved"], 30);
        assert_eq!(heard(&webhooks)?, expected, "{kind:?}");
    }
    Ok(())
}

/// Nobody hears what happened to a record before they hear that there is one: not while that
/// notification waits, nor while a server has it, nor after that server was killed.
#[tokio::test]
async fn a_change_waits_for_the_notification_of_the_new_record() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    // The slot of a run that was cut off runs out after two minutes too, which do not go by here.
    let shop = shop.with_settings(FOUR_AT_ONCE).with_settings(&[(
        "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT",
        "10",
    )]);
    let shop = shop.with_webhooks(&webhooks.url, 8).await?;
    let deadline = JobDeadline::none();
    for kind in CHANGES.concat() {
        let created = created(kind.subject())?;
        let id = record(&shop, kind.subject(), waiting(created)).await?;
        let change = happened(&shop, kind, id, "Acknowledged", Utc::now()).await?;
        let waits = ("Pending".to_owned(), None);
        let ran = run_at_pace(&shop.deps, &deadline, kind, quick()).await?;
        assert_eq!(ran, 0, "{kind:?}");
        assert_eq!(shop.ended(kind, change).await?, waits, "{kind:?}");

        webhooks.answer(2);
        let is_there = || async { Ok(kept(&shop, id).await? == (2, 4)) };
        cut_off(&shop, &webhooks, created, is_there).await?;
        webhooks.answer_all();
        let ran = run_at_pace(&shop.deps, &deadline, kind, quick()).await?;
        assert_eq!(ran, 0, "{kind:?}");
        assert_eq!(shop.ended(kind, change).await?, waits, "{kind:?}");

        two_minutes_later(&shop).await?;
        for job in [created, kind] {
            let ran = run_at_pace(&shop.deps, &deadline, job, quick()).await?;
            assert_eq!(ran, 1, "{job:?}");
        }
        let expected = each(&[created.meta().webhook_event_type, "Acknowledged"], 8);
        assert_eq!(heard(&webhooks)?, expected, "{kind:?}");
    }
    Ok(())
}

/// A change is not told a minute later because another job tells of the new record at that
/// moment: its run waits for that one, and sends it then.
#[tokio::test]
async fn a_run_sends_what_waited_once_the_older_one_has_ended() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 1).await?;
    let deadline = JobDeadline::none();
    for kind in CHANGES.concat() {
        let created = created(kind.subject())?;
        let id = record(&shop, kind.subject(), waiting(created)).await?;
        happened(&shop, kind, id, "Acknowledged", Utc::now()).await?;
        webhooks.answer(0);
        let before = webhooks.requests();
        let (told, changed, asked) = tokio::join!(
            run_at_pace(&shop.deps, &deadline, created, quick()),
            run_at_pace(&shop.deps, &deadline, kind, patient()),
            async {
                let is_asked = until(|| async { Ok(webhooks.requests() > before) }).await;
                // The other run has looked several times by now.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let asked = webhooks.requests() - before;
                webhooks.answer_all();
                is_asked.map(|()| asked)
            }
        );
        assert_eq!((told?, changed?, asked?), (1, 1, 1), "{kind:?}");
        let expected = each(&[created.meta().webhook_event_type, "Acknowledged"], 1);
        assert_eq!(heard(&webhooks)?, expected, "{kind:?}");
    }
    Ok(())
}

/// What several jobs tell of one record at the same time comes in the order in which it happened.
#[tokio::test]
async fn all_that_is_told_of_a_record_comes_in_the_order_in_which_it_happened() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::from_millis(5)).await?;
    let shop = shop.with_webhooks(&webhooks.url, 5).await?;
    let deadline = JobDeadline::none();
    for [state, note, edit] in CHANGES {
        let subject = state.subject();
        let created = created(subject)?;
        let mut with = waiting(created);
        let mut words = vec![
            created.meta().webhook_event_type,
            "Acknowledged",
            "We are on it.",
            "Resolved",
            "It was a cable.",
        ];
        if subject == Subject::Incident {
            with = merged(with, waiting(Kind::IncidentPostmortemPublished));
            with["postmortemNote"] = json!("We label our cables now.");
            with["showPostmortemOnStatusPage"] = json!(true);
            words.push("We label our cables now.");
        }
        let id = record(&shop, subject, with).await?;
        // They were entered in another order.
        let now = Utc::now();
        for (kind, word, minutes) in [
            (edit, "It was a cable.", 1),
            (state, "Resolved", 2),
            (state, "Acknowledged", 4),
            (note, "We are on it.", 3),
        ] {
            let at = now - ChronoDuration::minutes(minutes);
            happened(&shop, kind, id, word, at).await?;
        }

        let jobs = Kind::ALL.into_iter().filter(|job| job.subject() == subject);
        let runs = jobs.map(|job| run_at_pace(&shop.deps, &deadline, job, patient()));
        let told: u64 = try_join_all(runs).await?.into_iter().sum();
        assert_eq!(told, words.len() as u64, "{subject:?}");
        assert_eq!(heard(&webhooks)?, each(&words, 5), "{subject:?}");
    }
    Ok(())
}

/// Changes of two records of one project are told at the same time.
#[tokio::test]
async fn changes_of_two_records_do_not_wait_for_each_other() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 1).await?;
    let deadline = JobDeadline::none();
    for kind in CHANGES.concat() {
        for word in ["Acknowledged", "Resolved"] {
            let id = record(&shop, kind.subject(), json!({})).await?;
            happened(&shop, kind, id, word, Utc::now()).await?;
        }
        webhooks.answer(0);
        let both = webhooks.requests() + 2;
        let (ran, are_asked) =
            tokio::join!(run_at_pace(&shop.deps, &deadline, kind, quick()), async {
                let are_asked = until(|| async { Ok(webhooks.requests() == both) }).await;
                webhooks.answer_all();
                are_asked
            });
        are_asked?;
        assert_eq!(ran?, 2, "{kind:?}");
    }
    Ok(())
}

/// What has failed or was skipped, what is turned off and what is a draft holds up nothing. Sent
/// again later, it is told then.
#[tokio::test]
async fn what_is_not_on_its_way_holds_up_nothing() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 2).await?;
    let deadline = JobDeadline::none();
    for changes in CHANGES {
        let new = created(changes[0].subject())?.meta();
        let is_wanted = new.should_notify_col.ok_or("it can be turned off")?;
        for (kind, with) in changes.into_iter().zip([
            json!({ new.status_col: "Failed" }),
            json!({ new.status_col: "Skipped" }),
            json!({ new.status_col: "Pending", is_wanted: false }),
        ]) {
            let id = record(&shop, kind.subject(), with).await?;
            let [_, note, _] = changes;
            let before = Utc::now() - ChronoDuration::minutes(5);
            let draft = happened(&shop, note, id, "Perhaps a cable?", before).await?;
            let sql = format!(
                r#"UPDATE "{}" SET "isPublished" = FALSE WHERE "_id" = $1"#,
                note.meta().table
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(draft)
                .execute(&shop.pool)
                .await?;
            let failed = happened(&shop, kind, id, "Acknowledged", before).await?;
            is_now(&shop, kind, failed, "Failed").await?;
            happened(&shop, kind, id, "Resolved", Utc::now()).await?;
            let ran = run_at_pace(&shop.deps, &deadline, kind, quick()).await?;
            assert_eq!(ran, 1, "{kind:?}");
            assert_eq!(heard(&webhooks)?, each(&["Resolved"], 2), "{kind:?}");

            is_now(&shop, kind, failed, "Pending").await?;
            let ran = run_at_pace(&shop.deps, &deadline, kind, quick()).await?;
            assert_eq!(ran, 1, "{kind:?}");
            assert_eq!(heard(&webhooks)?, each(&["Acknowledged"], 2), "{kind:?}");
        }
    }
    Ok(())
}

/// An update waits while the notification of what it changes is sent. Nobody is told of an update
/// of what they were not told yet: that one says what stands there now.
#[tokio::test]
async fn an_update_waits_for_what_it_changes() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 2).await?;
    let deadline = JobDeadline::none();
    for (update, original) in [
        (Kind::IncidentNoteUpdated, Kind::IncidentNoteCreated),
        (Kind::EpisodeNoteUpdated, Kind::EpisodeNoteCreated),
        (
            Kind::ScheduledMaintenanceNoteUpdated,
            Kind::ScheduledMaintenanceNoteCreated,
        ),
        (Kind::AnnouncementUpdated, Kind::AnnouncementCreated),
    ] {
        let id = queued(&shop, update).await?;
        is_now(&shop, original, id, "InProgress").await?;
        let ran = run_at_pace(&shop.deps, &deadline, update, quick()).await?;
        assert_eq!(ran, 0, "{update:?}");
        let waits = ("Pending".to_owned(), None);
        assert_eq!(shop.ended(update, id).await?, waits, "{update:?}");

        is_now(&shop, original, id, "Success").await?;
        let ran = run_at_pace(&shop.deps, &deadline, update, quick()).await?;
        assert_eq!(ran, 1, "{update:?}");
        assert_eq!(webhooks.told()?.len(), 2, "{update:?}");
        assert_eq!(shop.ended(update, id).await?.0, "Success", "{update:?}");

        let id = queued(&shop, update).await?;
        is_now(&shop, original, id, "Pending").await?;
        let ran = run_at_pace(&shop.deps, &deadline, update, quick()).await?;
        assert_eq!(ran, 1, "{update:?}");
        assert!(webhooks.told()?.is_empty(), "{update:?}");
        let reason = "Subscribers have not been notified about the original post yet.";
        let skipped = ("Skipped".to_owned(), Some(reason.to_owned()));
        assert_eq!(shop.ended(update, id).await?, skipped, "{update:?}");
    }
    Ok(())
}
