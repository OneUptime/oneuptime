//! A phone call whose policy is known and whose provider has proven itself: whose phone rings
//! next, what its caller hears, and how it ends.
//!
//! A provider that got no answer asks again about the same call. It is told the same then: whoever
//! was to be rung is rung, and nobody hears twice of a call that reached nobody.

use std::sync::Arc;

use axum::response::Response;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use uuid::Uuid;

use super::patience::Patience;
use super::*;
use crate::missed_calls::NO_ONE_IS_AVAILABLE;
use crate::router::NotificationRouterState;

/// Gap-safe rule ordering matching Node's `getIncomingCallRulesToTry`:
/// skips already-dialled rule and every rule before it in `(order ASC, createdAt ASC)`.
fn rules_after<'a>(
    rules: &'a [IncomingCallEscalationRuleRecord],
    dialled_rule_id: Option<&str>,
    dialled_order: Option<i32>,
) -> Vec<&'a IncomingCallEscalationRuleRecord> {
    if let Some(id) = dialled_rule_id {
        if let Some(idx) = rules.iter().position(|r| r.id.eq_ignore_ascii_case(id)) {
            return rules[idx + 1..].iter().collect();
        }
    }
    if let Some(order) = dialled_order {
        return rules.iter().filter(|r| r.order > order).collect();
    }
    rules.iter().collect()
}

/// The person of a rule who can be rung.
struct Next {
    rule: IncomingCallEscalationRuleRecord,
    responder: IncomingCallResponder,
}

/// A call one request of its provider is about.
pub(super) struct Call {
    pub(super) state: Arc<NotificationRouterState>,
    pub(super) store: Arc<dyn IncomingCallStore>,
    pub(super) patience: Patience,
    pub(super) answer: IncomingCallAnswerFormat,
    pub(super) policy: IncomingCallPolicyRecord,
    pub(super) log: IncomingCallLogRecord,
}

impl Call {
    /// One of the policy's messages, or `default_message`, as the caller hears it.
    fn words(&self, message: Option<&str>, default_message: &str) -> String {
        let language = self.policy.greeting_language.as_deref();
        self.answer.spoken(message, default_message, language)
    }

    /// Says one of the policy's messages and hangs up.
    fn goodbye(&self, message: Option<&str>, default_message: &str) -> Response {
        let words = self.words(message, default_message);
        let language = self.policy.greeting_language.as_deref();
        self.answer.hangup(Some(&words), language)
    }

    pub(super) fn hang_up(&self) -> Response {
        self.answer.hangup(None, None)
    }

    fn no_one_available(&self) -> Response {
        self.goodbye(
            self.policy.no_one_available_message.as_deref(),
            DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
        )
    }

    fn no_answer(&self) -> Response {
        self.goodbye(
            self.policy.no_answer_message.as_deref(),
            DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
        )
    }

    /// Ends the call's log. The owners of the policy hear of a call that reached nobody.
    pub(super) async fn end(&self, end: IncomingCallLogPatch) -> Result<(), DbError> {
        self.patience
            .again(|| self.store.update_call_log(&self.log.id, &end))
            .await
    }

    async fn next(
        &self,
        dialled_rule_id: Option<&str>,
        dialled_order: Option<i32>,
    ) -> Result<Option<Next>, DbError> {
        self.patience
            .again(|| async move {
                let rules = self.store.list_escalation_rules(&self.policy.id).await?;
                for rule in rules_after(&rules, dialled_rule_id, dialled_order) {
                    let project_id = &self.policy.project_id;
                    let responder = self.store.resolve_responder_for_rule(project_id, rule);
                    if let Some(responder) = responder.await? {
                        let rule = rule.clone();
                        return Ok(Some(Next { rule, responder }));
                    }
                }
                Ok(None)
            })
            .await
    }

    fn dial(
        &self,
        item_id: &str,
        phone_number: &str,
        escalate_after_seconds: Option<i32>,
        words: &str,
    ) -> Response {
        let callback_url = format!(
            "{}/notification/incoming-call/dial-status/{}/{item_id}",
            self.state.twilio_public_base_url.trim_end_matches('/'),
            self.log.id,
        );
        let from_number = (self.log.routing_phone_number.as_deref())
            .or(self.policy.routing_phone_number.as_deref())
            .unwrap_or_default();
        self.answer.greeting_and_dial(
            words,
            phone_number,
            from_number,
            incoming_call_ring_seconds(escalate_after_seconds),
            &callback_url,
            self.policy.greeting_language.as_deref(),
        )
    }

    /// Rings `next` after `words`. `log` is what the call's log says of it.
    async fn ring(
        &self,
        next: Next,
        log: IncomingCallLogPatch,
        words: &str,
    ) -> Result<Response, DbError> {
        let item = NewIncomingCallLogItem {
            id: Uuid::new_v4(),
            project_id: self.policy.project_id.clone(),
            incoming_call_log_id: self.log.id.clone(),
            incoming_call_policy_id: self.policy.id.clone(),
            incoming_call_policy_escalation_rule_id: next.rule.id,
            user_id: next.responder.user_id,
            user_phone_number: next.responder.phone_number,
        };
        self.patience
            .again(|| self.store.create_call_log_item(&item, &log))
            .await?;
        Ok(self.dial(
            &item.id.to_string(),
            &item.user_phone_number,
            next.rule.escalate_after_seconds,
            words,
        ))
    }

    async fn ringing(&self) -> Result<Option<IncomingCallLogItemRecord>, DbError> {
        self.patience
            .again(|| self.store.find_ringing_call_log_item(&self.log.id))
            .await
    }

    /// Rings whoever was to be rung when the answer to an earlier request was lost.
    async fn ring_again(&self, words: &str) -> Result<Option<Response>, DbError> {
        let Some(item) = self.ringing().await? else {
            return Ok(None);
        };
        let Some(phone_number) = item.user_phone_number.as_deref() else {
            return Ok(None);
        };
        let rules = self
            .patience
            .again(|| self.store.list_escalation_rules(&self.policy.id))
            .await?;
        let rule_id = item.incoming_call_policy_escalation_rule_id;
        let rings_for = (rules.iter().find(|rule| Some(&rule.id) == rule_id.as_ref()))
            .and_then(|rule| rule.escalate_after_seconds);
        Ok(Some(self.dial(&item.id, phone_number, rings_for, words)))
    }

    /// What the caller of a new call hears, and whose phone rings first.
    pub(super) async fn begin(&self) -> Result<Response, DbError> {
        if !self.policy.is_enabled {
            return Ok(self.goodbye(None, INCOMING_CALL_POLICY_OFF_MESSAGE));
        }
        if self.log.ended_at.is_some() {
            return Ok(match self.log.status.as_str() {
                "Failed" => self.no_one_available(),
                _ => self.hang_up(),
            });
        }
        let greeting = self.words(
            self.policy.greeting_message.as_deref(),
            DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
        );
        if let Some(again) = self.ring_again(&greeting).await? {
            return Ok(again);
        }
        if let Some(first) = self.next(None, None).await? {
            // A new log is of the first rule.
            let order = Some(first.rule.order).filter(|order| *order != 1);
            let log = IncomingCallLogPatch {
                current_escalation_rule_order: order,
                ..IncomingCallLogPatch::default()
            };
            return self.ring(first, log, &greeting).await;
        }
        self.end(IncomingCallLogPatch {
            status: Some("Failed".to_owned()),
            status_message: Some(NO_ONE_IS_AVAILABLE.to_owned()),
            ended_at: Some(Utc::now()),
            ..IncomingCallLogPatch::default()
        })
        .await?;
        Ok(self.no_one_available())
    }

    /// Puts the caller through to the next person, or to the first one again, because `dialled`
    /// did not answer. The caller hears that nobody answered only when nobody is left.
    pub(super) async fn hand_on(
        &self,
        dialled: &IncomingCallLogItemRecord,
    ) -> Result<Response, DbError> {
        let words = self.words(None, INCOMING_CALL_NEXT_ENGINEER_MESSAGE);
        if let Some(again) = self.ring_again(&words).await? {
            return Ok(again);
        }
        let rule_id = dialled.incoming_call_policy_escalation_rule_id.as_deref();
        let order = self.log.current_escalation_rule_order;
        let mut next = self.next(rule_id, Some(order)).await?;
        let mut repeat_count = None;
        let repeats_allowed = incoming_call_policy_repeats_allowed(
            self.policy.repeat_policy_if_no_one_answers,
            self.policy.repeat_policy_if_no_one_answers_times,
        );
        if next.is_none() && self.log.repeat_count < repeats_allowed {
            next = self.next(None, None).await?;
            repeat_count = Some(self.log.repeat_count + 1);
        }
        if let Some(next) = next {
            let log = IncomingCallLogPatch {
                current_escalation_rule_order: Some(next.rule.order),
                repeat_count,
                status: Some("Escalated".to_owned()),
                ..IncomingCallLogPatch::default()
            };
            return self.ring(next, log, &words).await;
        }
        self.end(IncomingCallLogPatch {
            status: Some("NoAnswer".to_owned()),
            ended_at: Some(Utc::now()),
            ..IncomingCallLogPatch::default()
        })
        .await?;
        Ok(self.no_answer())
    }

    /// What the caller heard when the call ended, for a provider that did not get the answer.
    pub(super) fn last_words(&self) -> Response {
        match self.log.status.as_str() {
            "NoAnswer" => self.no_answer(),
            _ => self.hang_up(),
        }
    }

    /// The SIP voice gateway hung up on the caller, because OneUptime did not say at `missed_at`
    /// what to do with the call. The call's log and the notice to the owners say `why`.
    pub(super) async fn was_missed(
        &self,
        missed_at: DateTime<Utc>,
        why: &str,
    ) -> Result<Response, DbError> {
        // Somebody may have been chosen whom the gateway never heard of: their phone did not ring.
        if let Some(item) = self.ringing().await? {
            let not_rung = IncomingCallLogItemPatch {
                status: Some("Failed".to_owned()),
                ended_at: Some(missed_at),
                ..IncomingCallLogItemPatch::default()
            };
            self.patience
                .again(|| self.store.update_call_log_item(&item.id, &not_rung))
                .await?;
        }
        self.end(IncomingCallLogPatch {
            status: Some("Failed".to_owned()),
            status_message: Some(why.to_owned()),
            ended_at: Some(missed_at),
            ..IncomingCallLogPatch::default()
        })
        .await?;
        Ok(self.hang_up())
    }
}
