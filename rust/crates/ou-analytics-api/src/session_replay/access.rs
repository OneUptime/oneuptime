//! Who may read which application's session replays.
//!
//! A recording belongs to the RUM application that captured it, and so do the people in it. Every
//! session replay and product analytics route therefore holds its caller to the applications
//! their permissions reach - by labels, by who owns them, less those a block takes away - and not
//! only to the project (the guards and access checks of Node's `TelemetryAPI.ts`). The caller's
//! permissions are weighed as they are now, on every request.

use super::*;
use crate::read_scope::{PgResourceScopeStore, ReadGrants, ResourceKinds};
use crate::telemetry_api::{refused_as_nodes_guard, AUTHENTICATION_REQUIRED_MESSAGE};
use ou_db_pg::{HeldPermissions, PlanType};
use ou_wire::ExceptionCode;

/// Who may list an application's sessions and read its product analytics
/// (`SESSION_REPLAY_LIST_PERMISSIONS`).
pub(crate) const SESSION_REPLAY_LIST_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "TelemetryAdmin",
    "ReadRumSessionReplay",
    "ReadRumSessionReplayPayload",
];

/// Who may ask what the sessions of an audit page were (`SESSION_REPLAY_SUMMARY_PERMISSIONS`):
/// those who may list them, and those who may read who watched them.
pub(super) const SESSION_REPLAY_SUMMARY_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "TelemetryAdmin",
    "ReadRumSessionReplay",
    "ReadRumSessionReplayPayload",
    "ReadRumSessionReplayAudit",
];

/// Who may ask which application recorded a session (`SESSION_REPLAY_RESOLVE_PERMISSIONS`): every
/// reader of the logs, traces and exceptions that name one. Those who may not list sessions are
/// answered with none.
pub(super) const SESSION_REPLAY_RESOLVE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "TelemetryAdmin",
    "ReadRumSessionReplay",
    "ReadRumSessionReplayPayload",
    "ProjectMember",
    "Viewer",
    "TelemetryMember",
    "TelemetryViewer",
    "ReadTelemetryServiceLog",
    "ReadTelemetryServiceTraces",
    "ReadTelemetryException",
];

/// Who may watch a recording, and see who else did (`SESSION_REPLAY_PAYLOAD_PERMISSIONS`).
pub(super) const SESSION_REPLAY_PAYLOAD_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "TelemetryAdmin",
    "ReadRumSessionReplayPayload",
];

/// Who may see who a signed-in user is (`SESSION_REPLAY_IDENTITY_PERMISSIONS`): narrower than
/// watching, without `TelemetryAdmin`.
const SESSION_REPLAY_IDENTITY_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "ReadRumSessionReplayPayload",
];

/// Who may have a named person's next session recorded (`requireSessionReplayTargetAccess`): those
/// who may edit the application, not those who may only watch.
pub(super) const SESSION_REPLAY_TARGET_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "TelemetryAdmin",
    "EditRumApplication",
];

/// What to ask for to see who a signed-in user is, by the title the roles screen gives it
/// (`ASK_FOR_SESSION_REPLAY_IDENTITY`).
pub(crate) const ASK_FOR_SESSION_REPLAY_IDENTITY: &str =
    "Ask a Project Admin for the \"Watch Session Replays\" permission.";

const NO_APPLICATION_ACCESS: &str =
    "You do not have access to session replays for this application.";

/// The player tells these apart by the word before the colon.
pub(super) const NO_SUCH_SESSION: &str =
    "not-found: No session replay exists with this id in this project.";
const SESSION_ERASED: &str =
    "erased: This recording was erased by a data subject request and cannot be played back.";

const SESSION_UNDER_SEVERAL_APPLICATIONS: &str = "This session id was recorded under more than one application in this project. Open it from the session list of the application you want to watch, which passes rumApplicationId to choose the recording.";

/// The set of a project's erased sessions (`getErasedSessionsKey`), as `ou-telemetry-jobs` writes
/// it.
const ERASED_SESSIONS_KEY_PREFIX: &str = "replay:erased:";

/// Someone a session replay route let in, and the project they read.
#[derive(Debug)]
pub(crate) struct ReplayReader {
    caller: CallerContext,
    project_id: String,
    held: HeldPermissions,
}

/// A RUM application its reader may reach.
#[derive(Debug)]
pub(crate) struct ReplayApplication {
    /// Its id, in lower case.
    pub(crate) id: String,
    /// How many months its product analytics are kept, when it says.
    pub(crate) product_analytics_retention_in_months: Option<i32>,
    label_ids: Vec<String>,
}

/// What is left of a session whose recording is past its retention.
struct ExpiredSession {
    rum_application_id: String,
    started_at: DateTime<Utc>,
    expired_at: DateTime<Utc>,
}

impl ReplayReader {
    /// Lets in a caller who holds one of `permissions` in the project the request names, for some
    /// of its applications at least, on a plan that has session replay. Which applications is
    /// for the route to ask, once it knows the one it reads.
    ///
    /// A block with no labels on any of `permissions` refuses, whatever else is held, and no
    /// permission outside the list stands in for one (`UserMiddleware.requirePermission`).
    pub(crate) async fn admit(
        state: &AnalyticsApiState,
        request: &RequestCaller,
        raw_body: &Value,
        permissions: &[&str],
    ) -> Result<Self, AnalyticsApiError> {
        let caller = request.caller(Some(raw_body)).await?;
        if caller.is_anonymous() {
            return Err(AnalyticsApiError::NotAuthenticated(
                AUTHENTICATION_REQUIRED_MESSAGE.into(),
            ));
        }
        let is_admin = caller.is_root || caller.is_master_admin;
        let Some(project_id) = caller
            .tenant_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToString::to_string)
        else {
            return Err(if is_admin {
                AnalyticsApiError::BadData("Invalid Project ID".into())
            } else {
                AnalyticsApiError::NotAuthorized(
                    "Project ID is required to access this resource.".into(),
                )
            });
        };
        let held = held_permissions_for_caller(&caller, Some(&project_id));
        let reader = Self {
            caller,
            project_id,
            held,
        };
        if !is_admin && reader.is_refused(permissions) {
            return Err(refused_as_nodes_guard(&reader.caller));
        }
        assert_session_replay_plan(state, &reader.caller)?;
        Ok(reader)
    }

    /// The project read.
    pub(crate) fn project_id(&self) -> &str {
        &self.project_id
    }

    /// The person reading, when it is one and not an API key.
    pub(super) fn user_id(&self) -> Option<Uuid> {
        self.caller
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
    }

    /// The API key reading, when it is no person.
    pub(super) fn api_key_id(&self) -> Option<Uuid> {
        let key = self.caller.api_key.as_deref()?;
        let key = Uuid::parse_str(key.trim()).ok()?;
        self.user_id().is_none().then_some(key)
    }

    /// The application `rum_application_id`, when `permissions` reach it. One that is not in this
    /// project is refused in the words of one out of reach, so nobody finds out which exist
    /// (`assertSessionReplayApplicationAccess`).
    pub(crate) async fn application(
        &self,
        state: &AnalyticsApiState,
        rum_application_id: &str,
        permissions: &[&str],
    ) -> Result<ReplayApplication, AnalyticsApiError> {
        if let Some(application) = self.load_application(state, rum_application_id).await? {
            if self.reaches(state, &application, permissions).await? {
                return Ok(application);
            }
        }
        Err(AnalyticsApiError::NotAuthorized(
            NO_APPLICATION_ACCESS.into(),
        ))
    }

    /// Whether the reader may see who the signed-in users of `application` are
    /// (`canReadIdentifiedUserLabel`). Holding the permission for another application is not
    /// enough; not holding it leaves the names out rather than refusing the read.
    pub(crate) async fn can_read_identity(
        &self,
        state: &AnalyticsApiState,
        application: &ReplayApplication,
    ) -> Result<bool, AnalyticsApiError> {
        self.reaches(state, application, SESSION_REPLAY_IDENTITY_PERMISSIONS)
            .await
    }

    /// Whether the reader may list the sessions of `application`
    /// (`canReadSessionReplayListMetadata`).
    pub(super) async fn can_list_sessions(
        &self,
        state: &AnalyticsApiState,
        application: &ReplayApplication,
    ) -> Result<bool, AnalyticsApiError> {
        self.reaches(state, application, SESSION_REPLAY_LIST_PERMISSIONS)
            .await
    }

    /// The applications whose sessions the reader may list, or `None` when they may list none, for
    /// a read that has no one application to ask about (`resolveAccessibleRumApplicationIds`).
    pub(super) async fn listable_applications(
        &self,
        state: &AnalyticsApiState,
    ) -> Result<Option<TelemetryReadScope>, AnalyticsApiError> {
        if self.reads_every_application(SESSION_REPLAY_LIST_PERMISSIONS) {
            return Ok(Some(TelemetryReadScope::unrestricted()));
        }
        if self.is_refused(SESSION_REPLAY_LIST_PERMISSIONS) {
            return Ok(None);
        }
        let Some(pool) = state.pg_pool() else {
            return Ok(None);
        };
        let scope = ResourceKinds::only("RumApplication")
            .in_reach(
                &PgResourceScopeStore::new(pool.clone()),
                &self.project_id,
                self.caller.user_id.as_deref(),
                &self.grants(SESSION_REPLAY_LIST_PERMISSIONS),
            )
            .await?;
        Ok((scope.readable_ids != Some(Vec::new())).then_some(scope))
    }

    /// The application that recorded `session_id`, when the reader may watch its recordings
    /// (`resolveAuthorizedSession`). It is the one the session's own header names, never the one
    /// the request does: `requested` only picks between the applications of an id that was
    /// recorded under several.
    pub(super) async fn session_application(
        &self,
        state: &AnalyticsApiState,
        session_id: &str,
        requested: Option<&str>,
    ) -> Result<ReplayApplication, AnalyticsApiError> {
        let mut stmt = Statement::from_sql("SELECT toString(rumApplicationId) AS sessionApp FROM ");
        self.push_session(&mut stmt, state, session_id, requested);
        stmt.push_sql(" AND retentionDate >= now() GROUP BY rumApplicationId LIMIT 2");
        let rows = state
            .client
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await?;
        if rows.len() > 1 {
            return Err(AnalyticsApiError::BadData(
                SESSION_UNDER_SEVERAL_APPLICATIONS.into(),
            ));
        }
        let Some(recorded_under) = rows
            .first()
            .and_then(Value::as_object)
            .map(|row| json_str(row, "sessionApp"))
        else {
            return Err(self
                .explain_missing_session(state, session_id, requested)
                .await?);
        };
        self.application(state, &recorded_under, SESSION_REPLAY_PAYLOAD_PERMISSIONS)
            .await
    }

    /// Why `session_id` has nothing to play. When it expired is said only to those who may watch
    /// the application it was recorded under: to anyone else the session does not exist
    /// (`explainMissingSession`).
    async fn explain_missing_session(
        &self,
        state: &AnalyticsApiState,
        session_id: &str,
        requested: Option<&str>,
    ) -> Result<AnalyticsApiError, AnalyticsApiError> {
        let expired = self.expired_session(state, session_id, requested).await?;
        if let Some(expired) = &expired {
            if !self.may_know_of(state, &expired.rum_application_id).await? {
                return Ok(AnalyticsApiError::NotFound(NO_SUCH_SESSION.into()));
            }
        }
        if is_session_erased(state, &self.project_id, session_id).await {
            return Ok(AnalyticsApiError::NotFound(SESSION_ERASED.into()));
        }
        Ok(AnalyticsApiError::NotFound(match expired {
            Some(expired) => expired_message(&expired),
            None => NO_SUCH_SESSION.to_string(),
        }))
    }

    /// Whether the reader may watch the recordings of an application that may be gone by now, as
    /// a session past its retention can outlive it (`isApplicationInSessionReplayScopeById`).
    async fn may_know_of(
        &self,
        state: &AnalyticsApiState,
        rum_application_id: &str,
    ) -> Result<bool, AnalyticsApiError> {
        if rum_application_id.is_empty()
            || self.reads_every_application(SESSION_REPLAY_PAYLOAD_PERMISSIONS)
        {
            return Ok(true);
        }
        let Some(application) = self.load_application(state, rum_application_id).await? else {
            return Ok(false);
        };
        self.reaches(state, &application, SESSION_REPLAY_PAYLOAD_PERMISSIONS)
            .await
    }

    /// What is left of a session past its retention, until ClickHouse drops it
    /// (`getExpiredSessionInfo`).
    async fn expired_session(
        &self,
        state: &AnalyticsApiState,
        session_id: &str,
        requested: Option<&str>,
    ) -> Result<Option<ExpiredSession>, AnalyticsApiError> {
        let mut stmt = Statement::from_sql(
            "SELECT toString(rumApplicationId) AS sessionApp, \
             toFloat64(toUnixTimestamp(max(retentionDate))) * 1000 AS expiredAtMs, \
             toFloat64(toUnixTimestamp64Milli(min(startTime))) AS startedAtMs FROM ",
        );
        self.push_session(&mut stmt, state, session_id, requested);
        stmt.push_sql(" GROUP BY rumApplicationId ORDER BY expiredAtMs DESC LIMIT 1");
        let rows = state
            .client
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await?;
        Ok(rows.first().and_then(Value::as_object).and_then(|row| {
            let at = |key: &str| Utc.timestamp_millis_opt(json_i64(row, key)).single();
            Some(ExpiredSession {
                rum_application_id: json_str(row, "sessionApp"),
                started_at: at("startedAtMs")?,
                expired_at: at("expiredAtMs")?,
            })
        }))
    }

    /// `RumSessionV1`'s rows for `session_id` in the reader's project, under `requested` alone
    /// when the request named an application.
    fn push_session(
        &self,
        stmt: &mut Statement,
        state: &AnalyticsApiState,
        session_id: &str,
        requested: Option<&str>,
    ) {
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".RumSessionV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.project_id.clone());
        stmt.push_sql(" AND sessionId = ");
        stmt.push_text_param(session_id, ParamOptions::plain());
        if let Some(rum_application_id) = requested {
            stmt.push_sql(" AND rumApplicationId = ");
            stmt.push_param(ChParamType::String, rum_application_id.to_string());
        }
    }

    /// What the reader's rows grant and block under `permissions`.
    fn grants(&self, permissions: &[&str]) -> ReadGrants {
        ReadGrants::of_permissions(
            &self.held,
            |permission| permissions.contains(&permission),
            |permission| permissions.contains(&permission),
        )
    }

    /// Whether the reader's rows grant none of `permissions`, or block one of them outright.
    fn is_refused(&self, permissions: &[&str]) -> bool {
        self.held.find_table_wide_block(permissions).is_some()
            || !self.held.is_granted_any(permissions, None)
    }

    /// Whether `permissions` reach every application of the project, whichever it has. A run that
    /// reads for others holds none of them: it watches nobody's session.
    fn reads_every_application(&self, permissions: &[&str]) -> bool {
        if self.caller.reads_everything() {
            return true;
        }
        let grants = self.grants(permissions);
        !self.is_refused(permissions)
            && grants.is_project_wide
            && grants.blocked_label_ids.is_empty()
    }

    /// Whether `permissions` reach `application`.
    async fn reaches(
        &self,
        state: &AnalyticsApiState,
        application: &ReplayApplication,
        permissions: &[&str],
    ) -> Result<bool, AnalyticsApiError> {
        if self.reads_every_application(permissions) {
            return Ok(true);
        }
        if self.is_refused(permissions) {
            return Ok(false);
        }
        // Labels and owners are in PostgreSQL: without it, a grant limited to some reaches none.
        let Some(pool) = state.pg_pool() else {
            return Ok(false);
        };
        ResourceKinds::only("RumApplication")
            .reaches(
                &PgResourceScopeStore::new(pool.clone()),
                (&self.project_id, self.caller.user_id.as_deref()),
                &self.grants(permissions),
                &application.id,
                &application.label_ids,
            )
            .await
    }

    /// The project's application `rum_application_id`, or `None` when it has none by that id. An
    /// install without PostgreSQL keeps no applications, and says so by knowing nothing of it.
    async fn load_application(
        &self,
        state: &AnalyticsApiState,
        rum_application_id: &str,
    ) -> Result<Option<ReplayApplication>, AnalyticsApiError> {
        let Some(pool) = state.pg_pool() else {
            return Ok(Some(ReplayApplication {
                id: rum_application_id.to_ascii_lowercase(),
                product_analytics_retention_in_months: None,
                label_ids: Vec::new(),
            }));
        };
        let (Ok(application), Ok(project)) = (
            Uuid::parse_str(rum_application_id),
            Uuid::parse_str(&self.project_id),
        ) else {
            return Ok(None);
        };
        // A deleted label is on nothing, as every other read of labels has it.
        let row: Option<(Option<i32>, Vec<String>)> = sqlx::query_as(
            r#"SELECT a."productAnalyticsRetentionInMonths",
                      ARRAY(SELECT j."labelId"::text
                            FROM "RumApplicationLabel" j
                            INNER JOIN "Label" l
                              ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                            WHERE j."rumApplicationId" = a."_id")
               FROM "RumApplication" a
               WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
        )
        .bind(application)
        .bind(project)
        .fetch_optional(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("RumApplication lookup failed: {e}")))?;
        Ok(row.map(
            |(product_analytics_retention_in_months, label_ids)| ReplayApplication {
                id: application.to_string(),
                product_analytics_retention_in_months,
                label_ids,
            },
        ))
    }
}

/// When an expired session was let go, in the words the player reads the date and the retention
/// from.
fn expired_message(expired: &ExpiredSession) -> String {
    let kept_ms = (expired.expired_at - expired.started_at).num_milliseconds() as f64;
    let retention_days = ((kept_ms / 86_400_000.0).round() as i64).max(1);
    format!(
        "expired: This recording expired on {} under the application's {retention_days}-day retention. Its session signals may still be available from logs, traces and exceptions.",
        expired.expired_at.to_rfc3339_opts(SecondsFormat::Millis, true)
    )
}

/// Whether a data subject request erased the session (`isSessionErased`). A cache that cannot
/// answer cannot tell, and what the session's own rows say is answered instead.
async fn is_session_erased(state: &AnalyticsApiState, project_id: &str, session_id: &str) -> bool {
    let cache = state.cache.backend();
    let key = format!("{ERASED_SESSIONS_KEY_PREFIX}{project_id}");
    match cache.as_valkey() {
        Some(valkey) => valkey
            .set_members(&key)
            .await
            .is_ok_and(|erased| erased.iter().any(|id| id == session_id)),
        // One process, one cache: a key for each session.
        None => cache
            .get(&format!("{key}:{session_id}"))
            .await
            .is_ok_and(|erased| erased.is_some()),
    }
}

/// Holds session replay to the plan it is sold with when billing is on
/// (`assertSessionReplayPlan`).
fn assert_session_replay_plan(
    state: &AnalyticsApiState,
    caller: &CallerContext,
) -> Result<(), AnalyticsApiError> {
    if caller.is_root || caller.is_master_admin || !state.is_billing_enabled() {
        return Ok(());
    }
    if caller.effective_is_subscription_unpaid() {
        return Err(AnalyticsApiError::Refused(
            ExceptionCode::PaymentRequiredException,
            "Your subscription is unpaid. Please update your billing information.".to_string(),
        ));
    }
    match caller.effective_current_plan() {
        Some(plan) if plan.satisfies(PlanType::Growth) => Ok(()),
        Some(_) => Err(AnalyticsApiError::Refused(
            ExceptionCode::PaymentRequiredException,
            "Please upgrade your plan to Growth to access session replay.".to_string(),
        )),
        None => Err(AnalyticsApiError::NotAuthorized(
            "Unable to verify your project's billing plan.".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::ReadAudience;

    fn reader(caller: CallerContext) -> ReplayReader {
        let project_id = caller.tenant_id.clone().unwrap_or_default();
        ReplayReader {
            held: held_permissions_for_caller(&caller, Some(&project_id)),
            project_id,
            caller,
        }
    }

    #[test]
    fn a_run_that_reads_for_others_watches_nobodys_session() {
        let oneuptime = CallerContext::root(Uuid::nil().to_string());
        for permissions in [
            SESSION_REPLAY_LIST_PERMISSIONS,
            SESSION_REPLAY_PAYLOAD_PERMISSIONS,
            SESSION_REPLAY_IDENTITY_PERMISSIONS,
        ] {
            assert!(reader(oneuptime.clone()).reads_every_application(permissions));
            let for_others = reader(CallerContext {
                interaction_props: Some(ReadAudience::of_project(Uuid::nil()).read_props()),
                ..oneuptime.clone()
            });
            assert!(!for_others.reads_every_application(permissions));
            assert!(for_others.is_refused(permissions));
        }
    }
}
