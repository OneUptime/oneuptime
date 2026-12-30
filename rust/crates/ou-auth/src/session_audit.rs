//! People's sessions in the audit log (Node's `UserSessionService` and
//! `StatusPagePrivateUserSessionService`, issues #6762 and #6790): who signed in, how and from
//! where, and how each session ended - signed out, timed out, or ended by OneUptime because the
//! password changed, the account was blocked, two-factor authentication was required, or a
//! status page no longer accepts how its reader signed in. And each team that signing in through
//! single sign-on put them in (issue #6285).
//!
//! What a session is said to be is read from its row, after the write that made or ended it:
//! its sign-in (`additionalInfo`), the address it was last used from, and the words it was
//! revoked with. So the entry about its end says the same of its sign-in as the one about its
//! start, wherever the write was made: here, in a model hook, or in a job.
//!
//! The entries are the Enterprise Edition's to write
//! ([`AuditEmitter::record_session_events`]): where there is no recorder nothing is read, and
//! nothing here ever fails a sign-in or a sign-out.

use crate::request_origin::{read_session_sign_in, SignInMethod, UserAgentDevice};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderValue};
use ou_db_pg::session_audit::{
    status_page_session_end, user_session_end, SessionAuditAction, SessionAuditEvent, SessionOwner,
};
use ou_db_pg::{
    AuditEmitter, AuditEvent, CarryForward, DbError, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnUpdate, PgHookRegistry, UpdateBy,
};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// Hands the audit log what happened to sessions, read from the database they are kept in.
#[derive(Clone)]
pub struct SessionAudit {
    pool: PgPool,
    recorder: Arc<dyn AuditEmitter>,
}

impl std::fmt::Debug for SessionAudit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionAudit").finish_non_exhaustive()
    }
}

/// Which sessions an event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// A person's (`UserSession`).
    User,
    /// A private status page's reader's (`StatusPagePrivateUserSession`).
    StatusPageReader,
}

impl SessionKind {
    /// The session's table.
    pub const fn table(self) -> &'static str {
        match self {
            Self::User => "UserSession",
            Self::StatusPageReader => "StatusPagePrivateUserSession",
        }
    }
}

impl SessionAudit {
    /// The audit of the sessions in `pool`, recorded by `recorder`.
    pub fn new(pool: PgPool, recorder: Arc<dyn AuditEmitter>) -> Self {
        Self { pool, recorder }
    }

    /// `session_id` has just signed in.
    pub async fn signed_in(&self, kind: SessionKind, session_id: Uuid) {
        self.record(kind, &[session_id], None, false).await;
    }

    /// These sessions have just ended, each for the reason it was revoked with. A sign-out is
    /// said to come from `signed_out_from`, the address of the request that asked for it; every
    /// other end from where the session was last used.
    pub async fn ended(
        &self,
        kind: SessionKind,
        session_ids: &[Uuid],
        signed_out_from: Option<&str>,
    ) {
        self.record(kind, session_ids, signed_out_from, true).await;
    }

    /// `user` has just joined a team of `project` by signing in through single sign-on, as the
    /// member `membership` of it. Their sign-in added them, so it is their doing, as an invitation
    /// they accept is (Node's `SsoTeamMembership.getJoinProps`).
    pub(crate) async fn joined_a_team(&self, membership: Uuid, project: Uuid, user: Uuid) {
        let by = InteractionProps::root_for_person(user);
        let (member, project) = (membership.to_string(), Some(project.to_string()));
        let event = AuditEvent::made_by(&by, "TeamMember", "create", &member, project);
        self.recorder.emit_audit(event).await;
    }

    async fn record(
        &self,
        kind: SessionKind,
        session_ids: &[Uuid],
        signed_out_from: Option<&str>,
        has_ended: bool,
    ) {
        match session_events(&self.pool, kind, session_ids, signed_out_from, has_ended).await {
            Ok(events) if events.is_empty() => {}
            Ok(events) => self.recorder.record_session_events(events).await,
            Err(err) => {
                tracing::warn!(error = %err, "the sessions could not be read for the audit log");
            }
        }
    }
}

/// The events of `session_ids`, read from their rows as they are now: their sign-ins, or - once
/// they have ended - their ends (see [`SessionAudit::ended`]). One that names nobody has none.
pub async fn session_events(
    pool: &PgPool,
    kind: SessionKind,
    session_ids: &[Uuid],
    signed_out_from: Option<&str>,
    has_ended: bool,
) -> Result<Vec<SessionAuditEvent>, sqlx::Error> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = match kind {
        SessionKind::User => {
            r#"SELECT s."_id", s."userId", s."createdAt", s."lastActiveAt",
                 s."refreshTokenExpiresAt", s."additionalInfo", s."ipAddress", s."userAgent",
                 s."revokedReason"
               FROM "UserSession" s WHERE s."_id" = ANY($1)
               ORDER BY s."createdAt" DESC, s."_id""#
        }
        SessionKind::StatusPageReader => {
            r#"SELECT s."_id", s."projectId", s."statusPageId", reader."email",
                 s."createdAt", s."lastActiveAt", s."refreshTokenExpiresAt",
                 s."additionalInfo", s."ipAddress", s."userAgent", s."revokedReason",
                 sso."name" AS "samlProvider", oidc."name" AS "oidcProvider"
               FROM "StatusPagePrivateUserSession" s
               LEFT JOIN "StatusPagePrivateUser" reader
                 ON reader."_id" = s."statusPagePrivateUserId"
               LEFT JOIN "StatusPageSSO" sso ON sso."_id" = s."statusPageSsoId"
               LEFT JOIN "StatusPageOIDC" oidc ON oidc."_id" = s."statusPageOidcId"
               WHERE s."_id" = ANY($1) ORDER BY s."createdAt" DESC, s."_id""#
        }
    };
    let rows = sqlx::query(sql).bind(session_ids).fetch_all(pool).await?;
    let mut events = Vec::with_capacity(rows.len());
    for row in &rows {
        events.extend(event_of(kind, row, signed_out_from, has_ended)?);
    }
    Ok(events)
}

/// Text that says something.
fn said(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// The event of the session `row` is, as it is now: its sign-in, or its end.
fn event_of(
    kind: SessionKind,
    row: &PgRow,
    signed_out_from: Option<&str>,
    has_ended: bool,
) -> Result<Option<SessionAuditEvent>, sqlx::Error> {
    let revoked_reason: Option<String> = row.try_get("revokedReason")?;
    let (action, reason) = match (has_ended, kind) {
        (false, _) => (SessionAuditAction::SignIn, None),
        (true, SessionKind::User) => {
            let (action, reason) = user_session_end(revoked_reason.as_deref());
            (action, Some(reason))
        }
        (true, SessionKind::StatusPageReader) => {
            let (action, reason) = status_page_session_end(revoked_reason.as_deref());
            (action, Some(reason))
        }
    };
    let owner = match kind {
        SessionKind::User => {
            let Some(user_id) = row.try_get::<Option<Uuid>, _>("userId")? else {
                return Ok(None);
            };
            SessionOwner::User { user_id }
        }
        SessionKind::StatusPageReader => {
            let (Some(project_id), Some(status_page_id)) = (
                row.try_get::<Option<Uuid>, _>("projectId")?,
                row.try_get::<Option<Uuid>, _>("statusPageId")?,
            ) else {
                return Ok(None);
            };
            SessionOwner::StatusPageReader {
                project_id,
                status_page_id,
                email: said(row.try_get("email")?),
            }
        }
    };
    let mut event = SessionAuditEvent::new(action, row.try_get("_id")?, owner);
    event.reason = reason.map(str::to_string);

    let info: Option<Value> = row.try_get("additionalInfo")?;
    if let Some(sign_in) = read_session_sign_in(info.as_ref()) {
        event.sign_in_method = Some(sign_in.method.as_str().to_string());
        event.second_factor = sign_in
            .second_factor
            .map(|factor| factor.as_str().to_string());
        event.sso_provider = sign_in.sso_provider_name;
        event.sso_project_id = sign_in
            .sso_project_id
            .and_then(|id| Uuid::parse_str(&id).ok());
    }
    if kind == SessionKind::StatusPageReader && event.sso_provider.is_none() {
        // The provider that gave a reader's session is on it too, for one stored without how
        // its reader signed in.
        let saml: Option<String> = row.try_get("samlProvider")?;
        let oidc: Option<String> = row.try_get("oidcProvider")?;
        let method = if saml.is_some() {
            Some(SignInMethod::Saml)
        } else {
            oidc.as_ref().map(|_| SignInMethod::OpenIdConnect)
        };
        event.sign_in_method = event
            .sign_in_method
            .or(method.map(|method| method.as_str().to_string()));
        event.sso_provider = said(saml.or(oidc));
    }

    let origin = |key: &str| {
        said(
            info.as_ref()
                .and_then(|info| info.get(key))
                .and_then(Value::as_str)
                .map(str::to_string),
        )
    };
    event.device = match origin("signInDevice") {
        Some(device) => Some(device),
        None => described_device(row.try_get("userAgent")?),
    };
    event.location = origin("signInLocation");
    let is_signed_out_from = signed_out_from
        .filter(|_| action == SessionAuditAction::SignOut)
        .map(str::to_string);
    event.ip_address = said(is_signed_out_from.or(row.try_get("ipAddress")?));

    if has_ended {
        event.signed_in_at = row.try_get("createdAt")?;
        event.last_active_at = row.try_get("lastActiveAt")?;
        // A refresh token that ran out did when it expired, which can be before the moment it
        // was noticed. The server's session lengths are not read here: an entry about one of
        // those says why it ended, and no moment.
        if revoked_reason.as_deref() == Some("Refresh token expired") {
            let expired_at: Option<DateTime<Utc>> = row.try_get("refreshTokenExpiresAt")?;
            event.ended_at = expired_at.map(|at| at.min(Utc::now()));
        }
    }
    Ok(Some(event))
}

/// A device in a few words ("Chrome 130 on macOS"), read off a `User-Agent`: only words
/// OneUptime spells out, never the text a client wrote.
fn described_device(user_agent: Option<String>) -> Option<String> {
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::USER_AGENT,
        HeaderValue::from_str(&user_agent?).ok()?,
    );
    UserAgentDevice::describe_request(&headers)
}

/// The hooks recording the ends of the sessions a write of their table revokes
/// (`onBeforeUpdate` and `onUpdateSuccess`): those live before it.
#[derive(Debug, Clone, Copy)]
pub struct SessionEndsAuditHooks {
    kind: SessionKind,
}

impl SessionEndsAuditHooks {
    /// The hooks of `kind`'s table.
    pub const fn new(kind: SessionKind) -> Self {
        Self { kind }
    }
}

/// The sessions a revocation is about to end.
struct EndingSessions(HashSet<Uuid>);

#[async_trait]
impl ModelHooks for SessionEndsAuditHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.get("isRevoked") != Some(&Value::Bool(true))
            || ctx.service.audit_emitter().is_none()
        {
            return Ok(OnUpdate::new(update_by));
        }
        let select = Map::from_iter(
            ["_id", "isRevoked"]
                .into_iter()
                .map(|column| (column.to_string(), Value::Bool(true))),
        );
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        // One revoked already ended before, and its end was recorded then.
        let ending = rows
            .iter()
            .filter(|row| row.get("isRevoked") != Some(&Value::Bool(true)))
            .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(EndingSessions(ending)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(EndingSessions(ending)) = on_update.carry_forward.take::<EndingSessions>() else {
            return Ok(());
        };
        if let (Some(pool), Some(recorder)) =
            (ctx.service.primary_pool(), ctx.service.audit_emitter())
        {
            let ended: Vec<Uuid> = updated_ids
                .iter()
                .copied()
                .filter(|id| ending.contains(id))
                .collect();
            SessionAudit::new(pool.clone(), recorder)
                .ended(self.kind, &ended, None)
                .await;
        }
        Ok(())
    }
}

/// Registers the hooks recording the ends of sessions a write through the API, a hook or a job
/// revokes.
pub fn register_session_audit_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for kind in [SessionKind::User, SessionKind::StatusPageReader] {
        registry.register_additional(kind.table(), Arc::new(SessionEndsAuditHooks::new(kind)))?;
    }
    Ok(())
}
