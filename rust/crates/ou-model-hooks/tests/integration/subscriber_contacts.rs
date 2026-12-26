//! What a status page's subscribers are reached at, as the team adds and changes them (#17016):
//! the addresses a page takes, the one form an address and a phone number are kept in, and that a
//! page has one subscription of each contact, however it is written.

use crate::support::{refusal, TestResult, World};
use ou_db_pg::InteractionProps;
use ou_model_hooks::resource_defaults::CONTACT_ALREADY_SUBSCRIBED_MESSAGE;
use ou_model_hooks::TEAMS_WEBHOOK_DOMAINS;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

const PAGE: &str = "StatusPage";
const SUBSCRIBER: &str = "StatusPageSubscriber";

/// One contact of each kind as it is kept, the same as somebody else writes it, and another.
const CONTACTS: [(&str, [&str; 2], &str); 5] = [
    (
        "subscriberEmail",
        ["ann@example.com", "Ann@EXAMPLE.com"],
        "bo@example.com",
    ),
    (
        "subscriberPhone",
        ["+14155550100", "00 1 (415) 555-0100"],
        "+14155550101",
    ),
    (
        "slackIncomingWebhookUrl",
        [
            "https://hooks.slack.com/services/T0/B0/one",
            "https://HOOKS.slack.com:443/services/T0/B0/one",
        ],
        "https://hooks.slack.com/services/T0/B0/two",
    ),
    (
        "microsoftTeamsIncomingWebhookUrl",
        [
            "https://example.webhook.office.com/webhookb2/one",
            "https://EXAMPLE.webhook.office.com/webhookb2/one",
        ],
        "https://example.webhook.office.com/webhookb2/two",
    ),
    (
        "subscriberWebhook",
        [
            "https://93.184.216.34/hooks/one",
            "https://93.184.216.34:443/hooks/one",
        ],
        "https://93.184.216.34/hooks/two",
    ),
];

/// A status page with these Allowed Email Domains, of a project that sends SMS.
async fn status_page(world: &World, domains: &str) -> TestResult<Uuid> {
    let sms = json!({"enableSmsNotifications": true});
    let root = InteractionProps::root_no_hooks();
    world
        .update("Project", &[world.project], sms, &root)
        .await?;
    let name = format!("Status {}", Uuid::new_v4());
    let page = json!({
        "projectId": world.project,
        "name": name,
        "slug": name,
        "allowedSubscriberEmailDomains": domains,
    });
    Ok(world.create(PAGE, page, &world.as_owner()).await?)
}

fn subscriber(page: Uuid, column: &str, contact: &str) -> Value {
    let mut row = changed(column, contact);
    row["statusPageId"] = json!(page);
    row
}

fn changed(column: &str, contact: &str) -> Value {
    json!({ column: contact })
}

#[tokio::test]
async fn a_page_takes_addresses_at_its_domains_and_at_their_subdomains() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let typed = "@Example.com\tpartner.example, shop.example;example.com\r\n mail.example.org";
    let page = status_page(&world, typed).await?;
    assert_eq!(
        world.row(PAGE, page).await?["allowedSubscriberEmailDomains"],
        "example.com\npartner.example\nshop.example\nmail.example.org"
    );

    let mut added = Vec::new();
    for address in [
        "ann@example.com",
        "ann@mail.example.com",
        "ann@eu.shop.example",
    ] {
        let ann = subscriber(page, "subscriberEmail", address);
        added.push(world.create(SUBSCRIBER, ann, &owner).await?);
    }
    let refused = "Only email addresses at example.com, partner.example, shop.example or mail.example.org can subscribe to this status page.";
    for address in [
        "ann@notexample.com",
        "ann@example.org",
        "ann@example.com.example.net",
    ] {
        let ann = subscriber(page, "subscriberEmail", address);
        let answer = world.create(SUBSCRIBER, ann, &owner).await;
        assert_eq!(refusal(answer), refused, "{address}");
        let change = changed("subscriberEmail", address);
        let answer = world.update(SUBSCRIBER, &added[..1], change, &owner).await;
        assert_eq!(refusal(answer), refused, "{address}");
    }
    let change = changed("subscriberEmail", "Ann@eu.partner.example");
    world
        .update(SUBSCRIBER, &added[..1], change, &owner)
        .await?;
    assert_eq!(
        world
            .stored(SUBSCRIBER, "subscriberEmail", &added[..2])
            .await?,
        ["ann@eu.partner.example", "ann@mail.example.com"]
    );

    // A subscriber from before the list was this short can still be changed, also by a form that
    // sends the address again.
    let list = json!({"allowedSubscriberEmailDomains": "other.example"});
    world.update(PAGE, &[page], list, &owner).await?;
    let change = json!({"subscriberEmail": "ANN@mail.example.com", "language": "de"});
    world
        .update(SUBSCRIBER, &added[1..2], change, &owner)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_teams_webhook_may_be_at_any_domain_the_guide_names() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    // No role changes the address of a Teams webhook: OneUptime alone does.
    let editor = InteractionProps::root();
    let page = status_page(&world, "").await?;
    let column = "microsoftTeamsIncomingWebhookUrl";
    for domain in TEAMS_WEBHOOK_DOMAINS {
        let team = subscriber(page, column, &format!("https://{domain}/webhook/1"));
        let team = world.create(SUBSCRIBER, team, &owner).await?;
        let below = changed(column, &format!("https://outlook.{domain}/webhook/1"));
        world.update(SUBSCRIBER, &[team], below, &editor).await?;

        for host in [format!("not{domain}"), format!("{domain}.example.com")] {
            let webhook = format!("https://{host}/webhook/1");
            let refused = "Invalid Microsoft Teams Incoming Webhook URL.";
            let added = subscriber(page, column, &webhook);
            let answer = world.create(SUBSCRIBER, added, &owner).await;
            assert_eq!(refusal(answer), refused, "{webhook}");
            let change = changed(column, &webhook);
            let answer = world.update(SUBSCRIBER, &[team], change, &editor).await;
            assert_eq!(refusal(answer), refused, "{webhook}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_changed_contact_is_one_a_page_for_private_users_takes() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let page = status_page(&world, "").await?;
    let private = json!({"limitSubscribersToPrivateUsers": true});
    world.update(PAGE, &[page], private, &owner).await?;
    for address in ["ann@example.com", "bo@example.com"] {
        let user = json!({"statusPageId": page, "email": address});
        world.insert("StatusPagePrivateUser", user).await?;
    }
    let ann = subscriber(page, "subscriberEmail", "ann@example.com");
    let ann = world.create(SUBSCRIBER, ann, &owner).await?;
    for (column, contact, refused) in [
        (
            "subscriberEmail",
            "cy@example.com",
            "Only private users of this status page can subscribe.",
        ),
        (
            "subscriberPhone",
            "+14155550100",
            "Only private users with an email address can subscribe to this status page.",
        ),
    ] {
        let change = changed(column, contact);
        let answer = world.update(SUBSCRIBER, &[ann], change, &owner).await;
        assert_eq!(refusal(answer), refused);
    }
    let change = changed("subscriberEmail", "Bo@example.com");
    world.update(SUBSCRIBER, &[ann], change, &owner).await?;
    Ok(())
}

#[tokio::test]
async fn a_page_has_one_subscription_of_a_contact_however_it_is_written() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let page = status_page(&world, "").await?;
    for (column, [kept, same], another) in CONTACTS {
        // No role changes the address of a Slack or Teams webhook: OneUptime alone does.
        let editor = if column.ends_with("IncomingWebhookUrl") {
            InteractionProps::root()
        } else {
            world.as_owner()
        };
        let first = subscriber(page, column, same);
        let first = world.create(SUBSCRIBER, first, &owner).await?;
        // The webhooks are kept encrypted.
        if matches!(column, "subscriberEmail" | "subscriberPhone") {
            assert_eq!(world.row(SUBSCRIBER, first).await?[column], kept);
        }
        let again = subscriber(page, column, kept);
        let again = world.create(SUBSCRIBER, again, &owner).await;
        assert_eq!(
            refusal(again),
            CONTACT_ALREADY_SUBSCRIBED_MESSAGE,
            "{column}"
        );

        let second = subscriber(page, column, another);
        let second = world.create(SUBSCRIBER, second, &owner).await?;
        let taken = world
            .update(SUBSCRIBER, &[second], changed(column, same), &editor)
            .await;
        assert_eq!(
            refusal(taken),
            CONTACT_ALREADY_SUBSCRIBED_MESSAGE,
            "{column}"
        );
        // Its own, written another way.
        world
            .update(SUBSCRIBER, &[first], changed(column, same), &editor)
            .await?;

        // One that was cancelled keeps its contact from nobody, and one contact is not given to
        // two of them.
        let cancelled = json!({"isUnsubscribed": true});
        world
            .update(SUBSCRIBER, &[first], cancelled, &owner)
            .await?;
        world
            .update(SUBSCRIBER, &[second], changed(column, same), &editor)
            .await?;
        let both = [first, second];
        let both = world
            .update(SUBSCRIBER, &both, changed(column, another), &editor)
            .await;
        assert_eq!(
            refusal(both),
            CONTACT_ALREADY_SUBSCRIBED_MESSAGE,
            "{column}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn of_creates_sent_together_one_adds_the_contact() -> TestResult {
    let world = Arc::new(ou_testkit::or_skip!(World::new().await?));
    let page = status_page(&world, "").await?;
    for (column, written, _) in CONTACTS {
        let mut sent = JoinSet::new();
        for contact in written.repeat(4) {
            let (world, row) = (Arc::clone(&world), subscriber(page, column, contact));
            sent.spawn(async move { world.create(SUBSCRIBER, row, &world.as_owner()).await });
        }
        let mut added = 0;
        while let Some(answer) = sent.join_next().await {
            match answer? {
                Ok(_) => added += 1,
                refused => assert_eq!(refusal(refused), CONTACT_ALREADY_SUBSCRIBED_MESSAGE),
            }
        }
        assert_eq!(added, 1, "{column}");
    }
    Ok(())
}
