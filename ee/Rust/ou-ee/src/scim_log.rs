//! What a SCIM connection's log says of a request (`ProjectSCIMLog`, `StatusPageSCIMLog`, Node's
//! `SCIMLogger.ts`): how it ended, and step by step what it did and what it did not do. An
//! administrator looks here when somebody has no access, or still has it.
//!
//! A step says what the project may know: never whether a person has an account that other
//! projects use, or whether that account took what the identity provider sent.

use crate::pg_scim::{PgScimConnection, PgScimStore};
use crate::scim::ScimConnectionConfig;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// What a request went through, in the order it happened.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScimSteps(Arc<Mutex<Vec<String>>>);

impl PgScimConnection {
    /// Notes something the request did, or did not do, for the connection's log.
    pub(crate) fn note(&self, step: impl Into<String>) {
        self.steps.0.lock().push(step.into());
    }
}

/// The step of a change below the plan SCIM needs.
pub(crate) const BELOW_PLAN_STEP: &str = "The project's plan does not include SCIM, so only what takes access away is done: nobody is added, and addresses and names stay as they are.";

/// The step of a deactivation where the connection removes nobody.
pub(crate) const REMOVES_NOBODY_STEP: &str =
    "Auto-deprovisioning is off for this connection, so nothing is taken from the user.";

/// The step of a change of a person where the identity provider's groups decide.
pub(crate) const GROUPS_DECIDE_STEP: &str = "Push Groups is on for this connection: the identity provider's groups decide which teams the user is in.";

/// The step of an address that is new on the hosted service (`ProjectSCIMAccountPolicy.ts`).
const HOSTED_ADDRESS_STEP: &str = "Email change not applied to the OneUptime account: SCIM cannot change the email address of a OneUptime account on this service, because the address is how the person signs in to every project they belong to. The user can change their email address from their own OneUptime profile. The SCIM user keeps the address the identity provider sent.";

/// The step of an address that is new on a server of one's own. Said whether or not the account
/// took it: which of the two, only its person learns.
const ADDRESS_STEP: &str = "The SCIM user keeps the new address the identity provider sent. The OneUptime account signs in with it only if this project's SCIM may give the account that address; if not, the person keeps the address they have, and can change it from their own OneUptime profile.";

/// What the log says of an address that is new.
pub(crate) fn address_step(is_hosted: bool) -> &'static str {
    if is_hosted {
        HOSTED_ADDRESS_STEP
    } else {
        ADDRESS_STEP
    }
}

/// What the log says of a `name` or a `phone number` that is new, whether or not the account took
/// it.
pub(crate) fn profile_step(what: &str) -> String {
    format!("The SCIM user keeps the new {what} the identity provider sent. The OneUptime account takes it only if this project's SCIM may change the account; if not, the person keeps the {what} they have.")
}

/// Which of the things the identity provider sends of a person are new in this request.
pub(crate) fn changes_step(
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    was_switched: bool,
) -> String {
    let mut changed: BTreeSet<&str> = before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
        .map(String::as_str)
        .collect();
    if was_switched {
        changed.insert("active");
    }
    if changed.is_empty() {
        return "Nothing of what the identity provider sent of the user is new.".to_string();
    }
    let changed: Vec<&str> = changed.into_iter().collect();
    format!(
        "New in what the identity provider sent of the user: {}.",
        changed.join(", ")
    )
}

/// Why the client secret `presented` got no access token. The client is told one sentence for all
/// of these: whether a secret was ever right is for the connection's administrators.
pub(crate) fn client_secret_refusal(config: &ScimConnectionConfig, presented: &str) -> String {
    // Every secret the connection keeps counts here, however long ago it expired.
    let known = config.match_oauth_client_secret(presented, DateTime::<Utc>::MIN_UTC);
    let expired_at = known.and_then(|hash| {
        if config.oauth_client_secret_hash.as_ref() == Some(&hash) {
            config.oauth_client_secret_expires_at
        } else {
            config.oauth_previous_client_secret_expires_at
        }
    });
    if let Some(at) = expired_at {
        return format!(
            "The client secret expired on {}. Make a new one for this connection, and enter it in your identity provider.",
            at.format("%Y-%m-%d at %H:%M UTC")
        );
    }
    if config.oauth_client_secret_hash.is_none() {
        return "This connection has no client secret. Make one, and enter it in your identity provider.".to_string();
    }
    "The client secret is not one of this connection's. Enter the newest one in your identity provider, or make a new one.".to_string()
}

/// One request, as its connection's log has it.
#[derive(Debug, Default)]
pub(crate) struct ScimLogEntry<'a> {
    pub(crate) operation_type: &'a str,
    /// "Success", "Warning" or "Error" (`SCIMLogStatus`).
    pub(crate) status: &'a str,
    pub(crate) status_message: &'a str,
    pub(crate) http_method: &'a str,
    pub(crate) request_path: &'a str,
    pub(crate) http_status_code: StatusCode,
    pub(crate) affected_user_email: Option<&'a str>,
    pub(crate) affected_group_name: Option<&'a str>,
    /// The filter and the page a list was asked for.
    pub(crate) query: Option<&'a Value>,
    pub(crate) request_body: Option<&'a Value>,
    pub(crate) response_body: Option<&'a Value>,
    pub(crate) user_details: Option<Value>,
    pub(crate) group_details: Option<Value>,
    /// How many operations of a Bulk request there were, and how many of them failed.
    pub(crate) additional_context: Option<&'a Value>,
}

fn is_sensitive_scim_log_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "password",
        "bearertoken",
        "bearer_token",
        "authorization",
        "token",
        "secret",
        "apikey",
        "api_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Redacts sensitive credential keys inside SCIM log JSON (`SCIMLogger.ts`).
fn sanitize_scim_log_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    if is_sensitive_scim_log_key(k) {
                        (k.clone(), Value::String("[REDACTED]".to_string()))
                    } else {
                        (k.clone(), sanitize_scim_log_value(v))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_scim_log_value).collect()),
        other => other.clone(),
    }
}

fn fit_column(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

impl PgScimStore {
    /// Writes a request to its connection's log, with the steps it noted. A request does not fail
    /// because its log could not be written.
    pub(crate) async fn record_scim_log(&self, conn: &PgScimConnection, entry: ScimLogEntry<'_>) {
        let now = json!(Utc::now().to_rfc3339());
        let steps = std::mem::take(&mut *conn.steps.0.lock());
        let steps = (!steps.is_empty()).then(|| json!(steps));
        let mut details = Map::from_iter([
            ("timestamp".to_string(), now.clone()),
            ("executedAt".to_string(), now),
        ]);
        for (key, value) in [
            ("queryParameters", entry.query),
            ("request", entry.request_body),
            ("response", entry.response_body),
            ("executionSteps", steps.as_ref()),
            ("userDetails", entry.user_details.as_ref()),
            ("groupDetails", entry.group_details.as_ref()),
            ("additionalContext", entry.additional_context),
        ] {
            if let Some(value) = value {
                details.insert(key.to_string(), sanitize_scim_log_value(value));
            }
        }
        let details = Value::Object(details).to_string();
        let operation_type = fit_column(entry.operation_type, 100);
        let status = fit_column(entry.status, 100);
        let status_message = fit_column(entry.status_message, 500);
        let http_method = fit_column(entry.http_method, 100);
        let request_path = fit_column(entry.request_path, 500);
        let affected_user_email = entry.affected_user_email.map(|text| fit_column(text, 100));
        let insert = if let Some(status_page_id) = conn.status_page_id {
            sqlx::query(
                r#"INSERT INTO "StatusPageSCIMLog"
                   (_id, version, "projectId", "statusPageScimId",
                    "operationType", status, "statusMessage", "logBody",
                    "httpMethod", "requestPath", "httpStatusCode",
                    "affectedUserEmail", "statusPageId", "createdByActorType")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(conn.project_id)
            .bind(conn.config.id)
            .bind(operation_type)
            .bind(status)
            .bind(status_message)
            .bind(details)
            .bind(http_method)
            .bind(request_path)
            .bind(i32::from(entry.http_status_code.as_u16()))
            .bind(affected_user_email)
            .bind(status_page_id)
        } else {
            let affected_group_name = entry.affected_group_name.map(|text| fit_column(text, 100));
            sqlx::query(
                r#"INSERT INTO "ProjectSCIMLog"
                   (_id, version, "projectId", "projectScimId",
                    "operationType", status, "statusMessage", "logBody",
                    "httpMethod", "requestPath", "httpStatusCode",
                    "affectedUserEmail", "affectedGroupName", "createdByActorType")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(conn.project_id)
            .bind(conn.config.id)
            .bind(operation_type)
            .bind(status)
            .bind(status_message)
            .bind(details)
            .bind(http_method)
            .bind(request_path)
            .bind(i32::from(entry.http_status_code.as_u16()))
            .bind(affected_user_email)
            .bind(affected_group_name)
        };
        if let Err(error) = insert.execute(self.pool()).await {
            tracing::warn!(%error, "A SCIM connection's log could not be written.");
        }
    }
}
