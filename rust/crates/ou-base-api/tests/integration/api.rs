//! The API as the instance's master key asks it: no permission of a project stands in its way.

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{BaseApiConfig, BaseApiRouter, InMemoryAuthResolver};
use ou_db_pg::{PgExecutor, PgServiceConfig};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MASTER_KEY: Uuid = Uuid::from_u128(0x7777_7777_7777_4777_8777_7777_7777_7777);

pub(crate) struct Api(Router);

impl Api {
    pub(crate) fn over(executor: Arc<dyn PgExecutor>) -> Self {
        let resolver = InMemoryAuthResolver::new("asked-with-the-master-key");
        resolver.set_master_api_key(MASTER_KEY, Some(Uuid::nil().to_string()));
        Self(BaseApiRouter::build(BaseApiConfig {
            executor,
            auth_resolver: Arc::new(resolver),
            service_config: PgServiceConfig::default(),
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        }))
    }

    /// `body` as it is written: `10.0` is not `10` yet.
    pub(crate) async fn ask(
        &self,
        method: Method,
        path: &str,
        body: &str,
    ) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("apikey", MASTER_KEY.to_string())
            .body(Body::from(body.to_string()))?;
        let answer = self.0.clone().oneshot(request).await?;
        let status = answer.status();
        let bytes = answer.into_body().collect().await?.to_bytes();
        let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, answer))
    }
}
