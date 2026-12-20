//! A route this server serves of the ones it once refused: what it asks of its caller first, what
//! its work starts from, and how it answers.
//!
//! Each asks first what Node asked of its caller - signed in, of the project, holding one of the
//! product's permissions for the kind of route it is - with the checks the routes not served yet
//! are refused by ([`crate::unserved`]), so a route that starts being served goes on refusing the
//! same callers in the same words.

use crate::service_map_details::{request_id_of, wire_answer};
use crate::state::{CallerPrincipal, PlatformDomainState};
use crate::unserved::Unserved;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::ProjectLlm;
use ou_base_api::router::route_error_answer;
use ou_database_agent::js::is_js_uuid;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::trial_features::{assert_may_use, TrialFeatureGate, TrialHeldBackFeature};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgService};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_model_hooks::DashboardUrl;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a route's work starts from, once its caller may ask for it.
pub(crate) struct Call {
    /// The records' service, hooks and all.
    pub(crate) service: Arc<PgService>,
    /// The database.
    pub(crate) pool: PgPool,
    /// The caller.
    pub(crate) props: InteractionProps,
    /// The caller, as their grants in the project say.
    pub(crate) principal: CallerPrincipal,
    /// The project.
    pub(crate) project_id: Uuid,
    /// The `:id` of the path.
    pub(crate) id: String,
    /// The request's body; nothing when it is not JSON.
    pub(crate) body: Value,
    /// Now.
    pub(crate) now: DateTime<Utc>,
    /// The encryption secret, and the one before it.
    pub(crate) secrets: (String, Option<String>),
    /// The telemetry database, once one is connected.
    pub(crate) clickhouse: Option<ClickHouseClient>,
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`).
    pub(crate) trial_gate: Arc<dyn TrialFeatureGate>,
    /// What the install charges for watched tables (`WatchedTableLimit`).
    pub(crate) watched_tables: crate::data_observability::watched_tables::WatchedTableBilling,
    /// Where the dashboard is, as this server links to it.
    pub(crate) dashboard: DashboardUrl,
    /// The clouds this server reaches (for reading S3 server access logs, etc.).
    pub(crate) clouds: Option<Arc<Clouds>>,
    /// Code tasks API state (for Code PR tasks, repo ranking, declared code lookup).
    pub(crate) code_tasks: Option<Arc<CodeTaskApiState>>,
    /// Project LLM client (for Explain with AI and other AI routes).
    pub(crate) project_llm: Option<Arc<dyn ProjectLlm>>,
}

impl Call {
    /// The call `guard` lets through, or its refusal of the caller.
    pub(crate) async fn begin(
        guard: &'static Unserved,
        state: &PlatformDomainState,
        headers: &RequestHeaders,
        params: &HashMap<String, String>,
        body: &Bytes,
    ) -> Result<Self, Response> {
        let body: Value = serde_json::from_slice(body).unwrap_or_default();
        if let Some(refused) = guard
            .refuse_caller_with_state(state, headers, params, &body)
            .await
        {
            return Err(refused);
        }
        let (Some(service), Some(pool)) = (state.hooked_service.clone(), state.store.pg_pool())
        else {
            return Err(guard.answer_with_state(state, headers, params, &body).await);
        };
        let props = headers
            .props()
            .map_err(IntoResponse::into_response)?
            .clone();
        let project_id = props
            .normalized_tenant_id()
            .and_then(|id| Uuid::parse_str(&id).ok());
        let (Some(project_id), Some(principal)) = (project_id, headers.principal()) else {
            return Err(failed(
                DbError::BadData("ProjectID not found.".to_string()),
                request_id_of(headers),
            ));
        };
        Ok(Self {
            service,
            pool: pool.clone(),
            props,
            principal,
            project_id,
            id: params.get("id").cloned().unwrap_or_default(),
            body,
            now: state.config.now(),
            secrets: (
                state.config.encryption_secret.clone(),
                state.config.previous_encryption_secret.clone(),
            ),
            clickhouse: state.store.clickhouse_client().cloned(),
            trial_gate: Arc::clone(&state.trial_gate),
            watched_tables: state.watched_table_billing.clone(),
            dashboard: DashboardUrl::new(
                state.config.http_protocol.trim_end_matches("://") == "https",
                state.config.host.trim(),
            ),
            clouds: state.clouds.clone(),
            code_tasks: state.code_tasks.clone(),
            project_llm: state.project_llm.clone(),
        })
    }

    /// Refuses a trial without a card on OneUptime Cloud `feature`, which has OneUptime connect
    /// to a store the project names or changes what it watches (`ou_db_pg::trial_features`), in
    /// the words that say how to get it.
    pub(crate) async fn assert_may_use(
        &self,
        feature: TrialHeldBackFeature,
    ) -> Result<(), DbError> {
        assert_may_use(
            self.trial_gate.as_ref(),
            Some(&self.project_id.to_string()),
            feature,
            &self.props,
        )
        .await
    }

    /// The path's `:id`, refused in `otherwise`'s words when it is malformed.
    pub(crate) fn path_id(&self, otherwise: &str) -> Result<Uuid, DbError> {
        Some(self.id.as_str())
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::BadData(otherwise.to_string()))
    }

    /// An id the body names, refused in `otherwise`'s words when it names none.
    pub(crate) fn body_id(&self, name: &str, otherwise: &str) -> Result<Uuid, DbError> {
        self.body
            .get(name)
            .and_then(Value::as_str)
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::BadData(otherwise.to_string()))
    }

    /// Records in the audit log a change of `table_name`'s record made round its hooks, as the
    /// caller's.
    pub(crate) async fn record_update(&self, table_name: &str, id: Uuid) -> Result<(), DbError> {
        self.service
            .record_in_audit_log(
                find_table(table_name)
                    .ok_or_else(|| DbError::Database(format!("Unknown table {table_name}")))?,
                DatabaseRequestType::Update,
                &id.to_string(),
                Some(&self.project_id.to_string()),
                &self.props,
            )
            .await;
        Ok(())
    }
}

/// An error as Node's route answers it: handed to Express's error handler (`next(err)`), which
/// answers the reason in `error` at its status - a trial without a card refused what it is held
/// back from is 402, as the API's other refusals of it are - and a failure of the database as one
/// it cannot explain, its detail kept in the log under the request's reference.
pub(crate) fn failed(error: DbError, request_id: Option<&str>) -> Response {
    wire_answer(route_error_answer(&error, request_id))
}

/// An answer, or the error its work ended with.
pub(crate) fn answer(result: Result<Value, DbError>, request_id: Option<&str>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => failed(error, request_id),
    }
}

/// A route: what it asks of its caller, and its work.
macro_rules! route {
    ($(#[$doc:meta])* $name:ident, $guard:expr, |$call:ident| $work:block) => {
        $(#[$doc])*
        async fn $name(
            ::axum::extract::State(state): ::axum::extract::State<
                ::std::sync::Arc<$crate::state::PlatformDomainState>,
            >,
            headers: $crate::RequestHeaders,
            ::axum::extract::Path(params): ::axum::extract::Path<
                ::std::collections::HashMap<String, String>,
            >,
            body: ::axum::body::Bytes,
        ) -> ::axum::response::Response {
            static GUARD: $crate::unserved::Unserved = $guard;
            let begun =
                $crate::served_route::Call::begin(&GUARD, &state, &headers, &params, &body).await;
            let $call = match begun {
                Ok(call) => call,
                Err(refused) => return refused,
            };
            $crate::served_route::answer(
                async { $work }.await,
                $crate::service_map_details::request_id_of(&headers),
            )
        }
    };
}
pub(crate) use route;

/// A route that asks OneUptime AI (`state.project_llm`): refuses as not served when the server has
/// no LLM configured, after running the same caller checks first.
macro_rules! ai_route {
    ($(#[$doc:meta])* $name:ident, $guard:expr, |$call:ident, $llm:ident| $work:block) => {
        $(#[$doc])*
        async fn $name(
            ::axum::extract::State(state): ::axum::extract::State<
                ::std::sync::Arc<$crate::state::PlatformDomainState>,
            >,
            headers: $crate::RequestHeaders,
            ::axum::extract::Path(params): ::axum::extract::Path<
                ::std::collections::HashMap<String, String>,
            >,
            body: ::axum::body::Bytes,
        ) -> ::axum::response::Response {
            static GUARD: $crate::unserved::Unserved = $guard;
            let begun =
                $crate::served_route::Call::begin(&GUARD, &state, &headers, &params, &body).await;
            let $call = match begun {
                Ok(call) => call,
                Err(refused) => return refused,
            };
            let Some($llm) = state.project_llm.clone() else {
                return GUARD
                    .answer_with_state(&state, &headers, &params, &$call.body)
                    .await;
            };
            $crate::served_route::answer(
                async { $work }.await,
                $crate::service_map_details::request_id_of(&headers),
            )
        }
    };
}
pub(crate) use ai_route;
