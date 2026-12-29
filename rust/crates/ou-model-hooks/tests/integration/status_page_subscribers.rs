//! The subscribers a team adds to a status page (`StatusPageSubscriberHooks`, Node's
//! `StatusPageSubscriberService`): each is marked as the team's, whoever adds it, so the team
//! hears when it leaves, and its webhook may be where the team's own webhooks may.

use crate::support::{refusal, TestResult, World};
use async_trait::async_trait;
use ou_db_pg::{InteractionProps, UserType};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::WebhookAddresses;
use ou_sandbox::{DnsLookup, SandboxError};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

const SUBSCRIBER: &str = "StatusPageSubscriber";
const SETTINGS: &str = " Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";

/// A network in which `hooks.example.com` is public and `hooks.corp.example` is not.
#[derive(Debug)]
struct Names;

#[async_trait]
impl DnsLookup for Names {
    async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        match host {
            "hooks.example.com" => Ok(vec![IpAddr::from([93, 184, 216, 34])]),
            "hooks.corp.example" => Ok(vec![IpAddr::from([10, 20, 30, 40])]),
            _ => Err(SandboxError::HttpError("no such host".to_string())),
        }
    }
}

/// A server whose administrator lets webhooks reach what is given.
async fn server(allow_private_networks: bool, allowlist: &[&str]) -> TestResult<Option<World>> {
    let policy = SsrfPolicy {
        allow_private_networks,
        allowlist: allowlist
            .iter()
            .filter_map(|entry| AllowlistEntry::parse(entry))
            .collect(),
        ..SsrfPolicy::default()
    };
    World::with(|deps| {
        deps.with_webhook_addresses(WebhookAddresses::new(policy).with_dns(Arc::new(Names)))
    })
    .await
}

async fn status_page(world: &World) -> TestResult<Uuid> {
    let name = format!("Status {}", Uuid::new_v4());
    let page = json!({"name": name, "slug": name, "isPublicStatusPage": true});
    world.insert("StatusPage", page).await
}

/// A step of a workflow of the project.
fn as_workflow(world: &World) -> InteractionProps {
    let mut props = world.as_api_key();
    props.user_type = UserType::Workflow;
    props.api_key_id = None;
    props.workflow_id = Some(Uuid::new_v4().to_string());
    props
}

#[tokio::test]
async fn a_subscriber_the_team_adds_is_marked_as_the_teams_whoever_adds_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let page = status_page(&world).await?;
    let person = world.add_member("bo").await?;
    let team = [
        ("ada", world.as_owner()),
        ("bo", world.as_person(person, "StatusPageAdmin")),
        ("key", world.as_api_key()),
        ("workflow", as_workflow(&world)),
    ];
    for (who, props) in team {
        let mut subscriber =
            json!({"statusPageId": page, "subscriberEmail": format!("{who}@example.com")});
        let added = world.create(SUBSCRIBER, subscriber.clone(), &props).await?;
        // What a request says of it is left out.
        subscriber["subscriberEmail"] = json!(format!("{who}-too@example.com"));
        subscriber["isAddedByTeam"] = json!(false);
        let added_too = world.create(SUBSCRIBER, subscriber, &props).await?;
        assert_eq!(
            world
                .stored(SUBSCRIBER, "isAddedByTeam", &[added, added_too])
                .await?,
            [json!(true), json!(true)],
            "added by {who}"
        );
    }

    // Nobody adds one here without signing in: a visitor signs up on the status page itself.
    let visitor = InteractionProps {
        tenant_id: Some(world.project.to_string()),
        ..InteractionProps::default()
    };
    let subscriber = json!({"statusPageId": page, "subscriberEmail": "visitor@example.com"});
    let refused = refusal(world.create(SUBSCRIBER, subscriber, &visitor).await);
    assert!(
        refused.starts_with("User is not allowed to create on statusPageId column"),
        "{refused}"
    );
    Ok(())
}

/// What a team's subscriber at `webhook` is refused with: `made` as it is added, `changed` as
/// one the team added before is given it. Empty where it is not refused.
async fn refusals(world: &World, page: Uuid, webhook: &str) -> TestResult<[String; 2]> {
    let owner = world.as_owner();
    let before = json!({
        "statusPageId": page,
        "subscriberWebhook": format!("https://hooks.example.com/{}", Uuid::new_v4()),
    });
    let earlier = world.create(SUBSCRIBER, before, &owner).await?;
    let change = json!({"subscriberWebhook": webhook});
    let changed = world.update(SUBSCRIBER, &[earlier], change, &owner).await;
    // Changed back, as a page takes each webhook once.
    let away = json!({"subscriberWebhook": format!("https://hooks.example.com/{earlier}")});
    world.update(SUBSCRIBER, &[earlier], away, &owner).await?;
    let new = json!({"statusPageId": page, "subscriberWebhook": webhook});
    let made = world.create(SUBSCRIBER, new, &owner).await;
    let sentence = |refused: Option<String>| refused.unwrap_or_default();
    Ok([
        sentence(made.is_err().then(|| refusal(made))),
        sentence(changed.is_err().then(|| refusal(changed))),
    ])
}

#[tokio::test]
async fn a_teams_subscriber_may_have_a_webhook_where_the_administrator_allows_the_teams_webhooks(
) -> TestResult {
    let closed = ou_testkit::or_skip!(server(false, &[]).await?);
    let open = ou_testkit::or_skip!(server(true, &[]).await?);
    let one_host = ou_testkit::or_skip!(server(false, &["hooks.corp.example"]).await?);
    let none = String::new();
    let points =
        format!("Webhook URL points to a private network address and is not allowed.{SETTINGS}");
    let resolves =
        format!("Webhook URL resolves to a private network address and is not allowed.{SETTINGS}");
    let forbidden =
        "Webhook URL points to a private, loopback, or link-local address and is not allowed."
            .to_string();
    for (webhook, [where_closed, where_open, where_listed]) in [
        ("https://hooks.example.com/hook", [&none, &none, &none]),
        ("http://10.0.0.5:8080/hook", [&points, &none, &points]),
        ("http://hooks.corp.example/hook", [&resolves, &none, &none]),
        (
            "http://169.254.169.254/latest/meta-data/",
            [&forbidden, &forbidden, &forbidden],
        ),
    ] {
        for (server, expected) in [
            (&closed, where_closed),
            (&open, where_open),
            (&one_host, where_listed),
        ] {
            let page = status_page(server).await?;
            assert_eq!(
                refusals(server, page, webhook).await?,
                [expected.clone(), expected.clone()],
                "{webhook}"
            );
        }
    }
    Ok(())
}

/// Somebody who signed up on the status page wrote their webhook themselves, and each message
/// reads from the subscriber where it may go: a teammate's change cannot send one inside.
#[tokio::test]
async fn a_signed_up_subscribers_webhook_stays_public_whoever_changes_it() -> TestResult {
    let world = ou_testkit::or_skip!(server(true, &[]).await?);
    let page = status_page(&world).await?;
    let owner = world.as_owner();
    let subscriber = |webhook: &str| json!({"statusPageId": page, "subscriberWebhook": webhook});
    let visitor = subscriber("https://hooks.example.com/visitor");
    let signed_up = world.insert(SUBSCRIBER, visitor).await?;
    let the_teams = subscriber("http://10.0.0.4/hook");
    let the_teams = world.create(SUBSCRIBER, the_teams, &owner).await?;
    let both = [the_teams, signed_up];
    let before = world.stored(SUBSCRIBER, "subscriberWebhook", &both).await?;
    let inside = json!({"subscriberWebhook": "http://10.0.0.5/hook"});
    let refused = "Webhook URL points to a private network address and is not allowed. This subscriber signed up on the status page, so its webhook must be on the public internet.";

    // Alone, and with a subscriber who may have it.
    for ids in [&both[1..], &both] {
        let change = world.update(SUBSCRIBER, ids, inside.clone(), &owner);
        assert_eq!(refusal(change.await), refused);
    }
    let after = world.stored(SUBSCRIBER, "subscriberWebhook", &both).await?;
    assert_eq!(after, before);

    let elsewhere = json!({"subscriberWebhook": "https://hooks.example.com/elsewhere"});
    let changed = world
        .update(SUBSCRIBER, &both[1..], elsewhere, &owner)
        .await?;
    assert_eq!(changed, 1);
    Ok(())
}

/// A subscriber hears of the event types it lists, so it lists only those there are, whoever saves
/// it. What it lists already may be sent back: the Dashboard sends every field with each save.
#[tokio::test]
async fn a_subscriber_lists_only_the_event_types_there_are_whoever_saves_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let page = status_page(&world).await?;
    let subscriber = |event_types: &Value| {
        json!({
            "statusPageId": page,
            "subscriberEmail": format!("{}@example.com", Uuid::new_v4().simple()),
            "isSubscribedToAllEventTypes": false,
            "statusPageEventTypes": event_types,
        })
    };
    let listing = |event_types: &Value| json!({ "statusPageEventTypes": event_types });
    let refused =
        "Event types must be a list of any of these: Incident, Announcement, Scheduled Event.";
    let all = json!(["Incident", "Announcement", "Scheduled Event"]);
    let wrong = [
        json!(["Incidents"]),
        json!(["Incident", 5]),
        json!("Incident"),
    ];
    let owner = world.as_owner();
    for (who, props) in [
        ("a person", &owner),
        ("an API key", &world.as_api_key()),
        ("a workflow", &as_workflow(&world)),
    ] {
        let added = world.create(SUBSCRIBER, subscriber(&all), props).await?;
        for wrong in &wrong {
            let made = world.create(SUBSCRIBER, subscriber(wrong), props).await;
            assert_eq!(refusal(made), refused, "{who} adds one with {wrong}");
            let changed = world
                .update(SUBSCRIBER, &[added], listing(wrong), props)
                .await;
            assert_eq!(refusal(changed), refused, "{who} gives one {wrong}");
        }
        let kept = world
            .stored(SUBSCRIBER, "statusPageEventTypes", &[added])
            .await?;
        assert_eq!(kept, std::slice::from_ref(&all), "added by {who}");
    }

    let before = world.insert(SUBSCRIBER, subscriber(&wrong[0])).await?;
    let another = world.insert(SUBSCRIBER, subscriber(&all)).await?;
    for (subscribers, change, is_taken) in [
        (&[before][..], json!({ "language": "de" }), true),
        (
            &[before],
            json!({ "language": "fr", "statusPageEventTypes": ["Incidents"] }),
            true,
        ),
        (&[before], listing(&json!(["Incidents", "Incident"])), true),
        (&[before], listing(&json!(["Incidents", "Alerts"])), false),
        (&[before, another], listing(&json!(["Incidents"])), false),
        // Once it is taken off, it is one there is not.
        (&[before], listing(&json!(["Incident"])), true),
        (&[before], listing(&json!(["Incidents"])), false),
    ] {
        let said = change.to_string();
        let changed = world.update(SUBSCRIBER, subscribers, change, &owner).await;
        if is_taken {
            assert_eq!(changed?, 1, "{said}");
        } else {
            assert_eq!(refusal(changed), refused, "{said}");
        }
    }
    Ok(())
}

/// Whoever adds a subscriber may say whether they get the page's reports. One who does not say
/// leaves it to the page, whose word is for new subscribers alone (#12474).
#[tokio::test]
async fn a_new_subscriber_gets_reports_as_whoever_adds_them_says_or_else_as_the_page_does(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let page = status_page(&world).await?;
    let owner = world.as_owner();
    let mut before = Vec::new();
    // A page that never said otherwise gives them to all.
    for (new_ones_get_them, change) in [(true, None), (false, Some(false)), (true, Some(true))] {
        if let Some(change) = change {
            let change = json!({ "sendReportsToNewSubscribers": change });
            world.update("StatusPage", &[page], change, &owner).await?;
        }
        for (who, props) in [
            ("a person", &owner),
            ("an API key", &world.as_api_key()),
            ("a workflow", &as_workflow(&world)),
        ] {
            for (said, gets_them) in [
                (None, new_ones_get_them),
                (Some(Value::Null), new_ones_get_them),
                (Some(json!(true)), true),
                (Some(json!(false)), false),
            ] {
                let mut subscriber = json!({
                    "statusPageId": page,
                    "subscriberEmail": format!("{}@example.com", Uuid::new_v4().simple()),
                });
                if let Some(said) = &said {
                    subscriber["isSubscribedToReports"] = said.clone();
                }
                let added = world.create(SUBSCRIBER, subscriber, props).await?;
                let stored = world
                    .stored(SUBSCRIBER, "isSubscribedToReports", &[added])
                    .await?;
                assert_eq!(
                    stored,
                    [json!(gets_them)],
                    "{who} says {said:?}, the page {new_ones_get_them}"
                );
                before.push((added, json!(gets_them)));
            }
        }
    }

    // What the page says of new ones changed twice since the first of them: they kept theirs.
    let (ids, expected): (Vec<Uuid>, Vec<Value>) = before.into_iter().unzip();
    let kept = world
        .stored(SUBSCRIBER, "isSubscribedToReports", &ids)
        .await?;
    assert_eq!(kept, expected);

    // The team changes it for one of them, and changing something else leaves it.
    let one = [ids[0]];
    for (change, gets_them) in [
        (json!({ "isSubscribedToReports": false }), false),
        (json!({ "language": "de" }), false),
        (json!({ "statusPageEventTypes": ["Incident"] }), false),
        (json!({ "isSubscribedToReports": true }), true),
    ] {
        let said = change.to_string();
        world.update(SUBSCRIBER, &one, change, &owner).await?;
        let stored = world
            .stored(SUBSCRIBER, "isSubscribedToReports", &one)
            .await?;
        assert_eq!(stored, [json!(gets_them)], "{said}");
    }
    Ok(())
}

/// The migration that marks those a team added before: whoever has a creator, or was made by
/// anything but OneUptime itself, under this server's names and Node's.
#[tokio::test]
async fn the_migration_marks_the_subscribers_a_team_added_before() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let page = status_page(&world).await?;
    let mut subscribers = Vec::new();
    for (number, (creator, made_by, is_the_teams)) in [
        (Some(world.owner), Some("User"), true),
        (Some(world.owner), None, true),
        (None, Some("APIKey"), true),
        (None, Some("ApiKey"), true),
        (None, Some("Workflow"), true),
        // Whoever signed up on the status page, on this server and on Node before.
        (None, Some("System"), false),
        (None, None, false),
    ]
    .into_iter()
    .enumerate()
    {
        let email = format!("reader-{number}@example.com");
        let row = json!({"statusPageId": page, "subscriberEmail": email});
        let id = world.insert(SUBSCRIBER, row).await?;
        sqlx::query(
            r#"UPDATE "StatusPageSubscriber" SET "createdByUserId" = $2, "createdByActorType" = $3
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(creator)
        .bind(made_by)
        .execute(&world.pool)
        .await?;
        subscribers.push((id, Value::Bool(is_the_teams)));
    }
    let (ids, expected): (Vec<Uuid>, Vec<Value>) = subscribers.into_iter().unzip();
    let migration = include_str!(
        "../../../ou-db-pg/migrations/1809356948000-MarkStatusPageSubscribersAddedByTeam.sql"
    );
    sqlx::raw_sql(migration).execute(&world.pool).await?;
    let marked = world.stored(SUBSCRIBER, "isAddedByTeam", &ids).await?;
    assert_eq!(marked, expected);
    Ok(())
}
