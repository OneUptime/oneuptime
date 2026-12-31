//! What is on the screen of somebody who is paged in a browser. It shows a push in the place of the
//! last one with the same tag, so a page takes only the place of an earlier page about the same
//! record (#20915).

use crate::incidents_rules_maintenance_pg::run_domain_job;
use crate::on_call_world::{
    run_sql, signed_in, Kind, OnCallWorld, Severity, State as RecordState, TestResult, ADA, BOB,
    PROJECT, SECRET,
};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Router;
use ou_config::EnvSource;
use ou_db_pg::InteractionProps;
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets,
};
use ou_notifications::messaging_push::UnifiedPushDeviceKeys;
use ou_workers::user_notifications::{EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_STATE_CHANGED};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// What the push service was handed, encrypted for the device.
type Pushed = Arc<Mutex<Vec<Bytes>>>;

async fn keep(State(pushed): State<Pushed>, body: Bytes) -> StatusCode {
    pushed.lock().push(body);
    StatusCode::CREATED
}

/// A browser, or a phone with a push app, and the push service that takes what is sent to it.
struct Device {
    keys: UnifiedPushDeviceKeys,
    pushed: Pushed,
}

impl Device {
    /// One of `person`'s, who is paged there at once about every kind of record.
    async fn of(world: &OnCallWorld, person: Uuid, device_type: &str) -> TestResult<Self> {
        let pushed = Pushed::default();
        let app = Router::new().fallback(keep).with_state(Arc::clone(&pushed));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        let keys = UnifiedPushDeviceKeys::generate()?;
        let subscription = json!({
            "endpoint": format!("http://{address}/push"),
            "keys": { "p256dh": keys.p256dh, "auth": keys.auth },
        });
        let device: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "UserPush" ("version", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
               VALUES (1, $1, $2, $3, $4, 'Device', TRUE) RETURNING "_id""#,
        )
        .bind(PROJECT)
        .bind(person)
        .bind(subscription.to_string())
        .bind(device_type)
        .fetch_one(&world.pool)
        .await?;
        for kind in Kind::ALL {
            let rule = format!(
                r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "{}", "userPushId", "notifyAfterMinutes", "isOptOut")
                   VALUES (1, '{PROJECT}', '{person}', '{}', '{}', '{device}', 0, FALSE);"#,
                kind.severity_column(),
                kind.rule_type(),
                kind.severity(Severity::Critical),
            );
            run_sql(&world.pool, rule).await?;
        }
        Ok(Self { keys, pushed })
    }

    fn how_many_pushes(&self) -> usize {
        self.pushed.lock().len()
    }

    /// The pushes that the screen shows by now, in the order they came.
    fn screen(&self) -> TestResult<Vec<Value>> {
        let mut shown: Vec<Value> = Vec::new();
        for push in self.pushed.lock().iter() {
            let push: Value = serde_json::from_slice(&self.keys.decrypt_rfc8291_aes128gcm(push)?)?;
            shown.retain(|earlier| earlier["tag"] != push["tag"]);
            shown.push(push);
        }
        Ok(shown)
    }

    /// The records that the pages on the screen are about, sorted.
    fn paged_about(&self) -> TestResult<Vec<String>> {
        let mut records = Vec::new();
        for push in self.screen()? {
            // An owner's notice has no link that acknowledges.
            if push["data"]["acknowledgeUrl"].is_string() {
                assert_eq!(push["requireInteraction"], true, "{push}");
                let record = push["data"]["entityId"].as_str().ok_or("no record")?;
                records.push(record.to_string());
            }
        }
        records.sort();
        Ok(records)
    }
}

/// Two incidents, two alerts and two of each kind of episode at once. The next level of the policy
/// pages Ada again about each of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pages_of_two_records_are_both_on_the_screen() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::with_browsers_anywhere().await?);
    let browser = Device::of(&world, ADA, "Web").await?;
    let ladder: [(&[Uuid], i64); 2] = [(&[ADA], 5), (&[ADA], 5)];
    let policy = world.policy("Checkout", &ladder).await?;
    let mut records = Vec::new();
    for kind in [Kind::ALL, Kind::ALL].concat() {
        let record = world.open(kind, Severity::Critical, &[policy]).await?;
        world.wait_for_people(kind, record, 1).await?;
        records.push(record.to_string());
    }
    world.settle().await;
    records.sort();
    assert_eq!(browser.how_many_pushes(), records.len());
    assert_eq!(browser.paged_about()?, records);

    world.run_job(6).await?;
    world.settle().await;
    assert_eq!(browser.how_many_pushes(), 2 * records.len());
    assert_eq!(browser.paged_about()?, records);
    Ok(())
}

/// Ada is paged about one incident, and told as an owner that another was created and that the
/// first was acknowledged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_owner_is_told_takes_away_no_page() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::with_browsers_anywhere().await?);
    let browser = Device::of(&world, ADA, "Web").await?;
    let policy = world.policy("Checkout", &[(&[ADA], 60)]).await?;
    let kind = Kind::Incident;
    let paged = world.open(kind, Severity::Critical, &[policy]).await?;
    world.wait_for_people(kind, paged, 1).await?;
    let owned = world.open(kind, Severity::Critical, &[]).await?;
    world.settle().await;
    assert_eq!(browser.paged_about()?, [paged.to_string()]);

    let mut sql = String::new();
    for incident in [paged, owned] {
        sql.push_str(&format!(
            r#"INSERT INTO "IncidentOwnerUser" ("version", "projectId", "incidentId", "userId")
               VALUES (1, '{PROJECT}', '{incident}', '{ADA}');
               UPDATE "Incident" SET "createdAt" = now() - interval '2 minutes' WHERE "_id" = '{incident}';"#
        ));
    }
    for event in [EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_STATE_CHANGED] {
        sql.push_str(&format!(
            r#"INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail", "alertByPush")
               VALUES (1, '{PROJECT}', '{ADA}', '{event}', FALSE, TRUE);"#
        ));
    }
    run_sql(&world.pool, sql).await?;
    let workers = world.workers().with_browsers_anywhere();
    let workers = workers.with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
        // The pages' key pair is kept under it.
        ("ENCRYPTION_SECRET", SECRET),
    ]));
    run_domain_job(&workers, "IncidentOwner:SendCreatedResourceEmail").await?;
    world
        .move_to(kind, paged, RecordState::Acknowledged, &signed_in(BOB))
        .await?;
    run_domain_job(&workers, "IncidentOwner:SendStateChangeEmail").await?;

    assert_eq!(browser.paged_about()?, [paged.to_string()]);
    let shown: Vec<(Value, Value)> = browser
        .screen()?
        .into_iter()
        .map(|push| {
            (
                push["data"]["type"].clone(),
                push["data"]["entityId"].clone(),
            )
        })
        .collect();
    for (what, incident) in [
        ("incident-created", owned),
        ("incident-state-changed", paged),
    ] {
        let told = (json!(what), json!(incident));
        assert!(shown.contains(&told), "{told:?} in {shown:?}");
    }
    Ok(())
}

/// Ada is kept informed of an incident as an observer, and its policy pages her later on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_observer_is_told_takes_no_place_of_a_page_to_answer() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::with_browsers_anywhere().await?);
    let browser = Device::of(&world, ADA, "Web").await?;
    let kind = Kind::Incident;
    let incident = world.open(kind, Severity::Critical, &[]).await?;
    let page = DirectPageRequest {
        project_id: PROJECT.to_string(),
        about: DirectPageAbout::Incident {
            id: incident.to_string(),
        },
        title: "Checkout down".to_string(),
        targets: DirectPageTargets {
            user_ids: vec![ADA.to_string()],
            ..DirectPageTargets::default()
        },
        asked: DirectPageAsk::default(),
        workflow: None,
        is_observer_page: true,
    };
    world.engine().start_direct_page(page).await?;
    world.settle().await;
    let policy = world.policy("Checkout", &[(&[ADA], 60)]).await?;
    world
        .start_policy(kind, incident, policy, &InteractionProps::root())
        .await?;
    world.levels_paged().await?;
    world.settle().await;

    let shown = browser.screen()?.into_iter();
    let as_an_observer: Vec<bool> = shown
        .map(|push| push["data"]["isObserverPage"] == "true")
        .collect();
    assert_eq!(as_an_observer, [true, false]);
    Ok(())
}

/// The webhooks of this server may go to private networks. A page to a browser still goes only
/// where the browsers' makers run their push services; the push server of a phone with a push app
/// may be anywhere (#22237).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_goes_to_no_browser_at_an_address_of_its_own() -> TestResult {
    let world = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let browser = Device::of(&world, ADA, "Web").await?;
    let phone = Device::of(&world, ADA, "UnifiedPush").await?;
    let policy = world.policy("Checkout", &[(&[ADA], 60)]).await?;
    let kind = Kind::Incident;
    let incident = world.open(kind, Severity::Critical, &[policy]).await?;
    world.wait_for_people(kind, incident, 1).await?;
    world.settle().await;

    assert_eq!(browser.how_many_pushes(), 0);
    assert_eq!(phone.how_many_pushes(), 1);
    // The log of the page says why.
    let said: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT page."status", page."statusMessage"
           FROM "UserOnCallLogTimeline" page
           JOIN "UserPush" device ON device."_id" = page."userPushId"
           WHERE device."deviceType" = 'Web'"#,
    )
    .fetch_all(&world.pool)
    .await?;
    let [(status, why)] = said.as_slice() else {
        return Err(format!("one line about the browser: {said:?}").into());
    };
    assert_eq!(status, "Error", "{why}");
    assert!(
        why.contains("is not on an allowed browser push service host"),
        "{why}"
    );
    Ok(())
}
