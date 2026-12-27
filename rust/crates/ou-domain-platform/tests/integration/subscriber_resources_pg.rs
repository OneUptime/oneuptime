//! The resources and the event types that visitors pick for their subscription, on PostgreSQL
//! (#18574): resources the status page shows them, and event types there are. What a subscription
//! holds already it keeps.

use crate::common::{send_json, HttpResponse, TestResult};
use crate::subscriber_contacts_pg::{page, told, Page};
use axum::http::{Method, StatusCode};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

type Subscription = (Vec<Uuid>, Option<Value>, bool);

/// A status page whose visitors pick resources and event types, and a subscription of it.
struct Picks {
    page: Page,
    another_page: Uuid,
    /// The way of its Update Subscription page.
    link: String,
}

async fn picks() -> TestResult<Option<Picks>> {
    let Some(page) = page().await? else {
        return Ok(None);
    };
    let (another_page, subscriber, token) = (Uuid::new_v4(), Uuid::new_v4(), "c".repeat(64));
    let (project, id) = (page.project, page.id);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "StatusPage" SET "allowSubscribersToChooseResources" = true,
               "allowSubscribersToChooseEventTypes" = true;
           INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{another_page}', 1, '{project}', 'Partners', 'partners');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
               "priority")
           VALUES ('{project}', 1, '{project}', 'Operational', 'operational', '#00ff00', 1);
           INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
               "subscriberEmail", "unsubscribeToken", "isSubscriptionConfirmed",
               "isSubscribedToAllResources", "isSubscribedToAllEventTypes")
           VALUES ('{subscriber}', 1, '{project}', '{id}', 'ann@example.com', '{token}', true,
               false, false);"#
    )))
    .execute(&page.pool)
    .await?;
    let link = format!("/api/status-page/update-subscription/{id}/{subscriber}/{token}");
    Ok(Some(Picks {
        page,
        another_page,
        link,
    }))
}

impl Picks {
    /// A resource of `page`, by a monitor of its own that has the same ID.
    async fn resource(&self, page: Uuid) -> TestResult<Uuid> {
        let (id, project) = (Uuid::new_v4(), self.page.project);
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId")
               VALUES ('{id}', 1, '{project}', 'API', '{id}', 'Website', '{project}');
               INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId",
                   "monitorId", "displayName", "order")
               VALUES ('{id}', 1, '{project}', '{page}', '{id}', 'API', 1);"#
        )))
        .execute(&self.page.pool)
        .await?;
        Ok(id)
    }

    async fn archive_the_monitor_of(&self, resource: Uuid) -> TestResult {
        sqlx::query(r#"UPDATE "Monitor" SET "isArchived" = true WHERE "_id" = $1"#)
            .bind(resource)
            .execute(&self.page.pool)
            .await?;
        Ok(())
    }

    /// Saves the Update Subscription page.
    async fn save(&self, change: &Value) -> TestResult<HttpResponse> {
        send_json(&self.page.router, Method::PUT, &self.link, &[], change).await
    }

    /// The resources each subscription there is holds, its event types, and whether it is
    /// cancelled.
    async fn subscriptions(&self) -> TestResult<Vec<Subscription>> {
        Ok(sqlx::query_as(
            r#"SELECT ARRAY(SELECT "statusPageResourceId"
                            FROM "StatusPageSubscriberStatusPageResource"
                            WHERE "statusPageSubscriberId" = subscriber."_id" ORDER BY 1),
                      "statusPageEventTypes", "isUnsubscribed"
               FROM "StatusPageSubscriber" subscriber"#,
        )
        .fetch_all(&self.page.pool)
        .await?)
    }
}

/// Waits until somebody waits for the row that this test holds.
async fn until_one_waits(pool: &PgPool) -> TestResult {
    for _ in 0..500 {
        let waits = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                            WHERE datname = current_database() AND wait_event_type = 'Lock')",
        );
        if waits.fetch_one(pool).await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err("nobody waited for the subscription".into())
}

fn refusal(resource: &str) -> String {
    format!(
        "This status page subscriber references records that are not in this project: Subscribed to Resources \"{resource}\". Please pick values from this project and try again."
    )
}

/// The page sends the whole subscription with every save.
#[tokio::test]
async fn a_subscription_keeps_a_resource_its_page_shows_no_more_until_it_is_taken_off() -> TestResult
{
    let picks = ou_testkit::or_skip!(picks().await?);
    let page = picks.page.id;
    let (hidden, shop, mail) = (
        picks.resource(page).await?,
        picks.resource(page).await?,
        picks.resource(page).await?,
    );
    let save = |resources: &[Uuid], event_types: &[&str], is_cancelled: bool| {
        json!({
            "isUnsubscribed": is_cancelled,
            "isSubscribedToAllResources": false,
            "statusPageResources": resources,
            "isSubscribedToAllEventTypes": false,
            "statusPageEventTypes": event_types,
        })
    };
    let all = ["Incident", "Announcement"];
    let picked = picks.save(&save(&[hidden, shop], &all, false)).await?;
    assert_eq!(picked.status, StatusCode::OK, "{}", picked.text()?);
    picks.archive_the_monitor_of(hidden).await?;

    for (mut resources, event_types, is_cancelled) in [
        (vec![hidden, shop], &all[..1], false),
        (vec![hidden, mail], &all[..1], false),
        (vec![hidden, mail], &all[..1], true),
        (vec![mail], &all[..1], true),
    ] {
        let change = save(&resources, event_types, is_cancelled);
        let saved = picks.save(&change).await?;
        assert_eq!(saved.status, StatusCode::OK, "{change}: {}", saved.text()?);
        resources.sort();
        let kept = (resources, Some(json!(event_types)), is_cancelled);
        assert_eq!(picks.subscriptions().await?, [kept], "{change}");
    }

    // Once it is taken off, it is one that the page does not show.
    let again = picks.save(&save(&[hidden, mail], &all, true)).await?;
    let refused = (StatusCode::BAD_REQUEST, refusal(&hidden.to_string()), None);
    assert_eq!(told(&again)?, refused);
    Ok(())
}

#[tokio::test]
async fn a_resource_the_page_does_not_show_is_refused_in_the_words_the_team_gets() -> TestResult {
    let picks = ou_testkit::or_skip!(picks().await?);
    let page = &picks.page;
    let shop = picks.resource(page.id).await?;
    let archived = picks.resource(page.id).await?;
    picks.archive_the_monitor_of(archived).await?;
    let elsewhere = picks.resource(picks.another_page).await?;
    let picked = picks
        .save(&json!({ "statusPageResources": [shop] }))
        .await?;
    assert_eq!(picked.status, StatusCode::OK, "{}", picked.text()?);
    let before = picks.subscriptions().await?;
    assert_eq!(before.len(), 1);

    let sign_up = format!("/api/status-page/subscribe/{}", page.id);
    for resource in [
        elsewhere.to_string(),
        archived.to_string(),
        "the-shop".to_string(),
    ] {
        let refused = (StatusCode::BAD_REQUEST, refusal(&resource), None);
        let resources = json!([shop, resource]);
        let bo = json!({ "subscriberEmail": "bo@example.com", "statusPageResources": resources });
        let signed_up = send_json(&page.router, Method::POST, &sign_up, &[], &bo).await?;
        assert_eq!(told(&signed_up)?, refused);
        let changed = json!({ "statusPageResources": resources });
        assert_eq!(told(&picks.save(&changed).await?)?, refused);
    }
    assert_eq!(picks.subscriptions().await?, before);

    let table = find_table("StatusPageSubscriber").ok_or("no subscribers")?;
    let cy = json!({
        "projectId": page.project, "statusPageId": page.id, "subscriberEmail": "cy@example.com",
        "statusPageResources": [elsewhere],
    });
    let cy = cy.as_object().cloned().unwrap_or_default();
    let root = InteractionProps::root();
    let added = page.team.create(table, cy, &root, Vec::new()).await;
    let refused = DbError::BadData(refusal(&elsewhere.to_string()));
    assert_eq!(added.err(), Some(refused));
    Ok(())
}

/// Who hears of an event is found by the name of its type, so nobody subscribes to another one. A
/// name saved before may stay, for the page sends the whole subscription with every save, also when
/// a visitor leaves.
#[tokio::test]
async fn an_event_type_there_is_not_is_refused_and_one_saved_before_may_stay() -> TestResult {
    let picks = ou_testkit::or_skip!(picks().await?);
    let page = &picks.page;
    let words =
        "Event types must be a list of any of these: Incident, Announcement, Scheduled Event.";
    let refused = (StatusCode::BAD_REQUEST, words.to_string(), None);
    let all = json!(["Incident", "Announcement", "Scheduled Event"]);
    let saved = picks.save(&json!({ "statusPageEventTypes": all })).await?;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text()?);
    let before: [Subscription; 1] = [(Vec::new(), Some(all), false)];
    assert_eq!(picks.subscriptions().await?, before);

    let sign_up = format!("/api/status-page/subscribe/{}", page.id);
    for event_types in [
        json!(["Incidents"]),
        json!(["Incident", "Scheduled Maintenance"]),
        json!([5]),
        json!("Incident"),
    ] {
        let bo =
            json!({ "subscriberEmail": "bo@example.com", "statusPageEventTypes": event_types });
        let signed_up = send_json(&page.router, Method::POST, &sign_up, &[], &bo).await?;
        assert_eq!(told(&signed_up)?, refused, "a sign-up with {event_types}");
        let change = json!({ "isUnsubscribed": true, "statusPageEventTypes": event_types });
        let changed = picks.save(&change).await?;
        assert_eq!(told(&changed)?, refused, "a save with {event_types}");
    }
    assert_eq!(picks.subscriptions().await?, before);

    sqlx::query(r#"UPDATE "StatusPageSubscriber" SET "statusPageEventTypes" = '["Incidents"]'"#)
        .execute(&page.pool)
        .await?;
    let leave = json!({ "isUnsubscribed": true, "statusPageEventTypes": ["Incidents"] });
    let left = picks.save(&leave).await?;
    assert_eq!(left.status, StatusCode::OK, "{}", left.text()?);
    let cancelled: Subscription = (Vec::new(), Some(json!(["Incidents"])), true);
    assert_eq!(picks.subscriptions().await?, [cancelled]);
    Ok(())
}

/// The page saves what a visitor follows. The address and the language that the team saves in the
/// same moment stay as they are, and what the page does not name does too (#19599).
#[tokio::test]
async fn a_save_leaves_what_else_is_saved_about_the_subscription_in_the_same_moment() -> TestResult
{
    let picks = ou_testkit::or_skip!(picks().await?);
    let pool = &picks.page.pool;
    let shop = picks.resource(picks.page.id).await?;
    let first = json!({ "statusPageResources": [shop], "statusPageEventTypes": ["Incident"] });
    let saved = picks.save(&first).await?;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text()?);

    let mut team = pool.begin().await?;
    sqlx::query(
        r#"UPDATE "StatusPageSubscriber"
           SET "subscriberEmail" = 'ann@example.org', "language" = 'de'"#,
    )
    .execute(&mut *team)
    .await?;
    let team_is_done = async {
        until_one_waits(pool).await?;
        TestResult::Ok(team.commit().await?)
    };
    let everything = json!({ "isSubscribedToAllResources": true, "statusPageResources": [] });
    let (saved, ()) = tokio::try_join!(picks.save(&everything), team_is_done)?;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text()?);

    let kept: (String, Option<String>, bool) = sqlx::query_as(
        r#"SELECT "subscriberEmail", "language", "isSubscribedToAllResources"
           FROM "StatusPageSubscriber""#,
    )
    .fetch_one(pool)
    .await?;
    let team_saved = ("ann@example.org".to_string(), Some("de".to_string()), true);
    assert_eq!(kept, team_saved);
    let followed: Subscription = (Vec::new(), Some(json!(["Incident"])), false);
    assert_eq!(picks.subscriptions().await?, [followed]);
    Ok(())
}
