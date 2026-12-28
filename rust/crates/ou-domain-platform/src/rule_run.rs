//! `POST /api/rule-run/:ruleType/:ruleId/run` (Node's `RuleRunAPI`): Run now on a label, owner or
//! privacy rule, which applies it to the records that are there already.
//!
//! One request is one bounded pass. The body carries `cursor`, what the pass before it answered
//! (absent on the first), and `notifyOwners`, which an owner rule's new owners are told by; the
//! answer says what the pass did and where the next one starts. It is refused while every product
//! the rule's table serves is off, and to anyone who may not change every record the rule is over
//! ([`crate::rule_run_permission`]).
//!
//! The rules' engines are the server's to hand in ([`RuleRuns`]): a kind of rule none of them
//! runs is refused as Node's `RuleRunner` refused one its registry had no engine for.

use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::service_map_details::{
    ok, read_body, request_id_of, thrown, wire_answer, PROJECT_NOT_FOUND,
};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use ou_db_pg::InteractionProps;
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What Node's route asks of its caller before a run: a product the rule's table serves that
/// is on, a project, and the permissions running the rule needs.
const RULE_RUN_CHECKS: &[Check] = &[
    Check::RuleTableProductOn,
    Check::TenantScoped,
    Check::RuleRunPermission,
];

/// The answer to a kind of rule no engine runs (`RuleRunner.runPass` with no definition).
pub const RULE_CANNOT_BE_RUN: &str = "This rule cannot be run.";

/// One pass of a run, as it was asked for.
#[derive(Debug, Clone)]
pub struct RuleRunRequest {
    /// The kind of rule: its table's name.
    pub rule_type: String,
    /// The rule.
    pub rule_id: Uuid,
    /// The project it is run in.
    pub project_id: Uuid,
    /// Where the pass starts.
    pub cursor: Option<Uuid>,
    /// Whether the owners an owner rule adds are told.
    pub notify_owners: bool,
    /// Who runs it.
    pub props: InteractionProps,
}

/// Why a pass was refused, or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRunRefusal {
    /// What kind of refusal it is.
    pub code: ExceptionCode,
    /// What the person is told; for a failure of the server's, what its log says.
    pub message: String,
}

/// The engines that run rules.
#[async_trait]
pub trait RuleRuns: Send + Sync {
    /// Whether rules of this kind are run.
    fn runs(&self, rule_type: &str) -> bool;

    /// Runs one pass: what it did, as Node's `RuleRunPassResult` says it.
    async fn run_pass(&self, request: RuleRunRequest) -> Result<Value, RuleRunRefusal>;
}

/// `ObjectID.isValidUUID`, of an id as it was sent.
fn read_uuid(text: &str) -> Option<Uuid> {
    Uuid::try_parse(text).ok().filter(|_| text.len() == 36)
}

/// Where the pass starts; refused for anything but an id, or nothing.
fn read_cursor(body: &Value) -> Result<Option<Uuid>, &'static str> {
    match body.get("cursor") {
        None | Some(Value::Null) => Ok(None),
        Some(cursor) => cursor
            .as_str()
            .and_then(read_uuid)
            .map(Some)
            .ok_or("Invalid cursor."),
    }
}

/// Whether the new owners are told: only for a literal `true`, so that nobody is told by a text
/// that reads like one.
fn read_notify_owners(body: &Value) -> Result<bool, &'static str> {
    match body.get("notifyOwners") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(notify)) => Ok(*notify),
        Some(_) => Err("notifyOwners must be a boolean (true or false)."),
    }
}

/// `POST /rule-run/:ruleType/:ruleId/run`.
pub async fn post_rule_run(
    State(state): State<Arc<PlatformDomainState>>,
    Path(params): Path<HashMap<String, String>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    run(&state, &params, &headers, &body)
        .await
        .unwrap_or_else(|refused| refused)
}

async fn run(
    state: &PlatformDomainState,
    params: &HashMap<String, String>,
    headers: &RequestHeaders,
    body: &Bytes,
) -> Result<Response, Response> {
    let refused = |message: &str| thrown(ExceptionCode::BadDataException, message);
    let body = read_body(body)?;
    let checks = RULE_RUN_CHECKS;
    if let Some(refusal) =
        first_refusal(checks, Envelope::Thrown, state, headers, params, &body).await
    {
        return Err(refusal);
    }
    let param = |name: &str| params.get(name).map(String::as_str).unwrap_or_default();
    let rule_type = param("ruleType");
    let Some(engines) = state.rule_runs.as_ref().filter(|runs| runs.runs(rule_type)) else {
        return Err(refused(RULE_CANNOT_BE_RUN));
    };
    let props = headers
        .props()
        .map_err(IntoResponse::into_response)?
        .clone();
    let project_id = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::try_parse(&id).ok())
        .ok_or_else(|| refused(PROJECT_NOT_FOUND))?;
    let request = RuleRunRequest {
        rule_type: rule_type.to_string(),
        rule_id: read_uuid(param("ruleId")).ok_or_else(|| refused("Invalid Rule ID."))?,
        project_id,
        cursor: read_cursor(&body).map_err(refused)?,
        notify_owners: read_notify_owners(&body).map_err(refused)?,
        props,
    };
    let refuse = |refusal: RuleRunRefusal| {
        let mut message = refusal.message;
        if refusal.code == ExceptionCode::ServerException {
            tracing::error!(error = %message, "a rule could not be run");
            message = String::new();
        }
        let request_id = request_id_of(headers);
        let field = ErrorField::Error;
        let wire = build_error_response(refusal.code, &message, field, None, request_id, None);
        wire_answer(wire)
    };
    engines.run_pass(request).await.map(ok).map_err(refuse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pass_starts_at_an_id_and_tells_owners_only_when_told_to() {
        let id = Uuid::from_u128(7);
        assert_eq!(read_cursor(&json!({})), Ok(None));
        assert_eq!(read_cursor(&json!({ "cursor": null })), Ok(None));
        assert_eq!(read_cursor(&json!({ "cursor": id })), Ok(Some(id)));
        for cursor in [
            json!("next"),
            json!(7),
            json!(""),
            json!(id.simple().to_string()),
        ] {
            assert_eq!(
                read_cursor(&json!({ "cursor": cursor })),
                Err("Invalid cursor.")
            );
        }
        assert_eq!(read_notify_owners(&json!({})), Ok(false));
        assert_eq!(
            read_notify_owners(&json!({ "notifyOwners": true })),
            Ok(true)
        );
        assert!(read_notify_owners(&json!({ "notifyOwners": "true" })).is_err());
    }
}
