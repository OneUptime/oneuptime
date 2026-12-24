//! How many messages a contact is sent when the team adds it as a subscriber - on the Dashboard,
//! through the API or by a workflow (Node's `PublicMessageRateLimit.assertTeamMaySend`).
//!
//! They are counted with the sign-ups of the same contact: whoever subscribes it, it is sent so
//! many subscription messages an hour. The team is never counted, so it adds as many different
//! subscribers as it likes.

use super::*;
use ou_db_pg::DbError;
use ou_model_hooks::{AddedSubscriber, CountedMessages};
use ou_security::{
    count_client_request, seconds_until_window_end, window_index_for, FixedCounterSpec,
    RATE_LIMIT_TTL_MULTIPLIER,
};

/// What the team is told when a contact was sent enough (`TEAM_CONTACT_REFUSALS`).
fn refusal_of(channel: SubscriberRateLimitChannel) -> String {
    let contact = channel.contact_name();
    format!("Too many subscription messages were sent to {contact} in the last hour. Please try again later, or add it without a message.")
}

/// Counts the message that `subscriber` will be sent on each of its contacts, or refuses it when
/// one of them was sent enough: the others get their count back then. While the counts cannot be
/// kept, the messages go out uncounted.
pub(super) async fn count_messages(
    state: &PlatformDomainState,
    subscriber: AddedSubscriber<'_>,
) -> Result<CountedMessages, DbError> {
    let AddedSubscriber {
        contacts,
        is_confirmed,
        is_told,
    } = subscriber;
    let messaged: Vec<SubscriberRateLimitContact> = contacts
        .iter()
        .filter_map(|(column, text)| SubscriberContact::of_column(column, text))
        .filter(|contact| contact.first_message(is_confirmed, is_told).is_some())
        .map(|contact| contact.counted_as())
        .collect::<Result<_, _>>()
        .map_err(|refused| DbError::BadData(refused.to_string()))?;

    let limits = state.config.subscriber_message_limits;
    let window_secs = limits.contact_window_secs;
    let ttl_secs = window_secs.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
    let now_ms = state.rate_limit_store.now_ms();
    let window = window_index_for(now_ms, window_secs);
    let mut counted = CountedMessages::default();
    for contact in messaged {
        let count = FixedCounterSpec {
            scope: SubscriberRateLimitScope::Contact,
            key: SubscriberMessageKind::SignUp.count_of(&contact, window),
            limit: limits.of(SubscriberMessageKind::SignUp).1,
        };
        let counts = std::slice::from_ref(&count);
        let asked = count_client_request(&*state.rate_limit_store, "team", ttl_secs, counts, &[]);
        match asked.await {
            Ok(None) => counted.0.push(count.key),
            Ok(Some(refusal)) => {
                give_back(state, counted).await;
                let channel = contact.channel;
                if refusal.is_first_refusal_in_window {
                    tracing::warn!(
                        "PublicMessageRateLimit: refused subscriber-added (contact, {})",
                        channel.as_str()
                    );
                }
                return Err(DbError::TooManyRequestsWithRetryAfter {
                    message: refusal_of(channel),
                    retry_after_secs: seconds_until_window_end(now_ms, window_secs),
                });
            }
            Err(error) => {
                tracing::warn!(%error, "PublicMessageRateLimit: counter failed for subscriber-added");
                break;
            }
        }
    }
    Ok(counted)
}

/// Gives each contact its count back: nothing was sent.
pub(super) async fn give_back(state: &PlatformDomainState, counted: CountedMessages) {
    let window_secs = state.config.subscriber_message_limits.contact_window_secs;
    let ttl_secs = window_secs.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
    for key in counted.0 {
        SubscriberRateLimitPermit {
            contact_key: Some((key, ttl_secs)),
        }
        .give_back(&*state.rate_limit_store)
        .await;
    }
}

/// Node's `TeamMessageRateLimit.test.ts`, for the subscribers a team adds.
#[cfg(test)]
mod tests {
    use super::super::tests::FailingRateLimitStore;
    use super::*;
    use ou_security::{InMemoryRateLimitStore, ManualClock};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Six minutes before the end of an hour.
    const NOW_MS: u64 = 472_222 * 3_600_000 + 54 * 60_000;

    fn counting_with(store: Arc<dyn RateLimitStore>) -> PlatformDomainState {
        let mut state = PlatformDomainState::in_memory();
        state.rate_limit_store = store;
        state
    }

    fn state() -> (PlatformDomainState, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::new(NOW_MS));
        let store = InMemoryRateLimitStore::with_clock(Arc::clone(&clock) as _);
        (counting_with(Arc::new(store)), clock)
    }

    /// The team adds a subscriber that is told on each of `contacts`.
    async fn add(
        state: &PlatformDomainState,
        contacts: &[(&'static str, &str)],
    ) -> Result<CountedMessages, DbError> {
        let contacts: Vec<_> = contacts
            .iter()
            .map(|(column, text)| (*column, (*text).to_string()))
            .collect();
        let subscriber = AddedSubscriber {
            contacts: &contacts,
            is_confirmed: true,
            is_told: true,
        };
        count_messages(state, subscriber).await
    }

    fn refused(added: Result<CountedMessages, DbError>) -> Result<(String, u64), String> {
        match added {
            Err(DbError::TooManyRequestsWithRetryAfter {
                message,
                retry_after_secs,
            }) => Ok((message, retry_after_secs)),
            other => Err(format!("{other:?}")),
        }
    }

    #[tokio::test]
    async fn a_contact_is_sent_ten_messages_an_hour_however_it_is_written() -> TestResult {
        for (column, written, name) in [
            (
                "subscriberEmail",
                ["ada@example.com", "Ada+news@Example.com"],
                "this email address",
            ),
            (
                "subscriberPhone",
                ["+1 415 555 0100", "0014155550100"],
                "this phone number",
            ),
            (
                "slackIncomingWebhookUrl",
                [
                    "https://hooks.slack.com/services/T0/B0/one",
                    "https://HOOKS.slack.com:443/services/T0/B0/one",
                ],
                "this Slack channel",
            ),
            (
                "microsoftTeamsIncomingWebhookUrl",
                [
                    "https://example.webhook.office.com/webhookb2/one",
                    "https://EXAMPLE.webhook.office.com/webhookb2/one",
                ],
                "this Microsoft Teams channel",
            ),
            (
                "subscriberWebhook",
                [
                    "https://hooks.example.com/one",
                    "https://hooks.example.com:443/%6fne",
                ],
                "this webhook",
            ),
        ] {
            let (state, clock) = state();
            for one in written.into_iter().cycle().take(10) {
                let counted = add(&state, &[(column, one)]).await?;
                // Only a hash of the contact is kept.
                assert_eq!(counted.0.len(), 1);
                let key = &counted.0[0];
                assert!(
                    !key.contains("example") && !key.contains("4155550100"),
                    "{key}"
                );
            }
            let says = format!("Too many subscription messages were sent to {name} in the last hour. Please try again later, or add it without a message.");
            for one in written {
                let refusal = refused(add(&state, &[(column, one)]).await)?;
                assert_eq!(refusal, (says.clone(), 360));
            }
            clock.set_ms(NOW_MS + 360_000);
            add(&state, &[(column, written[0])]).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn visitors_and_the_team_share_a_contacts_count_and_nothing_counts_the_team() -> TestResult
    {
        let (state, _) = state();
        for number in 0..1_000 {
            let address = format!("reader{number}@example.com");
            add(&state, &[("subscriberEmail", &address)]).await?;
        }
        let address = SubscriberRateLimitContact::for_email("ada@example.com")?;
        let sign_up = || {
            let kind = SubscriberMessageKind::SignUp;
            enforce_subscriber_rate_limit(&state, kind, Some("198.51.100.1"), &address)
        };
        for _ in 0..5 {
            sign_up().await?;
            add(&state, &[("subscriberEmail", "ada@example.com")]).await?;
        }
        assert!(sign_up().await.is_err());
        refused(add(&state, &[("subscriberEmail", "ada@example.com")]).await)?;
        Ok(())
    }

    #[tokio::test]
    async fn a_subscriber_that_is_refused_or_not_created_leaves_its_contacts_their_counts(
    ) -> TestResult {
        let (state, _) = state();
        let (email, phone) = (
            ("subscriberEmail", "ada@example.com"),
            ("subscriberPhone", "+14155550100"),
        );
        for _ in 0..10 {
            add(&state, &[phone]).await?;
        }
        for _ in 0..20 {
            let (message, _) = refused(add(&state, &[email, phone]).await)?;
            assert!(message.contains("this phone number"), "{message}");
        }
        for _ in 0..20 {
            give_back(&state, add(&state, &[email]).await?).await;
        }
        for _ in 0..10 {
            add(&state, &[email]).await?;
        }
        refused(add(&state, &[email]).await)?;
        Ok(())
    }

    #[tokio::test]
    async fn only_a_contact_that_is_sent_a_message_counts() -> TestResult {
        let (state, _) = state();
        let contacts = [
            ("subscriberEmail", "ada@example.com".to_string()),
            ("subscriberPhone", "+14155550100".to_string()),
            (
                "subscriberWebhook",
                "https://hooks.example.com/one".to_string(),
            ),
        ];
        for (is_confirmed, is_told, messages) in [
            (true, false, 0),
            // The links that confirm an address and a number, and nothing on the webhook.
            (false, false, 2),
            (false, true, 3),
            (true, true, 3),
        ] {
            let subscriber = AddedSubscriber {
                contacts: &contacts,
                is_confirmed,
                is_told,
            };
            let counted = count_messages(&state, subscriber).await?;
            assert_eq!(counted.0.len(), messages, "{is_confirmed} {is_told}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn while_the_counts_cannot_be_kept_the_messages_go_out() -> TestResult {
        let state = counting_with(Arc::new(FailingRateLimitStore));
        for _ in 0..20 {
            for contact in [
                ("subscriberEmail", "ada@example.com"),
                ("subscriberPhone", "+14155550100"),
            ] {
                let counted = add(&state, &[contact]).await?;
                assert!(counted.0.is_empty());
                give_back(&state, counted).await;
            }
        }
        Ok(())
    }
}
