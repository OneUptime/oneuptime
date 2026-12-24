//! Pages to phones while Expo takes no more pushes for a moment (#17528): each is sent again, holds
//! up nobody else's, and says so when it could not be sent.

use crate::on_call_world::{
    Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, FAY, PROJECT,
};
use axum::extract::State;
use axum::http::StatusCode;
use axum::{Json, Router};
use ou_notifications::messaging_push::ExpoPushClient;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

/// The phone whose push Expo waits for before it takes another.
const FAYS: &str = "ExponentPushToken[fay]";

/// Expo's push service, which is busy: it takes a push the third time it is asked at the earliest,
/// and none before it has been given Fay's.
#[derive(Debug, Default)]
struct BusyExpo {
    /// The phones it was given a push for, taken or not.
    asked: Mutex<Vec<String>>,
}

impl BusyExpo {
    /// How often it was given a push for `phone`.
    fn asked_for(&self, phone: &str) -> usize {
        self.asked
            .lock()
            .iter()
            .filter(|asked| *asked == phone)
            .count()
    }

    async fn start(self: &Arc<Self>) -> TestResult<ExpoPushClient> {
        let app = Router::new()
            .fallback(take_push)
            .with_state(Arc::clone(self));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        let receipts = format!("{base}/receipts");
        Ok(ExpoPushClient::new(format!("{base}/send"), receipts, None))
    }
}

async fn take_push(
    State(expo): State<Arc<BusyExpo>>,
    Json(pushes): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let phone = pushes[0]["to"].as_str().unwrap_or_default();
    expo.asked.lock().push(phone.to_string());
    let is_taken = phone == FAYS || (expo.asked_for(phone) > 2 && expo.asked_for(FAYS) > 0);
    if is_taken {
        let ticket = json!({ "data": [{ "status": "ok", "id": "ticket" }] });
        return (StatusCode::OK, Json(ticket));
    }
    let busy =
        json!({ "errors": [{ "code": "TOO_MANY_REQUESTS", "message": "Try again later." }] });
    (StatusCode::TOO_MANY_REQUESTS, Json(busy))
}

/// Has each person paged on a phone too, and answers the phones.
async fn phones(world: &OnCallWorld, people: &[(Uuid, &str)]) -> TestResult<Vec<String>> {
    let mut phones = Vec::new();
    for (person, name) in people {
        let phone = format!("ExponentPushToken[{name}]");
        sqlx::query(
            r#"WITH phone AS (
                   INSERT INTO "UserPush" ("version", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
                   VALUES (1, $1, $2, $3, 'iOS', 'Phone', true) RETURNING "_id"
               )
               INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "userPushId", "notifyAfterMinutes", "isOptOut")
               SELECT 1, $1, $2, 'When incident on-call policy is executed', $4, "_id", 0, false FROM phone"#,
        )
        .bind(PROJECT)
        .bind(person)
        .bind(&phone)
        .bind(Kind::Incident.severity(Severity::Critical))
        .execute(&world.pool)
        .await?;
        phones.push(phone);
    }
    Ok(phones)
}

/// What the log of the page to `phone` says: its status and why.
async fn page_to(world: &OnCallWorld, phone: &str) -> TestResult<(String, String)> {
    Ok(sqlx::query_as(
        r#"SELECT page."status", COALESCE(page."statusMessage", '')
           FROM "UserOnCallLogTimeline" page
           JOIN "UserPush" phone ON phone."_id" = page."userPushId"
           WHERE phone."deviceToken" = $1"#,
    )
    .bind(phone)
    .fetch_one(&world.pool)
    .await?)
}

#[tokio::test]
async fn a_page_to_a_phone_waits_while_expo_is_busy_and_holds_up_nobody_else() -> TestResult {
    let expo = Arc::new(BusyExpo::default());
    let world = ou_testkit::or_skip!(OnCallWorld::with_phones(expo.start().await?).await?);
    // More people than notifications may use the database at the same time.
    let people = [
        (ADA, "ada"),
        (BOB, "bob"),
        (CAT, "cat"),
        (DAN, "dan"),
        (FAY, "fay"),
    ];
    let phones = phones(&world, &people).await?;
    let policy = world
        .policy("Checkout", &[(&people.map(|(person, _)| person), 60)])
        .await?;
    world
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    world.settle().await;
    for phone in &phones {
        let page = page_to(&world, phone).await?;
        let is_sent = page.0 == "Sent" && page.1.starts_with("Push notification sent");
        assert!(is_sent, "{phone}: {page:?}");
        assert_eq!(
            expo.asked_for(phone),
            if phone == FAYS { 1 } else { 3 },
            "{phone}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_page_says_that_expo_was_too_busy_for_it() -> TestResult {
    let expo = Arc::new(BusyExpo::default());
    let client = expo.start().await?;
    let client = client.with_first_wait(Duration::from_millis(1));
    let world = ou_testkit::or_skip!(OnCallWorld::with_phones(client).await?);
    // Nobody pages Fay, so this is taken never.
    let phones = phones(&world, &[(ADA, "ada")]).await?;
    let policy = world.policy("Checkout", &[(&[ADA], 60)]).await?;
    world
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    world.settle().await;
    // It is not given up: a later minute sends it again.
    let (status, why) = page_to(&world, &phones[0]).await?;
    assert_eq!(status, "Sending");
    assert!(
        why.contains("Last try: Expo was too busy to take the push: "),
        "{why}"
    );
    assert_eq!(expo.asked_for(&phones[0]), 3);
    Ok(())
}
