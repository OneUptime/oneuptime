//! What a playbook's webhooks are signed with, so that their receiver can check that a case came
//! from OneUptime (`X-OneUptime-Signature`, `ou_http_kit::sign_oneuptime_webhook`).
//!
//! Every Send a webhook step has a secret of its own. It is made when the step first sends, or
//! when somebody who may change the playbook opens it, whichever comes first, and is shown once:
//! from then on a person sees its last four characters, and can have a new one made, which signs
//! from the next webhook on. It is kept encrypted in a table of the server's own and in no field
//! of the playbook, so whoever reads the playbook, a run of it, the webhook log or the audit log
//! does not get it.
//!
//! - `POST /security-playbook/{id}/webhook-secret` with `{ stepId }`: the secret the first time,
//!   and its last four characters every time.
//! - `POST /security-playbook/{id}/renew-webhook-secret` with `{ stepId }`: a new one, shown once.
//!
//! Both ask what an edit of the playbook asks of its caller.

use crate::caller_guard::{CallerGuard, Check};
use crate::custom_domain_readiness::no_cache_json;
use crate::security_data_hooks::security_record_hooks::{
    blocklist_feed_secret_hint, generate_blocklist_feed_secret,
};
use crate::served_route::{failed, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use ou_crypto::{encrypt, read_stored_value};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType, DbError, PgService, RecordChange};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

const PLAYBOOKS: &str = "SecurityPlaybook";
/// The action of a step that sends a webhook.
const SEND_WEBHOOK: &str = "Send Webhook";

/// Of two that make a step's secret at once, the first is kept.
const MAKE_SECRET: &str = r#"
    INSERT INTO "ou_playbook_webhook_secrets" ("_id", "playbook_id", "step_id", "secret")
    VALUES ($1, $2, $3, $4)
    ON CONFLICT ("playbook_id", "step_id") DO NOTHING"#;

const READ_SECRET: &str = r#"
    SELECT "secret" FROM "ou_playbook_webhook_secrets"
    WHERE "playbook_id" = $1 AND "step_id" = $2"#;

/// Of two people who open a secret at once, one is shown it.
const SHOW_SECRET: &str = r#"
    UPDATE "ou_playbook_webhook_secrets" SET "shown_at" = now()
    WHERE "playbook_id" = $1 AND "step_id" = $2 AND "shown_at" IS NULL
    RETURNING "secret""#;

const RENEW_SECRET: &str = r#"
    INSERT INTO "ou_playbook_webhook_secrets"
        ("_id", "playbook_id", "step_id", "secret", "shown_at")
    VALUES ($1, $2, $3, $4, now())
    ON CONFLICT ("playbook_id", "step_id") DO UPDATE
    SET "secret" = EXCLUDED."secret", "shown_at" = EXCLUDED."shown_at""#;

/// A Send a webhook step: its playbook, and its own id in it.
#[derive(Debug, Clone, Copy)]
pub struct WebhookStep<'a> {
    /// The playbook.
    pub playbook: Uuid,
    /// The step's id, once in the playbook.
    pub id: &'a str,
}

/// A step's secret, as a person gets it.
struct Shown {
    /// The secret, the one time it is answered.
    secret: Option<String>,
    /// Its last four characters: nothing when what is kept does not decrypt.
    hint: Option<String>,
}

impl Shown {
    /// The answer to one time a secret was opened, which nothing may keep.
    fn into_answer(self) -> Response {
        let mut answer = Map::new();
        if let Some(secret) = self.secret {
            answer.insert("secret".to_string(), json!(secret));
        }
        answer.insert("secretHint".to_string(), json!(self.hint));
        no_cache_json(Value::Object(answer))
    }
}

fn database(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

fn pool_of(service: &PgService) -> Result<&PgPool, DbError> {
    service.primary_pool().ok_or_else(|| {
        DbError::Database("The signing secrets of playbooks need PostgreSQL.".to_string())
    })
}

/// Whether `text` is a secret as this server makes one. A value read with another key can come
/// out as other text, and that signs nothing.
fn is_secret(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn readable(service: &PgService, stored: &str) -> Option<String> {
    let (current, previous) = service.encryption_secrets();
    read_stored_value(stored, current, previous).filter(|secret| is_secret(secret))
}

async fn kept_secret(pool: &PgPool, step: WebhookStep<'_>) -> Result<Option<String>, DbError> {
    sqlx::query_scalar(READ_SECRET)
        .bind(step.playbook)
        .bind(step.id)
        .fetch_optional(pool)
        .await
        .map_err(database)
}

/// Writes a new secret with `statement`, encrypted, and returns it as it was made.
async fn write_secret(
    service: &PgService,
    statement: &'static str,
    step: WebhookStep<'_>,
) -> Result<String, DbError> {
    let secret = generate_blocklist_feed_secret();
    sqlx::query(statement)
        .bind(Uuid::new_v4())
        .bind(step.playbook)
        .bind(step.id)
        .bind(encrypt(&secret, service.encryption_secrets().0))
        .execute(pool_of(service)?)
        .await
        .map_err(database)?;
    Ok(secret)
}

/// The secret the step's webhooks are signed with, made now when it has none: two runs at once
/// get the same one. Nothing when what is kept does not decrypt with this server's key.
///
/// # Errors
///
/// A failure of the database, and a playbook there is none of.
pub async fn signing_secret(
    service: &PgService,
    step: WebhookStep<'_>,
) -> Result<Option<String>, DbError> {
    let pool = pool_of(service)?;
    let kept = match kept_secret(pool, step).await? {
        Some(kept) => kept,
        None => {
            write_secret(service, MAKE_SECRET, step).await?;
            kept_secret(pool, step).await?.unwrap_or_default()
        }
    };
    Ok(readable(service, &kept))
}

/// The step's secret for a person: whole the first time, and its last four characters from then
/// on. A step that has none yet gets one.
async fn show_secret(service: &PgService, step: WebhookStep<'_>) -> Result<Shown, DbError> {
    let pool = pool_of(service)?;
    write_secret(service, MAKE_SECRET, step).await?;
    let shown_now: Option<String> = sqlx::query_scalar(SHOW_SECRET)
        .bind(step.playbook)
        .bind(step.id)
        .fetch_optional(pool)
        .await
        .map_err(database)?;
    let is_first_time = shown_now.is_some();
    let kept = match shown_now {
        Some(kept) => kept,
        None => kept_secret(pool, step).await?.unwrap_or_default(),
    };
    let secret = readable(service, &kept);
    let hint = secret.as_deref().map(blocklist_feed_secret_hint);
    Ok(Shown {
        secret: secret.filter(|_| is_first_time),
        hint,
    })
}

/// Gives the step a new secret, which signs from the next webhook on.
async fn renew_secret(service: &PgService, step: WebhookStep<'_>) -> Result<Shown, DbError> {
    let secret = write_secret(service, RENEW_SECRET, step).await?;
    Ok(Shown {
        hint: Some(blocklist_feed_secret_hint(&secret)),
        secret: Some(secret),
    })
}

/// Whether the playbook's `steps` hold one of the id `id` that sends a webhook.
fn has_webhook_step(steps: Option<&Value>, id: &str) -> bool {
    let says = |step: &Value, field: &str, text: &str| {
        step.get(field).and_then(Value::as_str) == Some(text)
    };
    let mut steps = steps.and_then(Value::as_array).into_iter().flatten();
    steps.any(|step| says(step, "id", id) && says(step, "action", SEND_WEBHOOK))
}

fn playbooks() -> Result<&'static PgTableDescriptor, DbError> {
    find_table(PLAYBOOKS).ok_or_else(|| DbError::Database(format!("Unknown table {PLAYBOOKS}")))
}

/// The step a request names, for a caller who may change its playbook.
async fn step_to_change(call: &Call) -> Result<WebhookStep<'_>, DbError> {
    let playbooks = playbooks()?;
    let playbook = call.path_id("Name the playbook by its ID.")?;
    let select = Map::from_iter([
        ("_id".to_string(), json!(true)),
        ("steps".to_string(), json!(true)),
    ]);
    let (service, props) = (&call.service, &call.props);
    let Some(row) = service
        .find_one_updatable_by_id(playbooks, playbook, &select, props)
        .await?
    else {
        return Err(service
            .get_unwritten_by_id_error(playbooks, playbook, props, DatabaseRequestType::Update)
            .await);
    };
    let id = call.body.get("stepId").and_then(Value::as_str);
    let id = id.unwrap_or_default();
    if !has_webhook_step(row.get("steps"), id) {
        return Err(DbError::NotFound(
            "This playbook has no step with this ID that sends a webhook. Save its steps first."
                .to_string(),
        ));
    }
    Ok(WebhookStep { playbook, id })
}

/// Signed in, Security Events on, and a person of the project or its API key. Whether they may
/// change the playbook is asked of the playbook itself ([`step_to_change`]).
static CHANGES_A_PLAYBOOK: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Principal,
]);

pub(crate) fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/security-playbook/{id}/webhook-secret", post(post_show))
        .route(
            "/security-playbook/{id}/renew-webhook-secret",
            post(post_renew),
        )
}

/// `POST /security-playbook/{id}/webhook-secret`: `{ stepId }`, answered `{ secret?, secretHint }`.
async fn post_show(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    match Call::begin(&CHANGES_A_PLAYBOOK, &state, &headers, &params, &body).await {
        Ok(call) => answer_of(show(&call).await, &headers),
        Err(refused) => refused,
    }
}

async fn show(call: &Call) -> Result<Shown, DbError> {
    let step = step_to_change(call).await?;
    show_secret(&call.service, step).await
}

/// `POST /security-playbook/{id}/renew-webhook-secret`: `{ stepId }`, answered as [`post_show`].
async fn post_renew(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    match Call::begin(&CHANGES_A_PLAYBOOK, &state, &headers, &params, &body).await {
        Ok(call) => answer_of(renew(&call).await, &headers),
        Err(refused) => refused,
    }
}

/// Told to the audit log as a change of the playbook, without the secret: no column of the
/// playbook holds it, so the entry says who changed the playbook and when, and not what.
async fn renew(call: &Call) -> Result<Shown, DbError> {
    let step = step_to_change(call).await?;
    let shown = renew_secret(&call.service, step).await?;
    let renewed = RecordChange::new(step.playbook, Some(call.project_id), None, Map::new());
    call.service
        .record_update_in_audit_log(playbooks()?, renewed, &call.props)
        .await;
    Ok(shown)
}

fn answer_of(shown: Result<Shown, DbError>, headers: &RequestHeaders) -> Response {
    match shown {
        Ok(shown) => shown.into_answer(),
        Err(error) => failed(error, request_id_of(headers)),
    }
}
