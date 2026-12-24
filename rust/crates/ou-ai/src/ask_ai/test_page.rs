//! The test page an answer offers, and the one sent from it (Node's `AIChatTestPage.ts` and the
//! parts of `OnCallTestPageService.getResult` that `POST /ai-chat/message-test-page` reads).
//!
//! An answer offers a test page on one of its cards (a `ResourceCard` widget's
//! `data.testPage`): the on-call policy's, or one to the person themselves. Once one is sent,
//! its run is recorded on that card (`sent`), so the Dashboard draws what became of it after a
//! reload, and the model is told of it when the conversation goes on (`test_page_notes`).

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::page_context::is_uuid_text;
use crate::tool_serialize::parse_js_date;

/// Who a test page was for (`OnCallTestPageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestPageKind {
    /// A policy's levels.
    Policy,
    /// Someone other than whoever sent it.
    Member,
    /// The person who sent it.
    Myself,
}

/// What an answer offers (`AIChatTestPageOffer`), at its card.
#[derive(Debug, Clone, PartialEq)]
pub struct OfferOnCard {
    /// The offer, as the card holds it.
    pub offer: Map<String, Value>,
    /// The card's place among the answer's widgets.
    pub index: usize,
}

impl OfferOnCard {
    /// The policy it tests, for a policy's offer.
    pub fn policy_id(&self) -> Option<&str> {
        (self.offer.get("kind").and_then(Value::as_str) == Some("policy"))
            .then(|| self.offer.get("policyId").and_then(Value::as_str))
            .flatten()
    }
}

/// Whether `value` is an offer (`isOffer`): a policy's, with a policy id that is one, or one
/// to the person themselves.
fn is_offer(value: &Value) -> bool {
    let Some(offer) = value.as_object() else {
        return false;
    };
    match offer.get("kind").and_then(Value::as_str) {
        Some("policy") => offer
            .get("policyId")
            .and_then(Value::as_str)
            .is_some_and(is_uuid_text),
        Some("self") => true,
        _ => false,
    }
}

/// The offer of an answer's cards (`getOfferOnCard`): a policy's first, else the first.
pub fn offer_on_card(widgets: &[Value]) -> Option<OfferOnCard> {
    let offers: Vec<OfferOnCard> = widgets
        .iter()
        .enumerate()
        .filter(|(_, widget)| widget.get("type").and_then(Value::as_str) == Some("ResourceCard"))
        .filter_map(|(index, widget)| {
            let offer = widget.get("data")?.get("testPage")?;
            is_offer(offer).then(|| OfferOnCard {
                offer: offer.as_object().cloned().unwrap_or_default(),
                index,
            })
        })
        .collect();
    let policy = offers
        .iter()
        .position(|found| found.offer.get("kind").and_then(Value::as_str) == Some("policy"));
    let chosen = policy.unwrap_or(0);
    offers.into_iter().nth(chosen)
}

/// The answer's widgets with `sent` recorded on the card that offers a test page
/// (`withAnswerTestPageSent`).
pub fn with_test_page_sent(widgets: &[Value], found: &OfferOnCard, sent: &Value) -> Value {
    Value::Array(
        widgets
            .iter()
            .enumerate()
            .map(|(index, widget)| {
                if index != found.index {
                    return widget.clone();
                }
                let mut card = widget.as_object().cloned().unwrap_or_default();
                let mut data = card
                    .get("data")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let mut offer = found.offer.clone();
                offer.insert("sent".to_string(), sent.clone());
                data.insert("testPage".to_string(), Value::Object(offer));
                card.insert("data".to_string(), Value::Object(data));
                Value::Object(card)
            })
            .collect(),
    )
}

/// Who a test page was for (`getKindOf`): a policy's, else whether it paged anyone but its
/// sender.
pub fn kind_of(
    policy_id: Option<Uuid>,
    sender: Option<Uuid>,
    recipients: &[Option<Uuid>],
) -> TestPageKind {
    if policy_id.is_some() {
        return TestPageKind::Policy;
    }
    let paged_somebody_else = recipients
        .iter()
        .flatten()
        .any(|recipient| Some(*recipient) != sender);
    if paged_somebody_else {
        TestPageKind::Member
    } else {
        TestPageKind::Myself
    }
}

/// Whether a test page is the one an answer offers (`isTestPageOfOffer`): the policy's own
/// test, or one to the person themselves, which paged no one else.
pub fn is_test_page_of_offer(
    found: &OfferOnCard,
    kind: TestPageKind,
    policy_id: Option<Uuid>,
    recipients: &[Option<Uuid>],
    caller: Uuid,
) -> bool {
    if let Some(offered) = found.policy_id() {
        return kind == TestPageKind::Policy
            && policy_id.is_some_and(|policy| policy.to_string() == offered);
    }
    kind == TestPageKind::Myself
        && recipients
            .iter()
            .flatten()
            .all(|recipient| *recipient == caller)
}

/// What a test page sent from an answer is recorded as (`AIChatTestPageSent`).
pub fn sent_of(execution_log_id: Uuid, sent_at: &str) -> Value {
    json!({ "executionLogId": execution_log_id.to_string(), "sentAt": sent_at })
}

/// A test page that was sent from an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SentTestPage {
    /// Its run.
    pub(super) execution_log_id: Uuid,
    /// When it was sent.
    pub(super) sent_at: DateTime<Utc>,
}

/// The test page that was sent from an answer, as the card that offers it keeps it
/// (`getAnswerTestPageSent`); none for a card whose record names no run or no time.
pub(super) fn test_page_sent(widgets: &[Value]) -> Option<SentTestPage> {
    let offer = offer_on_card(widgets)?.offer;
    let sent = offer.get("sent")?;
    let run = sent.get("executionLogId")?.as_str()?;
    Some(SentTestPage {
        execution_log_id: is_uuid_text(run).then(|| Uuid::parse_str(run).ok())??,
        sent_at: parse_js_date(sent.get("sentAt")?.as_str()?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: &str = "0e5c9d1a-2b3c-4d5e-8f90-a1b2c3d4e5f6";

    fn card(test_page: Value) -> Value {
        json!({ "type": "ResourceCard", "title": "Monitor", "data": { "testPage": test_page } })
    }

    #[test]
    fn a_policys_offer_comes_before_one_to_yourself() {
        let widgets = vec![
            json!({ "type": "TimeSeriesChart", "data": { "testPage": { "kind": "self" } } }),
            card(json!({ "kind": "self" })),
            card(json!({ "kind": "policy", "policyId": "not-a-uuid" })),
            card(json!({ "kind": "policy", "policyId": POLICY })),
        ];
        let found = offer_on_card(&widgets);
        assert_eq!(found.as_ref().map(|found| found.index), Some(3));
        assert_eq!(
            found.as_ref().and_then(OfferOnCard::policy_id),
            Some(POLICY)
        );
        assert_eq!(
            offer_on_card(&widgets[..3]).map(|found| found.index),
            Some(1)
        );
        assert_eq!(offer_on_card(&[json!({ "type": "ResourceCard" })]), None);
    }

    #[test]
    fn the_sent_test_page_is_recorded_on_the_offering_card_only() -> Result<(), String> {
        let widgets = vec![card(json!({ "kind": "self" })), json!({ "type": "Table" })];
        let found = offer_on_card(&widgets).ok_or("no offer")?;
        let sent = sent_of(Uuid::nil(), "2026-01-01T00:00:00.000Z");
        let written = with_test_page_sent(&widgets, &found, &sent);
        assert_eq!(
            written,
            json!([
                {
                    "type": "ResourceCard",
                    "title": "Monitor",
                    "data": { "testPage": { "kind": "self", "sent": sent } }
                },
                { "type": "Table" }
            ])
        );
        Ok(())
    }

    #[test]
    fn the_test_page_that_was_sent_is_read_from_the_offering_card() {
        const RUN: &str = "5f0e4a51-6a5b-4d7c-9f10-c0b1a2d3e4f5";
        let sent = |sent: Value| {
            let policy = json!({ "kind": "policy", "policyId": POLICY, "sent": sent });
            test_page_sent(&[card(json!({ "kind": "self" })), card(policy)])
        };
        let read = sent(json!({ "executionLogId": RUN, "sentAt": "2026-11-19T10:15:00.000Z" }));
        assert_eq!(
            read.map(|sent| (sent.execution_log_id.to_string(), sent.sent_at.to_rfc3339())),
            Some((RUN.to_string(), "2026-11-19T10:15:00+00:00".to_string()))
        );
        // Nothing was sent, or what is kept of it names no run or no time.
        for kept in [
            Value::Null,
            json!({ "executionLogId": RUN }),
            json!({ "executionLogId": RUN, "sentAt": "soon" }),
            json!({ "executionLogId": "a run", "sentAt": "2026-11-19T10:15:00.000Z" }),
        ] {
            assert_eq!(sent(kept.clone()), None, "{kept}");
        }
        assert_eq!(test_page_sent(&[card(json!({ "kind": "self" }))]), None);
        assert_eq!(test_page_sent(&[]), None);
    }

    #[test]
    fn a_test_page_matches_the_offer_it_was_sent_from() -> Result<(), String> {
        let me = Uuid::from_u128(1);
        let someone = Uuid::from_u128(2);
        let policy = Uuid::parse_str(POLICY).map_err(|error| error.to_string())?;
        let mine = offer_on_card(&[card(json!({ "kind": "self" }))]).ok_or("no offer")?;
        let policys =
            offer_on_card(&[card(json!({ "kind": "policy", "policyId": POLICY }))]).ok_or("no")?;

        let to_me = [Some(me), None];
        let kind = kind_of(None, Some(me), &to_me);
        assert_eq!(kind, TestPageKind::Myself);
        assert!(is_test_page_of_offer(&mine, kind, None, &to_me, me));
        assert!(!is_test_page_of_offer(&policys, kind, None, &to_me, me));

        let to_someone = [Some(someone)];
        let kind = kind_of(None, Some(me), &to_someone);
        assert_eq!(kind, TestPageKind::Member);
        assert!(!is_test_page_of_offer(&mine, kind, None, &to_someone, me));

        let kind = kind_of(Some(policy), Some(me), &to_someone);
        assert_eq!(kind, TestPageKind::Policy);
        assert!(is_test_page_of_offer(
            &policys,
            kind,
            Some(policy),
            &to_someone,
            me
        ));
        assert!(!is_test_page_of_offer(
            &policys,
            kind,
            Some(me),
            &to_someone,
            me
        ));
        Ok(())
    }
}
