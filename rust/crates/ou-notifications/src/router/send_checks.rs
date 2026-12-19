//! What the Notification service's internal send routes hold a message for a project to before
//! it goes out, and what they answer for one held back (#15518): the checks Node's senders made
//! (`BlockedProjectNotifications.getRefusal` in Common's `SmsService`, `CallService`,
//! `WhatsAppService`, `TelegramService` and `WebhookService`, then the Notification service's
//! `SmsService.sendSmsInternal`, `CallService.makeCallInternal`, `WhatsAppService` and
//! `TelegramService`), made by [`crate::project_messaging::ProjectSendChecks`].
//!
//! - A project a master admin blocked sends nothing: `403` with why, counted as not sent, its
//!   on-call page's notification told why, and no log written - Node refused it before the
//!   Notification service.
//! - A message the project's switch for its channel, or its balance, holds back is not sent:
//!   counted as not sent, its log (SMS and calls) saying why, its owners told once, and
//!   answered as Node's routes answered it - `{}`, or for an SMS posted with
//!   `failIfNotSent: true` a `400` that says why.
//! - A project whose settings cannot be read sends nothing either: the message failed.
//!
//! A router built without the checks (a test's) holds nothing back.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_delivery_ledger::DeliveryDispatch;
use ou_wire::ExceptionCode;
use serde_json::{json, Value};

use super::{answers, body_wire_str, NotificationRouterState};
use crate::project_messaging::{MessagingCostConfig, PaidMessagingChannel, SendHeld};

/// The project a request body names a message for.
pub(super) fn project_of(body: &Value) -> Option<String> {
    body_wire_str(body, &["projectId", "project_id"])
}

/// The on-call page's notification a request body names a message for.
pub(super) fn timeline_of(body: &Value) -> Option<String> {
    body_wire_str(
        body,
        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
    )
}

/// The answer to a message refused for its project, which a master admin blocked: `403` with
/// `reason`, counted as not sent.
fn blocked_answer(reason: &str, delivery: &mut DeliveryDispatch, request_id: &str) -> Response {
    delivery.mark_not_sent();
    delivery.end_as_sent(false);
    answers::exception_answer(ExceptionCode::ForbiddenException, reason, request_id)
}

/// The answer to a message for a project a master admin blocked, which is sent as `channel`
/// ("SMS", "Webhook", "Workspace message"), when the body names one: `None` when it may go out.
pub(super) async fn refused_for_blocked_project(
    state: &NotificationRouterState,
    channel: &str,
    body: &Value,
    delivery: &mut DeliveryDispatch,
    request_id: &str,
) -> Option<Response> {
    let checks = state.project_sends.as_ref()?;
    let reason = checks
        .blocked(
            channel,
            project_of(body).as_deref(),
            timeline_of(body).as_deref(),
        )
        .await?;
    Some(blocked_answer(&reason, delivery, request_id))
}

/// Why a message on the paid `channel`, costing `cost_cents`, may not go out for the project the
/// body names - its switch, its balance when `should_charge`, the project not there - its owners
/// and its on-call page's notification told; `None` when it may go out.
pub(super) async fn held_for_project(
    state: &NotificationRouterState,
    body: &Value,
    channel: PaidMessagingChannel,
    cost_cents: i32,
    should_charge: bool,
) -> Option<SendHeld> {
    let checks = state.project_sends.as_ref()?;
    let project = project_of(body)?;
    checks
        .hold(
            &project,
            timeline_of(body).as_deref(),
            channel,
            cost_cents,
            should_charge,
        )
        .await
}

/// The answer to a message `held` back, its log already written: `fail_words` ("SMS not sent")
/// when the caller asked to be told (`failIfNotSent`), else the quiet `{}` Node's routes gave.
pub(super) fn held_answer(
    held: &SendHeld,
    fail_words: Option<&str>,
    delivery: &mut DeliveryDispatch,
    request_id: &str,
) -> Response {
    match held {
        SendHeld::Blocked(reason) => blocked_answer(reason, delivery, request_id),
        SendHeld::NotSent { reason, .. } => {
            delivery.mark_not_sent();
            delivery.end_as_sent(false);
            match fail_words {
                // The tenant's settings or balance, not a defect: a user error.
                Some(words) => answers::exception_answer(
                    ExceptionCode::BadDataException,
                    &format!("{words}: {reason}"),
                    request_id,
                ),
                None => (StatusCode::OK, Json(json!({}))).into_response(),
            }
        }
        SendHeld::Unchecked(reason) => {
            tracing::error!("{reason}");
            delivery.end_as_sent(false);
            answers::unexplained_answer(request_id)
        }
    }
}

/// The status and words a held message's log is written with: `None` for one a master admin's
/// block refused, which is logged nowhere, or whose project could not be read.
pub(super) fn held_log(held: &SendHeld) -> Option<(&'static str, &str)> {
    match held {
        SendHeld::NotSent { log_status, reason } => Some((log_status, reason.as_str())),
        SendHeld::Blocked(_) | SendHeld::Unchecked(_) => None,
    }
}

/// Pays for a message that went out on the server's account for the project the body names:
/// `cost_cents` off its balance, when this server bills and `should_charge`.
pub(super) async fn charge_for_project(
    state: &NotificationRouterState,
    body: &Value,
    cost_cents: i32,
    should_charge: bool,
) {
    let (Some(checks), Some(project)) = (state.project_sends.as_ref(), project_of(body)) else {
        return;
    };
    if should_charge && cost_cents > 0 {
        let _ = checks.charge(&project, cost_cents).await;
    }
}

/// Whether a message is paid for from its project's balance: one on the server's account,
/// where the server bills (`IsBillingEnabled && !hasProjectConfig`).
pub(super) fn is_billed(state: &NotificationRouterState, on_project_account: bool) -> bool {
    !on_project_account
        && state
            .project_sends
            .as_ref()
            .is_some_and(|checks| checks.billing_enabled())
}

/// What each message costs on this router: nothing without the checks.
pub(super) fn costs(state: &NotificationRouterState) -> MessagingCostConfig {
    state
        .project_sends
        .as_ref()
        .map(|checks| checks.costs().clone())
        .unwrap_or_default()
}
