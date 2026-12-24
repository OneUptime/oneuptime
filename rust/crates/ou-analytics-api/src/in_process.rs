//! The analytics routes asked by the server itself, for somebody it has told apart already:
//! OneUptime AI's tools, reading for the person who asks it or for a run of its own. They are the
//! routes the dashboard reads, so an answer is held to the asker's project, permissions, labels
//! and owners where every other answer is.
//!
//! Who asks goes with the request as an extension. Only this process can add one, and only the
//! routes here read it: the server's own tell a caller apart by the request's credential alone
//! ([`AuthenticatedCallers`](crate::caller::AuthenticatedCallers)).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::request::Parts;
use axum::http::{header, Method, Request};
use axum::Router;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::InteractionProps;
use ou_schema_ir::ChTableDescriptor;
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt as _;

use crate::caller::{caller_of, CallerResolver};
use crate::read_scope::{PgResourceScopeStore, ReadScopes};
use crate::scope::{CallerContext, OperationKind};
use crate::{analytics_router, AnalyticsApiError, AnalyticsApiState};

/// The biggest answer of a route that is read.
const ANSWER_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Who a request made in this process is for.
#[derive(Clone)]
pub(crate) struct Asker(Arc<InteractionProps>);

/// Tells a caller apart by the [`Asker`] its request carries, and by nothing else.
struct NamedAskers(ReadScopes);

#[async_trait]
impl CallerResolver for NamedAskers {
    async fn resolve_caller(
        &self,
        request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let asker = request.extensions.get::<Asker>().ok_or_else(|| {
            AnalyticsApiError::NotAuthenticated("The request names nobody it is for.".to_string())
        })?;
        Ok(caller_of(&asker.0))
    }

    async fn scope_to_table(
        &self,
        caller: CallerContext,
        table: &ChTableDescriptor,
        op: OperationKind,
    ) -> Result<CallerContext, AnalyticsApiError> {
        self.0.scope_to_table(caller, table, op).await
    }

    fn pg_pool(&self) -> Option<&PgPool> {
        self.0.pg_pool()
    }
}

/// The analytics routes, for askers this process names.
#[derive(Clone)]
pub struct AnalyticsReads {
    router: Router,
    state: Arc<AnalyticsApiState>,
}

/// The routes hold the server's keys: nothing of them is printed.
impl fmt::Debug for AnalyticsReads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnalyticsReads").finish_non_exhaustive()
    }
}

/// Who may read what, looked up in `pool`.
fn askers_in(pool: &PgPool) -> Arc<dyn CallerResolver> {
    let store = PgResourceScopeStore::new(pool.clone());
    Arc::new(NamedAskers(ReadScopes::new(Arc::new(store))))
}

impl AnalyticsReads {
    /// The routes of a server's `state`: its ClickHouse, its cache and its keys. Who may read
    /// what is looked up in `pool`.
    pub fn of(state: &AnalyticsApiState, pool: &PgPool) -> Self {
        let mut state = state.clone();
        state.callers = askers_in(pool);
        Self::reading(state)
    }

    /// The routes over `client` and `pool` alone, with nothing else of a server's.
    pub fn over_stores(client: ClickHouseClient, pool: &PgPool) -> Self {
        Self::reading(AnalyticsApiState::new(client, askers_in(pool)).with_pg_pool(pool.clone()))
    }

    fn reading(state: AnalyticsApiState) -> Self {
        let state = Arc::new(state);
        Self {
            router: analytics_router(Arc::clone(&state)),
            state,
        }
    }

    /// What the routes read, for a read none of them makes: it holds itself to what its asker may
    /// read ([`AnalyticsApiState::read_scope_for`]).
    pub fn state(&self) -> &AnalyticsApiState {
        &self.state
    }

    /// What the route `path`, such as `/telemetry/logs/histogram`, answers `asker` for `body`:
    /// its status code and its JSON (`null` when it has none). An `Err` is a request that could
    /// not be made at all.
    pub async fn post(
        &self,
        asker: &InteractionProps,
        path: &str,
        body: &Value,
    ) -> Result<(u16, Value), String> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .map_err(|error| error.to_string())?;
        request
            .extensions_mut()
            .insert(Asker(Arc::new(asker.clone())));
        let answer = match self.router.clone().oneshot(request).await {
            Ok(answer) => answer,
            Err(never) => match never {},
        };
        let status = answer.status().as_u16();
        let bytes = to_bytes(answer.into_body(), ANSWER_LIMIT_BYTES)
            .await
            .map_err(|error| error.to_string())?;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Ok((status, body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caller::AuthenticatedCallers;
    use axum::http::StatusCode;
    use ou_base_api::InMemoryAuthResolver;
    use ou_db_ch::ClickHouseConfig;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Stores that nothing can be read from.
    fn no_stores() -> Result<(ClickHouseClient, PgPool), Box<dyn std::error::Error>> {
        Ok((
            ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?,
            PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/none")?,
        ))
    }

    #[tokio::test]
    async fn a_request_that_names_nobody_is_for_nobody() -> TestResult {
        let (client, pool) = no_stores()?;
        let reads = AnalyticsReads::over_stores(client, &pool);
        let path = "/telemetry/logs/histogram";
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer somebody")
            .header("tenantid", "7a120000-0000-4000-8000-000000000001")
            .body(Body::from("{}"))?;
        let answer = reads.router.clone().oneshot(request).await?;
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);

        // One that is for OneUptime itself is asked of the store, which cannot be reached.
        let oneuptime = InteractionProps {
            tenant_id: Some("7a120000-0000-4000-8000-000000000001".to_owned()),
            ..InteractionProps::root()
        };
        let (status, body) = reads.post(&oneuptime, path, &json!({})).await?;
        assert!(status >= 500, "{status}: {body}");
        Ok(())
    }

    #[tokio::test]
    async fn the_servers_own_routes_take_nobodys_word_for_who_asks() -> TestResult {
        let (_, pool) = no_stores()?;
        let callers = AuthenticatedCallers::new(
            Arc::new(InMemoryAuthResolver::new("a secret of the tests")),
            Arc::new(PgResourceScopeStore::new(pool)),
        );
        let (mut parts, ()) = Request::new(()).into_parts();
        parts
            .extensions
            .insert(Asker(Arc::new(InteractionProps::root())));
        let is_somebody = callers
            .resolve_caller(&parts, None)
            .await
            .is_ok_and(|caller| {
                caller.is_root || caller.is_master_admin || caller.user_id.is_some()
            });
        assert!(!is_somebody);
        Ok(())
    }
}
