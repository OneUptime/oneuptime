//! What a project's plan and its channels let be added to it: a project is served while a failed
//! payment is tried again and not once its subscription has ended, creates sent together do not
//! pass the Free plan's limits, and a phone number is a subscriber only of a project that sends
//! SMS (Node's `ProjectService.getCurrentPlan`, `ProjectCountLimit` and
//! `StatusPageSubscriberService`).

use crate::support::{refusal, TestResult, World};
use ou_db_pg::{DbError, InteractionProps, PlanType};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

const PAGE: &str = "StatusPage";
const SUBSCRIBER: &str = "StatusPageSubscriber";
const SUBSCRIPTIONS: [&str; 2] = [
    "paymentProviderSubscriptionStatus",
    "paymentProviderMeteredSubscriptionStatus",
];

/// A project on a server that bills its projects.
async fn billed() -> TestResult<Option<World>> {
    World::with(|deps| deps.with_billing_enabled(true)).await
}

async fn set_project(world: &World, column: &str, value: Value) -> TestResult {
    let root = InteractionProps::root_no_hooks();
    let data = Value::Object([(column.to_string(), value)].into_iter().collect());
    world
        .update("Project", &[world.project], data, &root)
        .await?;
    Ok(())
}

fn page(world: &World) -> Value {
    let name = format!("Status {}", Uuid::new_v4());
    json!({"projectId": world.project, "name": name, "slug": name})
}

fn subscriber(world: &World, page: Uuid) -> Value {
    let email = format!("{}@example.com", Uuid::new_v4().simple());
    json!({"projectId": world.project, "statusPageId": page, "subscriberEmail": email})
}

#[tokio::test]
async fn a_project_is_served_while_a_failed_payment_is_tried_again() -> TestResult {
    let world = ou_testkit::or_skip!(billed().await?);
    for subscription in SUBSCRIPTIONS {
        for status in ["past_due", "trialing", "active"] {
            set_project(&world, subscription, json!(status)).await?;
            for props in [world.as_owner(), InteractionProps::root()] {
                let page = world.create(PAGE, page(&world), &props).await?;
                let subscriber = subscriber(&world, page);
                world.create(SUBSCRIBER, subscriber, &props).await?;
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_project_whose_subscription_ended_is_told_so_about_what_it_adds() -> TestResult {
    let world = ou_testkit::or_skip!(billed().await?);
    let standing = world.insert(PAGE, page(&world)).await?;
    for subscription in SUBSCRIPTIONS {
        for status in [
            "unpaid",
            "canceled",
            "expired",
            "paused",
            "incomplete",
            "incomplete_expired",
        ] {
            set_project(&world, subscription, json!(status)).await?;
            for props in [world.as_owner(), InteractionProps::root()] {
                assert_eq!(
                    refusal(world.create(PAGE, page(&world), &props).await),
                    "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more status pages.",
                    "{subscription} {status}"
                );
                let subscriber = subscriber(&world, standing);
                assert_eq!(
                    refusal(world.create(SUBSCRIBER, subscriber, &props).await),
                    "Your subscription is unpaid. Please update your payment method and to add subscribers.",
                    "{subscription} {status}"
                );
            }
        }
        set_project(&world, subscription, Value::Null).await?;
    }
    Ok(())
}

/// Twenty creates sent at the same moment: how many of them were taken, when each of the others
/// was refused as `refused`.
async fn taken_of_twenty(
    world: &Arc<World>,
    table: &'static str,
    props: &InteractionProps,
    row: impl Fn(&World) -> Value,
    refused: &str,
) -> TestResult<usize> {
    let mut sent = JoinSet::new();
    for _ in 0..20 {
        let (world, props, row) = (Arc::clone(world), props.clone(), row(world));
        sent.spawn(async move { world.create(table, row, &props).await });
    }
    let mut taken = 0;
    while let Some(answer) = sent.join_next().await {
        match answer? {
            Ok(_) => taken += 1,
            Err(DbError::BadData(sentence)) => assert_eq!(sentence, refused),
            Err(other) => return Err(other.into()),
        }
    }
    Ok(taken)
}

#[tokio::test]
async fn creates_sent_together_do_not_pass_the_free_plans_limits() -> TestResult {
    let world = Arc::new(ou_testkit::or_skip!(billed().await?));
    set_project(&world, "planName", json!("Free")).await?;
    let mut owner = world.as_owner();
    owner.current_plan = Some(PlanType::Free);

    let taken = taken_of_twenty(&world, PAGE, &owner, page, "You have reached the maximum allowed status page limit for the free plan. Please upgrade your plan to add more status pages.").await?;
    assert_eq!(taken, 1);
    let dashboard = |world: &World| json!({"projectId": world.project, "name": Uuid::new_v4()});
    let taken = taken_of_twenty(
        &world,
        "Dashboard",
        &owner,
        dashboard,
        "Free plan can only have 1 dashboard. Please upgrade your plan.",
    )
    .await?;
    assert_eq!(taken, 1);

    let page: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "StatusPage""#)
        .fetch_one(&world.pool)
        .await?;
    for _ in 0..95 {
        world.insert(SUBSCRIBER, subscriber(&world, page)).await?;
    }
    let taken = taken_of_twenty(&world, SUBSCRIBER, &owner, |world| subscriber(world, page), "You have reached the maximum allowed subscriber limit for the free plan. Please upgrade your plan to add more subscribers.").await?;
    assert_eq!(taken, 5);

    // Another project has room of its own, and a plan that is paid for has no such limits.
    let other = world.add_project("Bravo").await?;
    let root = InteractionProps::root();
    let page = json!({"projectId": other, "name": "Bravo", "slug": "bravo"});
    world.create(PAGE, page, &root).await?;
    set_project(&world, "planName", json!("Growth")).await?;
    let owner = world.as_owner();
    let taken = taken_of_twenty(&world, PAGE, &owner, self::page, "").await?;
    assert_eq!(taken, 20);
    Ok(())
}

#[tokio::test]
async fn a_phone_number_is_a_subscriber_only_of_a_project_that_sends_sms() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let page = world.insert(PAGE, page(&world)).await?;
    for (who, number, props) in [
        ("a person", "+14155550109", world.as_owner()),
        ("an API key", "+14155550110", world.as_api_key()),
    ] {
        let phone = json!({"statusPageId": page, "subscriberPhone": number});
        set_project(&world, "enableSmsNotifications", json!(false)).await?;
        assert_eq!(
            refusal(world.create(SUBSCRIBER, phone.clone(), &props).await),
            "SMS is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.",
            "{who}"
        );
        // An email address is reached all the same.
        world
            .create(SUBSCRIBER, subscriber(&world, page), &props)
            .await?;

        set_project(&world, "enableSmsNotifications", json!(true)).await?;
        let added = world.create(SUBSCRIBER, phone, &props).await?;
        let added = world.row(SUBSCRIBER, added).await?;
        assert_eq!(added["subscriberPhone"], number, "{who}");
    }
    let phones: i64 =
        sqlx::query_scalar(r#"SELECT count("subscriberPhone") FROM "StatusPageSubscriber""#)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(phones, 2);
    Ok(())
}
