//! A webhook on a private address is called for a subscriber the project's team added, where the
//! server's settings open the address, and never for one that a visitor added.

use super::subscribed::{Subscribed, TestResult};
use super::*;

#[tokio::test]
async fn a_webhook_on_a_private_address_is_called_where_the_server_opens_it() -> TestResult {
    let Some(mut shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let visitor = shop.webhook_added_by_team(false).await?.to_string();
    for (allow, allowlist, times) in [
        ("false", "", 0),
        ("false", "10.0.0.0/8", 0),
        ("false", "10.0.0.0/8, 127.0.0.1", 1),
        // The server's own address is opened by the list alone.
        ("true", "", 0),
        ("true", "127.0.0.1", 1),
    ] {
        shop.deps.env = Arc::new(EnvSource::from_pairs([
            ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", allow),
            ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", allowlist),
        ]));
        shop.incident(json!({
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
            "subscriberNotificationStatusOnIncidentCreated": "Pending",
        }))
        .await?;
        let sent = shop
            .told_by(SubscriberNotificationJobKind::IncidentCreated)
            .await?;
        assert_eq!(sent.len(), times, "{allow}, {allowlist:?}");
        for message in &sent {
            assert!(!message.to_string().contains(&visitor), "{message}");
        }
    }
    Ok(())
}
