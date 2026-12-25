//! What one run tells: everything that waits and is due, two of a project at a time. An
//! announcement that is shown next week is told later, and so is a maintenance event that its
//! status pages show next week.

use super::subscribed::{merged, waiting, Subscribed, TestResult};
use super::*;
use crate::executors::status_page_subscribers::SubscriberNotificationJobKind as Kind;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

/// More than one page of rows.
const MANY: usize = 150;

/// Runs the job of `kind`. How many notifications it settled, and the titles the webhook was
/// sent.
async fn told(shop: &Subscribed, kind: Kind) -> TestResult<(u64, Vec<String>)> {
    let settled = run_subscriber_notification_job(&shop.deps, &JobDeadline::none(), kind).await?;
    let mut titles = Vec::new();
    for body in shop.webhooks().await {
        let title = &body["data"]["title"];
        titles.push(title.as_str().ok_or("a title")?.to_string());
    }
    Ok((settled, titles))
}

/// Another project with a page and a subscriber of its own, which has the shop's webhook: the
/// project and the page.
async fn bakery(shop: &Subscribed) -> TestResult<(String, String)> {
    let project = seed_row(&shop.pool, "", "Project", json!({ "name": "Bakery" })).await?;
    let page =
        json!({ "name": "Bakery", "isPublicStatusPage": true, "enableWebhookSubscribers": true });
    let page = seed_row(&shop.pool, &project, "StatusPage", page).await?;
    let reader = json!({
        "statusPageId": page,
        "subscriberWebhook": shop.hook,
        "isAddedByTeam": true,
        "isSubscribedToAllResources": true,
        "isSubscribedToAllEventTypes": true,
        "isSubscriptionConfirmed": true,
    });
    seed_row(&shop.pool, &project, "StatusPageSubscriber", reader).await?;
    Ok((project, page))
}

/// An announcement on the bakery's page, with `with` on top.
async fn new_oven(shop: &Subscribed, bakery: &(String, String), with: Value) -> TestResult {
    let (project, page) = bakery;
    let announcement = json!({ "title": "New oven", "description": "Hot." });
    let announcement = merged(announcement, with);
    let announcement =
        seed_row(&shop.pool, project, "StatusPageAnnouncement", announcement).await?;
    let on = json!({ "announcementId": announcement, "statusPageId": page });
    seed_row(&shop.pool, project, "AnnouncementStatusPage", on).await?;
    Ok(())
}

/// A webhook of the shop's page that keeps its first two requests until a third one comes, or for
/// two seconds: the most requests it had at once. How long the server takes from one request to
/// the next depends on the machine.
async fn slow_webhook(shop: &Subscribed) -> TestResult<Arc<AtomicUsize>> {
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let so_far = Arc::new(AtomicUsize::new(0));
    let answer = {
        let most = Arc::clone(&most);
        move || async move {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            if so_far.fetch_add(1, Ordering::SeqCst) < 2 {
                let a_third = async {
                    while now.load(Ordering::SeqCst) < 3 {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                };
                let _ = tokio::time::timeout(Duration::from_secs(2), a_third).await;
            }
            now.fetch_sub(1, Ordering::SeqCst);
        }
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let slow = json!({ "subscriberWebhook": format!("http://{}/slow", listener.local_addr()?) });
    tokio::spawn(async move {
        let _ = axum::serve(listener, Router::new().fallback(answer)).await;
    });
    shop.subscriber(slow, true).await?;
    Ok(most)
}

/// `column` of the many rows of the shop is a week away. One of another project, made after them,
/// is due now.
async fn a_week_away_holds_back_none_due_now(
    shop: &Subscribed,
    kind: Kind,
    column: &str,
) -> TestResult {
    let table = kind.meta().table;
    let waits_until = |days: i64| json!({ column: Utc::now() + ChronoDuration::days(days) });
    for number in 0..MANY {
        let planned = json!({ "title": format!("Planned {number}") });
        let planned = merged(merged(waiting(kind), planned), waits_until(7));
        match kind {
            Kind::AnnouncementCreated => shop.announcement(planned).await?,
            _ => shop.maintenance(planned).await?,
        };
    }

    let bakery = bakery(shop).await?;
    let due = merged(waiting(kind), waits_until(-1));
    if kind == Kind::AnnouncementCreated {
        new_oven(shop, &bakery, due).await?;
    } else {
        let (project, page) = &bakery;
        let row = |table: &'static str, value: Value| seed_row(&shop.pool, project, table, value);
        let state = json!({ "name": "Scheduled", "color": "#2563eb", "order": 1, "isScheduledState": true });
        let event = json!({
            "title": "New oven",
            "currentScheduledMaintenanceStateId": row("ScheduledMaintenanceState", state).await?,
            "startsAt": Utc::now() + ChronoDuration::hours(1),
            "endsAt": Utc::now() + ChronoDuration::hours(2),
            "isVisibleOnStatusPage": true,
        });
        let due = row("ScheduledMaintenance", merged(event, due)).await?;
        let on = json!({ "scheduledMaintenanceId": due, "statusPageId": page });
        row("ScheduledMaintenanceStatusPage", on).await?;
    }

    assert_eq!(told(shop, kind).await?, (1, vec!["New oven".to_string()]));
    assert_eq!(told(shop, kind).await?, (0, Vec::new()));

    // Their time comes: one run tells of all of them, and no run of one again.
    let sql = format!(
        r#"UPDATE "{table}" SET "{column}" = NOW() - INTERVAL '1 minute' WHERE "projectId" = $1"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(shop.project)
        .execute(&shop.pool)
        .await?;
    let (settled, titles) = told(shop, kind).await?;
    assert_eq!((settled, titles.len()), (150, MANY));
    let titles: BTreeSet<String> = titles.into_iter().collect();
    let planned = (0..MANY).map(|number| format!("Planned {number}"));
    assert_eq!(titles, planned.collect());
    assert_eq!(told(shop, kind).await?, (0, Vec::new()));
    Ok(())
}

/// #17557: once 100 announcements of any project waited to be shown, no newer one was told.
#[tokio::test]
async fn announcements_shown_next_week_hold_back_none_shown_now() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    a_week_away_holds_back_none_due_now(&shop, Kind::AnnouncementCreated, "showAnnouncementAt")
        .await
}

/// #17557, for maintenance events with a publish time.
#[tokio::test]
async fn events_published_next_week_hold_back_none_published_now() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let kind = Kind::ScheduledMaintenanceCreated;
    a_week_away_holds_back_none_due_now(&shop, kind, "publishOnStatusPageAt").await
}

/// #17566: a run told of two of a project, and left the rest for the runs of the next minutes.
#[tokio::test]
async fn one_run_tells_of_every_incident_of_a_project_two_at_a_time() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let most_at_once = slow_webhook(&shop).await?;
    let kind = Kind::IncidentCreated;
    for number in 0..10 {
        let incident = json!({ "title": format!("Incident {number}"), "incidentNumber": number });
        shop.incident(merged(waiting(kind), incident)).await?;
    }
    let (settled, titles) = told(&shop, kind).await?;
    assert_eq!((settled, titles.len()), (10, 10));
    let titles: BTreeSet<String> = titles.into_iter().collect();
    let incidents = (0..10).map(|number| format!("Incident {number}"));
    assert_eq!(titles, incidents.collect());
    assert_eq!(most_at_once.load(Ordering::SeqCst), 2);
    Ok(())
}

/// #17566: the 100 oldest of a project took the places of everything newer in any other.
#[tokio::test]
async fn many_that_wait_in_one_project_hold_back_none_of_another() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let most_at_once = slow_webhook(&shop).await?;
    let kind = Kind::AnnouncementCreated;
    for _ in 0..MANY {
        shop.announcement(waiting(kind)).await?;
    }
    let shown = json!({ "showAnnouncementAt": Utc::now() });
    new_oven(&shop, &bakery(&shop).await?, merged(waiting(kind), shown)).await?;
    let (settled, titles) = told(&shop, kind).await?;
    assert_eq!((settled, titles.len()), (151, MANY + 1));
    // It is the newest, and does not wait until the others are through.
    let place = titles.iter().position(|title| title == "New oven");
    assert!(place.is_some_and(|place| place < MANY / 2), "{place:?}");
    assert_eq!(most_at_once.load(Ordering::SeqCst), 2);
    Ok(())
}

/// An update of an announcement that no page shows yet is told to nobody, also later: whoever
/// saves it is told so.
#[tokio::test]
async fn an_update_of_what_is_not_shown_yet_is_skipped() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let kind = Kind::AnnouncementUpdated;
    let moved = json!({
        "subscriberNotificationStatus": "Success",
        "showAnnouncementAt": Utc::now() + ChronoDuration::days(7),
    });
    let announcement = shop.announcement(merged(waiting(kind), moved)).await?;
    assert_eq!(told(&shop, kind).await?, (1, Vec::new()));
    let (status, message) = shop.ended(kind, announcement).await?;
    let reason = "This announcement is not shown on status pages yet, so subscribers were not \
                  notified about this update.";
    assert_eq!(
        (status.as_str(), message.as_deref()),
        ("Skipped", Some(reason))
    );
    Ok(())
}
