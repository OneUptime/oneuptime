//! A notification whose run ends before everybody was told: the next one goes on with the others,
//! and nobody is told twice (#18834).

use super::skip_reasons::{about, waiting};
use super::subscribed::{merged, Subscribed, TestResult};
use super::SubscriberNotificationJobKind as Kind;
use super::*;
use crate::executors::status_page_subscribers::remove_old_sendings;
use crate::executors::status_page_subscribers::sending::Progress;
use axum::http::Uri;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy};
use ou_model_hooks::resource_defaults::{
    register_subscriber_notification_hooks, register_subscribers_told_again_hooks,
    INCIDENT_HIDDEN_FROM_STATUS_PAGES_MESSAGE, SUBSCRIBERS_ALL_AGAIN_KEY,
    SUBSCRIBER_UPDATE_NOTIFY_KEY,
};
use parking_lot::Mutex;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The sentence that ends the message of a notification that fell short.
const GOES_ON: &str = "Retry sends it only to the subscribers who were not sent it yet.";

/// Webhooks of subscribers, each at a path of its own.
pub(super) struct Webhooks {
    pub(super) url: String,
    /// How many requests are answered. The others wait until it is more.
    answered: watch::Sender<usize>,
    taking: Arc<Taking>,
}

#[derive(Default)]
struct Taking {
    requests: AtomicUsize,
    /// How long they take for a message.
    takes: Duration,
    /// The path that takes none.
    refuses: Mutex<Option<&'static str>>,
    /// The paths that were asked and answered, in that order.
    asked: Mutex<Vec<String>>,
    /// What they were told.
    told: Mutex<Vec<String>>,
}

impl Webhooks {
    pub(super) async fn new(takes: Duration) -> TestResult<Self> {
        let (answered, _) = watch::channel(usize::MAX);
        let taking = Arc::new(Taking {
            takes,
            ..Taking::default()
        });
        let take = {
            let (answered, taking) = (answered.clone(), Arc::clone(&taking));
            move |uri: Uri, told: String| async move {
                let number = taking.requests.fetch_add(1, Ordering::SeqCst);
                let mut answered = answered.subscribe();
                let _ = answered.wait_for(|answered| number < *answered).await;
                tokio::time::sleep(taking.takes).await;
                taking.asked.lock().push(uri.path().to_owned());
                taking.told.lock().push(told);
                if *taking.refuses.lock() == Some(uri.path()) {
                    return StatusCode::BAD_REQUEST;
                }
                StatusCode::OK
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, Router::new().fallback(take)).await;
        });
        Ok(Self {
            url,
            answered,
            taking,
        })
    }

    pub(super) fn requests(&self) -> usize {
        self.taking.requests.load(Ordering::SeqCst)
    }

    /// Answers the next `requests` from now on, and none after them.
    pub(super) fn answer(&self, requests: usize) {
        self.answered.send_replace(self.requests() + requests);
    }

    pub(super) fn answer_all(&self) {
        self.answered.send_replace(usize::MAX);
    }

    fn refuse(&self, path: Option<&'static str>) {
        *self.taking.refuses.lock() = path;
    }

    /// The paths that were asked since the last time.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.taking.asked.lock())
    }

    /// What the webhooks were told since the last time, each message with its path.
    pub(super) fn told(&self) -> TestResult<Vec<(String, Value)>> {
        let told = std::mem::take(&mut *self.taking.told.lock());
        let messages = self.asked().into_iter().zip(told);
        messages
            .map(|(path, told)| Ok((path, serde_json::from_str(&told)?)))
            .collect()
    }

    /// The same, in the order of [`paths`].
    fn asked_in_order(&self) -> Vec<String> {
        let mut asked = self.asked();
        asked.sort();
        asked
    }
}

/// The paths of `subscribers` webhooks, each once.
pub(super) fn paths(subscribers: usize) -> Vec<String> {
    let mut paths: Vec<String> = (0..subscribers)
        .map(|number| format!("/{number}"))
        .collect();
    paths.sort();
    paths
}

/// Waits until `holds`.
pub(super) async fn until<F>(holds: impl Fn() -> F) -> TestResult
where
    F: Future<Output = TestResult<bool>>,
{
    for _ in 0..1500 {
        if holds().await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err("it did not come to that".into())
}

/// Four subscribers are told at once.
pub(super) const FOUR_AT_ONCE: &[(&str, &str)] =
    &[("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY", "4")];

/// A record of `subject` that the shop's page shows, with the columns of `with` on top.
pub(super) async fn record(shop: &Subscribed, subject: Subject, with: Value) -> TestResult<Uuid> {
    let has_no_postmortem =
        json!({ "subscriberNotificationStatusOnPostmortemPublished": "Skipped" });
    match subject {
        Subject::Incident => shop.incident(merged(has_no_postmortem, with)).await,
        Subject::Episode => {
            let incident = shop.incident(has_no_postmortem).await?;
            let episode = json!({
                "title": "Checkout outage",
                "isVisibleOnStatusPage": true,
                "currentIncidentStateId": shop.state,
            });
            let episode = shop.row("IncidentEpisode", merged(episode, with)).await?;
            let member = json!({ "incidentEpisodeId": episode, "incidentId": incident });
            shop.row("IncidentEpisodeMember", member).await?;
            Ok(episode)
        }
        Subject::Maintenance => shop.maintenance(with).await,
        Subject::Announcement => shop.announcement(with).await,
    }
}

/// A state that a record of `subject` moves to, as a row of its timeline names it.
pub(super) async fn state_called(
    shop: &Subscribed,
    subject: Subject,
    name: &str,
) -> TestResult<Value> {
    let (table, column) = if subject == Subject::Maintenance {
        ("ScheduledMaintenanceState", "scheduledMaintenanceStateId")
    } else {
        ("IncidentState", "incidentStateId")
    };
    let state = json!({ "name": name, "color": "#2563eb", "order": 2 });
    Ok(json!({ column: shop.row(table, state).await? }))
}

/// What `kind` tells of, waiting to be sent.
pub(super) async fn queued(shop: &Subscribed, kind: Kind) -> TestResult<Uuid> {
    let is_of_the_record = kind.record_column() == "_id";
    let mut with = if is_of_the_record {
        waiting(kind)
    } else {
        json!({})
    };
    if kind == Kind::IncidentPostmortemPublished {
        with["postmortemNote"] = json!("A disk was full.");
        with["showPostmortemOnStatusPage"] = json!(true);
    }
    let record = record(shop, kind.subject(), with).await?;
    if is_of_the_record {
        return Ok(record);
    }
    let next = state_called(shop, kind.subject(), "Next").await?;
    about(shop, kind, json!({ kind.record_column(): record }), next).await
}

/// Queues the notification again as Retry does, or changes its record otherwise, with `asks`
/// beside it.
async fn update(
    shop: &Subscribed,
    kind: Kind,
    id: Uuid,
    change: Value,
    asks: Option<&str>,
) -> TestResult {
    let mut hooks = PgHookRegistry::new();
    register_subscriber_notification_hooks(&mut hooks)?;
    register_subscribers_told_again_hooks(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(shop.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let change = change.as_object().cloned().unwrap_or_default();
    let mut update = UpdateBy::by_id(id, change, InteractionProps::root());
    let asks = asks.map(|key| (key.to_owned(), json!(true)));
    update.misc_data_props.extend(asks);
    let table = find_table(kind.meta().table).ok_or("no table")?;
    assert_eq!(service.update_by(table, update).await?, 1);
    Ok(())
}

/// What Retry writes.
fn retry(kind: Kind) -> Value {
    json!({ kind.meta().status_col: "Pending" })
}

/// How far the notification has come, as the database keeps it: the messages that were sent, and
/// the subscribers whose messages are on their way.
pub(super) async fn kept(shop: &Subscribed, id: Uuid) -> TestResult<(u64, usize)> {
    let progress: Option<sqlx::types::Json<Progress>> = sqlx::query_scalar(
        r#"SELECT "progress" FROM public."ou_subscriber_sendings" WHERE "record_id" = $1"#,
    )
    .bind(id)
    .fetch_optional(&shop.pool)
    .await?;
    let progress = progress.map(|progress| progress.0).unwrap_or_default();
    let sent = progress.values().map(|place| place.told.sent()).sum();
    let open = progress.values().map(|place| place.open.len()).sum();
    Ok((sent, open))
}

/// Two minutes go by: what the run that was cut off had is anybody's, and nothing that it wrote
/// last is still on its way.
pub(super) async fn two_minutes_later(shop: &Subscribed) -> TestResult {
    let sql = r#"UPDATE public."ou_subscriber_sendings"
                 SET "free_at" = "free_at" - interval '2 minutes', "holder" = gen_random_uuid()"#;
    sqlx::query(sql).execute(&shop.pool).await?;
    Ok(())
}

/// Runs the job of `kind` until `is_there`, and cuts it off there, as a server that is killed does.
pub(super) async fn cut_off<F>(
    shop: &Subscribed,
    webhooks: &Webhooks,
    kind: Kind,
    is_there: impl Fn() -> F,
) -> TestResult
where
    F: Future<Output = TestResult<bool>>,
{
    let pace = Pace {
        keeps_every: Duration::from_millis(10),
        ..Pace::default()
    };
    let deadline = JobDeadline::none();
    tokio::select! {
        ran = run_at_pace(&shop.deps, &deadline, kind, pace) => {
            return Err(format!("{kind:?}: the run ended with {ran:?}").into());
        }
        is_there = until(is_there) => is_there?,
    }
    // Nobody waits for the answers of that server any more.
    until(|| async { Ok(webhooks.answered.receiver_count() == 0) }).await
}

/// The time of a run is up, or its server stops: it lets the messages end that are on their way,
/// and says how many were told. The next run tells exactly the others.
#[tokio::test]
async fn a_notification_whose_run_ends_goes_on_with_the_others() -> TestResult {
    let kind = Kind::IncidentCreated;
    for is_the_server_stopping in [false, true] {
        let Some(shop) = Subscribed::new().await? else {
            return Ok(());
        };
        let webhooks = Webhooks::new(Duration::ZERO).await?;
        let shop = shop.with_settings(FOUR_AT_ONCE);
        let shop = shop.with_webhooks(&webhooks.url, 30).await?;
        let id = queued(&shop, kind).await?;
        let told_pages = || async {
            let sql = r#"SELECT "statusPagesNotifiedOnCreation" FROM "Incident" WHERE "_id" = $1"#;
            let pages: Option<Value> = sqlx::query_scalar(sql)
                .bind(id)
                .fetch_one(&shop.pool)
                .await?;
            TestResult::Ok(pages)
        };
        webhooks.answer(10);
        let deadline = JobDeadline::none();
        let (stop, stops) = watch::channel(false);
        let deps = shop.deps.clone().with_shutdown_signal(stops);
        let (ran, ended) = tokio::join!(
            run_subscriber_notification_job(&deps, &deadline, kind),
            async {
                until(|| async { Ok(webhooks.requests() == 14) }).await?;
                if is_the_server_stopping {
                    stop.send_replace(true);
                } else {
                    deadline.end(DeadlineReason::Timeout("its time is up".to_owned()));
                }
                webhooks.answer_all();
                TestResult::Ok(())
            }
        );
        ended?;
        assert_eq!(ran?, 0);
        let (status, message) = shop.ended(kind, id).await?;
        assert_eq!(status, "InProgress");
        assert_eq!(
            message.as_deref(),
            Some(
                "This notification is still being sent. So far 14 messages were sent. Shop \
                 status: 14 webhook sent."
            )
        );
        assert_eq!(told_pages().await?, Some(json!([])));
        assert!(shop.feed("IncidentFeed").await?.is_empty());

        let ran = run_subscriber_notification_job(&shop.deps, &JobDeadline::none(), kind).await?;
        assert_eq!(ran, 1);
        assert_eq!(webhooks.asked_in_order(), paths(30));
        let (status, message) = shop.ended(kind, id).await?;
        assert_eq!(status, "Success");
        assert_eq!(
            message.as_deref(),
            Some(
                "Notifications sent successfully to all subscribers. Shop status: 30 webhook \
                 sent."
            )
        );
        assert_eq!(told_pages().await?, Some(json!([shop.page])));
        let (_, more, _) = shop.only_entry("IncidentFeed").await?;
        assert!(
            more.contains("- **Shop status**: 30 webhook sent."),
            "{more}"
        );
        // It is over: nothing is kept, and nothing is sent.
        assert_eq!(kept(&shop, id).await?, (0, 0));
        shop.told_by(kind).await?;
        assert_eq!(webhooks.asked(), Vec::<String>::new());
    }
    Ok(())
}

/// A server that is killed says nothing more. The next run tells everybody whose message had not
/// ended, whatever the notification is about, and nobody who took it.
#[tokio::test]
async fn a_notification_that_is_cut_off_goes_on_with_the_others() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_settings(FOUR_AT_ONCE);
    let shop = shop.with_webhooks(&webhooks.url, 30).await?;
    for kind in Kind::ALL {
        let id = queued(&shop, kind).await?;
        webhooks.answer(10);
        let is_there = || async { Ok(kept(&shop, id).await? == (10, 4)) };
        cut_off(&shop, &webhooks, kind, is_there).await?;
        assert_eq!(shop.ended(kind, id).await?.0, "InProgress", "{kind:?}");
        webhooks.answer_all();

        // Another server may have it still.
        let deadline = JobDeadline::none();
        let ran = run_subscriber_notification_job(&shop.deps, &deadline, kind).await?;
        assert_eq!(ran, 0, "{kind:?}");
        assert_eq!(webhooks.taking.asked.lock().len(), 10, "{kind:?}");

        two_minutes_later(&shop).await?;
        let ran = run_subscriber_notification_job(&shop.deps, &deadline, kind).await?;
        assert_eq!(ran, 1, "{kind:?}");
        assert_eq!(webhooks.asked_in_order(), paths(30), "{kind:?}");
        let (status, message) = shop.ended(kind, id).await?;
        assert_eq!(status, "Success", "{kind:?}: {message:?}");
        let message = message.unwrap_or_default();
        let counted = "Shop status: 30 webhook sent.";
        assert!(message.ends_with(counted), "{kind:?}: {message}");
    }
    Ok(())
}

/// Retry goes on with those who were not told. Whoever wants everybody told again asks for it.
#[tokio::test]
async fn retry_tells_those_who_were_not_told_and_everybody_when_asked() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    for kind in Kind::ALL {
        let id = queued(&shop, kind).await?;
        webhooks.refuse(Some("/2"));
        shop.told_by(kind).await?;
        assert_eq!(webhooks.asked_in_order(), paths(4), "{kind:?}");
        let fell_short = format!(
            "Not every subscriber was sent this notification: 1 of 4 messages failed. Shop \
             status: 3 webhook sent; 1 webhook failed. {GOES_ON}"
        );
        let (status, message) = shop.ended(kind, id).await?;
        assert_eq!(
            (status.as_str(), message),
            ("Failed", Some(fell_short.clone())),
            "{kind:?}"
        );

        // It refuses the message still.
        update(&shop, kind, id, retry(kind), None).await?;
        shop.told_by(kind).await?;
        assert_eq!(webhooks.asked(), ["/2"], "{kind:?}");
        let (status, message) = shop.ended(kind, id).await?;
        assert_eq!(
            (status.as_str(), message),
            ("Failed", Some(fell_short)),
            "{kind:?}"
        );

        update(
            &shop,
            kind,
            id,
            retry(kind),
            Some(SUBSCRIBERS_ALL_AGAIN_KEY),
        )
        .await?;
        shop.told_by(kind).await?;
        assert_eq!(webhooks.asked_in_order(), paths(4), "{kind:?}");

        webhooks.refuse(None);
        update(&shop, kind, id, retry(kind), None).await?;
        shop.told_by(kind).await?;
        assert_eq!(webhooks.asked(), ["/2"], "{kind:?}");
        let (status, message) = shop.ended(kind, id).await?;
        assert_eq!(status, "Success", "{kind:?}: {message:?}");
        let message = message.unwrap_or_default();
        assert!(
            message.ends_with("Shop status: 4 webhook sent."),
            "{kind:?}: {message}"
        );
    }
    Ok(())
}

/// Whoever edits a note or an announcement and notifies its subscribers tells all of them what it
/// says now, also when the notification of the edit before fell short.
#[tokio::test]
async fn the_next_edit_is_told_to_everybody() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    for (kind, column) in [
        (Kind::IncidentNoteUpdated, "note"),
        (Kind::EpisodeNoteUpdated, "note"),
        (Kind::ScheduledMaintenanceNoteUpdated, "note"),
        (Kind::AnnouncementUpdated, "description"),
    ] {
        let id = queued(&shop, kind).await?;
        webhooks.refuse(Some("/2"));
        shop.told_by(kind).await?;
        assert_eq!(shop.ended(kind, id).await?.0, "Failed", "{kind:?}");
        assert_eq!(webhooks.asked().len(), 4, "{kind:?}");

        webhooks.refuse(None);
        let edit = json!({ column: "It is fixed." });
        update(&shop, kind, id, edit, Some(SUBSCRIBER_UPDATE_NOTIFY_KEY)).await?;
        shop.told_by(kind).await?;
        assert_eq!(webhooks.asked_in_order(), paths(4), "{kind:?}");
        assert_eq!(shop.ended(kind, id).await?.0, "Success", "{kind:?}");
    }
    Ok(())
}

/// A run begins nothing that it has no time for: the next one sends that whole.
#[tokio::test]
async fn a_notification_that_comes_near_the_end_of_a_run_is_sent_whole_by_the_next() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    let kind = Kind::AnnouncementCreated;
    let first = shop.announcement(waiting(kind)).await?;
    webhooks.answer(0);
    // Half of its time is kept for the last messages, and it begins no turn in the quarter before.
    let begun = Instant::now();
    let deadline = JobDeadline::with_timeout(Duration::from_secs(12));
    let (ran, second) = tokio::join!(
        run_subscriber_notification_job(&shop.deps, &deadline, kind),
        async {
            until(|| async { Ok(webhooks.requests() == 4) }).await?;
            until(|| async { Ok(begun.elapsed() > Duration::from_millis(3200)) }).await?;
            let second = shop.announcement(waiting(kind)).await?;
            webhooks.answer_all();
            TestResult::Ok(second)
        }
    );
    let second = second?;
    assert_eq!(ran?, 1);
    assert_eq!(shop.ended(kind, first).await?.0, "Success");
    assert_eq!(
        shop.ended(kind, second).await?,
        ("Pending".to_owned(), None)
    );
    assert_eq!(webhooks.asked_in_order(), paths(4));

    shop.told_by(kind).await?;
    assert_eq!(shop.ended(kind, second).await?.0, "Success");
    assert_eq!(webhooks.asked_in_order(), paths(4));
    Ok(())
}

/// What another project tells its subscribers is sent while a page with many of them is told.
#[tokio::test]
async fn a_large_notification_does_not_hold_up_another_project() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let neighbour = shop.neighbour().await?;
    let shop = shop.with_webhooks(&webhooks.url, 30).await?;
    let kind = Kind::AnnouncementCreated;
    let large = shop.announcement(waiting(kind)).await?;
    webhooks.answer(0);
    let pace = Pace {
        looks_every: Duration::from_millis(20),
        ..Pace::default()
    };
    let told = async {
        until(|| async { Ok(webhooks.requests() > 0) }).await?;
        let small = neighbour.announcement(waiting(kind)).await?;
        until(|| async { Ok(neighbour.ended(kind, small).await?.0 == "Success") }).await?;
        assert_eq!(neighbour.webhooks().await.len(), 1);
        assert_eq!(shop.ended(kind, large).await?.0, "InProgress");
        TestResult::Ok(())
    };
    let deadline = JobDeadline::none();
    tokio::select! {
        ran = run_at_pace(&shop.deps, &deadline, kind, pace) => {
            Err(format!("the run ended before: {ran:?}").into())
        }
        told = told => told,
    }
}

/// However many large notifications there are, a small one has its turn before they are through.
#[tokio::test]
async fn large_notifications_take_turns_with_a_small_one() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let shop = shop.with_settings(&[
        ("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY", "2"),
        // A run then sends four at once.
        (
            "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT",
            "2",
        ),
    ]);
    let webhooks = Webhooks::new(Duration::from_millis(20)).await?;
    let kind = Kind::AnnouncementCreated;
    let mut expected = Vec::new();
    for (project, subscribers) in [40, 40, 40, 40, 1].into_iter().enumerate() {
        let address = format!("{}/{project}", webhooks.url);
        let neighbour = shop.neighbour().await?;
        let neighbour = neighbour.with_webhooks(&address, subscribers).await?;
        neighbour.announcement(waiting(kind)).await?;
        expected.extend(
            paths(subscribers)
                .iter()
                .map(|path| format!("/{project}{path}")),
        );
    }
    // Twenty messages are the most that one of them sends in a turn.
    let pace = Pace {
        turn: Duration::from_millis(200),
        looks_every: Duration::from_millis(20),
        ..Pace::default()
    };
    let deadline = JobDeadline::none();
    assert_eq!(run_at_pace(&shop.deps, &deadline, kind, pace).await?, 5);

    let mut asked = webhooks.asked();
    let small = asked
        .iter()
        .position(|path| path == "/4/0")
        .ok_or("not told")?;
    for large in ["/0/", "/1/", "/2/", "/3/"] {
        let before = asked[..small].iter().filter(|path| path.starts_with(large));
        let before = before.count();
        assert!(before < 40, "{large} was through before the small one");
    }
    asked.sort();
    expected.sort();
    assert_eq!(asked, expected);
    Ok(())
}

/// An incident that is limited to pages tells each address once across them, also when the pages
/// are told by different runs.
#[tokio::test]
async fn an_address_is_told_once_across_the_pages_of_several_runs() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_settings(&[("SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY", "1")]);
    let shop = shop.with_webhooks(&webhooks.url, 0).await?;
    let kind = Kind::IncidentCreated;
    let limited = json!({ "isScopedToStatusPages": true });
    let incident = shop.incident(merged(waiting(kind), limited)).await?;
    let limited = json!({ "incidentId": incident, "statusPageId": shop.page });
    shop.link("IncidentStatusPage", limited).await?;
    let page = json!({ "name": "Site 2", "isPublicStatusPage": true });
    let page = shop.row("StatusPage", page).await?;
    let resource = json!({ "statusPageId": page, "monitorId": shop.monitor, "displayName": "Checkout", "order": 1 });
    shop.row("StatusPageResource", resource).await?;
    let limited = json!({ "incidentId": incident, "statusPageId": page });
    shop.link("IncidentStatusPage", limited).await?;
    // Told in the order of their ids. The run ends when the webhook of the first page is asked.
    let last_of_the_first_page = format!("{}/0", webhooks.url);
    for (id, address) in [
        (1, json!({ "subscriberEmail": "reader@example.com" })),
        (2, json!({ "subscriberWebhook": last_of_the_first_page })),
        (
            3,
            json!({ "statusPageId": page, "subscriberEmail": " Reader@Example.com" }),
        ),
        (
            4,
            json!({ "statusPageId": page, "subscriberEmail": "other@example.com" }),
        ),
    ] {
        let id = json!({ "_id": Uuid::from_u128(id) });
        shop.subscriber(merged(address, id), true).await?;
    }
    webhooks.answer(0);
    let deadline = JobDeadline::none();
    let (ran, ended) = tokio::join!(
        run_subscriber_notification_job(&shop.deps, &deadline, kind),
        async {
            until(|| async { Ok(webhooks.requests() == 1) }).await?;
            deadline.end(DeadlineReason::Timeout("its time is up".to_owned()));
            webhooks.answer_all();
            TestResult::Ok(())
        }
    );
    ended?;
    assert_eq!(ran?, 0);
    let to = |emails: Vec<(String, String)>| -> Vec<String> {
        emails.into_iter().map(|(to, _)| to).collect()
    };
    assert_eq!(to(shop.emailed().await), ["reader@example.com"]);

    shop.told_by(kind).await?;
    assert_eq!(to(shop.emailed().await), ["other@example.com"]);
    assert_eq!(webhooks.asked(), ["/0"]);
    let (_, more) = shop.feed("IncidentFeed").await?.remove(0);
    let again = "- **Site 2**: 1 email sent. Not sent again to 1 email address already sent it \
                 through another status page.";
    assert!(more.contains(again), "{more}");
    Ok(())
}

/// An incident that is hidden while its subscribers are told is told to nobody else, and to the
/// others when it is shown and sent again.
#[tokio::test]
async fn an_incident_that_is_hidden_meanwhile_is_told_to_nobody_else() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_settings(FOUR_AT_ONCE);
    let shop = shop.with_webhooks(&webhooks.url, 30).await?;
    let kind = Kind::IncidentCreated;
    let incident = queued(&shop, kind).await?;
    webhooks.answer(10);
    let is_there = || async { Ok(kept(&shop, incident).await? == (10, 4)) };
    cut_off(&shop, &webhooks, kind, is_there).await?;
    webhooks.answer_all();
    two_minutes_later(&shop).await?;

    let visible = |is_visible: bool| json!({ "isVisibleOnStatusPage": is_visible });
    update(&shop, kind, incident, visible(false), None).await?;
    shop.told_by(kind).await?;
    assert_eq!(webhooks.taking.asked.lock().len(), 10);
    let hidden =
        format!("{INCIDENT_HIDDEN_FROM_STATUS_PAGES_MESSAGE} 10 messages were sent before.");
    let ended = shop.ended(kind, incident).await?;
    assert_eq!(ended, ("Skipped".to_owned(), Some(hidden)));

    let shown = merged(visible(true), retry(kind));
    update(&shop, kind, incident, shown, None).await?;
    shop.told_by(kind).await?;
    assert_eq!(webhooks.asked_in_order(), paths(30));
    assert_eq!(shop.ended(kind, incident).await?.0, "Success");
    Ok(())
}

/// A notification whose every run was cut off before anybody was told would end every run there
/// is. After five of them it has failed, and Retry sends it.
#[tokio::test]
async fn a_notification_that_every_run_is_cut_off_at_fails() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    // The slot of a run that was cut off runs out after two minutes too, which do not go by here.
    let shop = shop.with_settings(&[(
        "SUBSCRIBER_NOTIFICATION_MAX_CONCURRENT_SENDS_PER_PROJECT",
        "10",
    )]);
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    let kind = Kind::AnnouncementCreated;
    let id = shop.announcement(waiting(kind)).await?;
    webhooks.answer(0);
    for _ in 0..5 {
        let asked = webhooks.requests() + 4;
        cut_off(&shop, &webhooks, kind, || async {
            Ok(webhooks.requests() == asked)
        })
        .await?;
        two_minutes_later(&shop).await?;
    }
    webhooks.answer_all();
    shop.told_by(kind).await?;
    assert_eq!(webhooks.asked(), Vec::<String>::new());
    let (status, message) = shop.ended(kind, id).await?;
    let message = message.unwrap_or_default();
    assert_eq!(status, "Failed", "{message}");
    assert!(message.ends_with(GOES_ON), "{message}");

    update(&shop, kind, id, retry(kind), None).await?;
    shop.told_by(kind).await?;
    assert_eq!(webhooks.asked_in_order(), paths(4));
    assert_eq!(shop.ended(kind, id).await?.0, "Success");
    Ok(())
}

/// How far a notification has come may have been written by a later release. The run says that it
/// cannot read it, and sends the others.
#[tokio::test]
async fn one_that_cannot_be_read_holds_up_no_other() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    let kind = Kind::AnnouncementCreated;
    let first = shop.announcement(waiting(kind)).await?;
    webhooks.answer(0);
    cut_off(&shop, &webhooks, kind, || async {
        Ok(webhooks.requests() == 4)
    })
    .await?;
    let sql = r#"UPDATE public."ou_subscriber_sendings"
                 SET "progress" = '{"other": 1}', "free_at" = now()"#;
    sqlx::query(sql).execute(&shop.pool).await?;
    let second = shop.announcement(waiting(kind)).await?;
    webhooks.answer_all();

    let ran = run_subscriber_notification_job(&shop.deps, &JobDeadline::none(), kind).await;
    assert!(ran.is_err(), "{ran:?}");
    assert_eq!(shop.ended(kind, first).await?.0, "InProgress");
    assert_eq!(shop.ended(kind, second).await?.0, "Success");
    assert_eq!(webhooks.asked_in_order(), paths(4));
    Ok(())
}

/// Who was not told is known for thirty days. After that Retry begins with everybody again, and
/// the notification says so.
#[tokio::test]
async fn what_no_retry_goes_on_from_is_removed() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    webhooks.refuse(Some("/2"));
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    let ended_before = |id: Uuid, days: i32| {
        sqlx::query(
            r#"UPDATE public."ou_subscriber_sendings"
               SET "ended_at" = now() - make_interval(days => $2) WHERE "record_id" = $1"#,
        )
        .bind(id)
        .bind(days)
        .execute(&shop.pool)
    };
    for (kind, starts_over) in [
        (
            Kind::IncidentCreated,
            "Retry sends it again to the status pages that were not sent it in full, including \
             the subscribers who already got it.",
        ),
        (
            Kind::ScheduledMaintenanceStateChanged,
            "Retry sends it again to every status page, including the subscribers who already \
             got it.",
        ),
    ] {
        let (old, new) = (queued(&shop, kind).await?, queued(&shop, kind).await?);
        shop.told_by(kind).await?;
        ended_before(old, 31).await?;
        ended_before(new, 29).await?;
        remove_old_sendings(&shop.pool).await?;
        for (id, says) in [(old, starts_over), (new, GOES_ON)] {
            let (status, message) = shop.ended(kind, id).await?;
            let message = message.unwrap_or_default();
            assert_eq!(status, "Failed", "{kind:?}");
            assert!(message.ends_with(says), "{kind:?}: {message}");
        }
        webhooks.asked();
        for (id, told) in [(new, vec!["/2".to_owned()]), (old, paths(4))] {
            update(&shop, kind, id, retry(kind), None).await?;
            shop.told_by(kind).await?;
            assert_eq!(webhooks.asked_in_order(), told, "{kind:?}");
        }
        // A record that is gone, or that a server of the release before has sent since.
        let sql = format!(r#"DELETE FROM "{}" WHERE "_id" = $1"#, kind.meta().table);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(old)
            .execute(&shop.pool)
            .await?;
        let sent = json!({ kind.meta().status_col: "Success" });
        update(&shop, kind, new, sent, None).await?;
        remove_old_sendings(&shop.pool).await?;
        let left: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM public."ou_subscriber_sendings""#)
                .fetch_one(&shop.pool)
                .await?;
        assert_eq!(left, 0, "{kind:?}");
    }
    Ok(())
}

/// Whether a statement waits for somebody else's transaction.
async fn waits_for_another(shop: &Subscribed) -> TestResult<bool> {
    let sql = r#"SELECT EXISTS (SELECT FROM pg_stat_activity
                  WHERE datname = current_database() AND wait_event_type = 'Lock')"#;
    Ok(sqlx::query_scalar(sql).fetch_one(&shop.pool).await?)
}

/// Somebody saves an announcement while its message is made ready. It goes out in the same run, and
/// says what the announcement says then (#19171).
#[tokio::test]
async fn what_is_saved_while_its_message_is_made_ready_is_told_in_the_same_run() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    let kind = Kind::AnnouncementCreated;
    let id = shop.announcement(waiting(kind)).await?;
    let mut saving = shop.pool.begin().await?;
    let save = r#"UPDATE "StatusPageAnnouncement"
                  SET "title" = 'We are open again', "version" = "version" + 1 WHERE "_id" = $1"#;
    sqlx::query(save).bind(id).execute(&mut *saving).await?;

    // The run has read what it was before, and waits for them to claim it.
    let deadline = JobDeadline::none();
    let run = run_subscriber_notification_job(&shop.deps, &deadline, kind);
    let saved = async {
        until(|| waits_for_another(&shop)).await?;
        TestResult::Ok(saving.commit().await?)
    };
    let (ran, saved) = tokio::join!(run, saved);
    saved?;
    assert_eq!(ran?, 1);
    assert_eq!(shop.ended(kind, id).await?.0, "Success");
    assert_eq!(webhooks.asked_in_order(), paths(4));
    let told = webhooks.taking.told.lock().clone();
    assert!(
        told.iter().all(|told| told.contains("We are open again")),
        "{told:?}"
    );
    Ok(())
}

/// One that is saved again and again while its message is made ready holds up no other.
#[tokio::test]
async fn what_is_saved_again_and_again_holds_up_no_other() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let webhooks = Webhooks::new(Duration::ZERO).await?;
    let shop = shop.with_webhooks(&webhooks.url, 4).await?;
    let kind = Kind::AnnouncementCreated;
    let first = shop.announcement(waiting(kind)).await?;
    // It is never as it was read, when it is claimed.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"CREATE SEQUENCE claims;
           CREATE FUNCTION was_saved() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN PERFORM nextval('claims'); RETURN NULL; END $$;
           CREATE TRIGGER was_saved BEFORE UPDATE ON "StatusPageAnnouncement"
           FOR EACH ROW WHEN (OLD."_id" = '{first}') EXECUTE FUNCTION was_saved()"#
    )))
    .execute(&shop.pool)
    .await?;
    let second = shop.announcement(waiting(kind)).await?;

    let ran = run_subscriber_notification_job(&shop.deps, &JobDeadline::none(), kind).await?;
    assert_eq!(ran, 1);
    assert_eq!(shop.ended(kind, first).await?.0, "Pending");
    assert_eq!(shop.ended(kind, second).await?.0, "Success");
    let claims: i64 = sqlx::query_scalar("SELECT last_value FROM claims")
        .fetch_one(&shop.pool)
        .await?;
    assert_eq!(claims, 6);
    Ok(())
}
