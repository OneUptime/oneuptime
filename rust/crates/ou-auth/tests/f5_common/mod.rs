//! Shared harness of the `f5_*` integration suites: an Identity router over the
//! in-memory store and challenge store, with a fetcher that answers nothing.
#![allow(dead_code)]

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use bytes::Bytes;
use chrono::Utc;
use http::HeaderMap;
use http_body_util::BodyExt;
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::oidc::{OidcHttpFetcher, OidcHttpResponse};
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::router::{
    build_identity_router, IdentityAppState, InMemoryIdentityStore, PrivateResourceKind,
    PrivateUserRecord, UserRecord,
};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const SECRET: &str = "f5-operator-encryption-secret-0123456789";
pub const HOST: &str = "oneuptime.example.com";

/// A fetcher for routes that never reach out.
#[derive(Debug, Default)]
pub struct NoFetcher;

#[async_trait]
impl OidcHttpFetcher for NoFetcher {
    async fn fetch(
        &self,
        _method: Method,
        url: &str,
        _headers: HeaderMap,
        _body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        Err(AuthError::NotFound(format!(
            "no fetches in this suite: {url}"
        )))
    }
}

pub struct App {
    pub router: axum::Router,
    pub state: Arc<IdentityAppState>,
    pub store: Arc<InMemoryIdentityStore>,
    pub challenges: Arc<InMemoryChallengeStore>,
}

impl App {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_config(AuthConfig::new(HOST, HttpProtocol::Https, SECRET))
    }

    pub fn with_config(cfg: AuthConfig) -> Result<Self, Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryIdentityStore::new());
        let challenges = Arc::new(InMemoryChallengeStore::new());
        let state = Arc::new(IdentityAppState::new(
            cfg,
            store.clone(),
            challenges.clone(),
            Arc::new(NoFetcher),
        )?);
        Ok(Self {
            router: build_identity_router(state.clone()),
            state,
            store,
            challenges,
        })
    }

    pub async fn send(
        &self,
        req: Request<Body>,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let resp = self.router.clone().oneshot(req).await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
        Ok((status, headers, bytes))
    }

    pub async fn post(
        &self,
        uri: &str,
        body: Value,
        headers: &[(&str, &str)],
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let (status, hdrs, bytes) = self
            .send(builder.body(Body::from(serde_json::to_vec(&body)?))?)
            .await?;
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, hdrs, value))
    }

    pub async fn get(
        &self,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let mut builder = Request::builder().method(Method::GET).uri(uri);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        self.send(builder.body(Body::empty())?).await
    }
}

/// A verified, unblocked account with `password`.
pub fn user(email: &str, password: &str) -> Result<UserRecord, AuthError> {
    let salt = PasswordHash::generate_salt();
    Ok(UserRecord {
        id: Uuid::new_v4().to_string(),
        email: email.to_string(),
        name: "Test User".to_string(),
        timezone: None,
        profile_pic_id: None,
        password_hash: PasswordHash::hash(password, &salt, SECRET)?,
        password_salt: Some(salt),
        is_password_generated: false,
        is_email_verified: true,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: false,
        totp_secret: None,
        pending_totp_secret: None,
        backup_code_hashes: Vec::new(),
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    })
}

/// A private user of `kind`'s resource `resource_id` with `password`.
pub fn private_user(
    kind: PrivateResourceKind,
    resource_id: &str,
    email: &str,
    password: &str,
) -> Result<PrivateUserRecord, AuthError> {
    let salt = PasswordHash::generate_salt();
    Ok(PrivateUserRecord {
        id: Uuid::new_v4().to_string(),
        kind,
        resource_id: resource_id.to_string(),
        email: email.to_string(),
        password_hash: PasswordHash::hash(password, &salt, SECRET)?,
        password_salt: Some(salt),
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    })
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    u64::try_from(Utc::now().timestamp()).unwrap_or_default()
}

/// The `Cookie` header a browser sends back after `headers`' `Set-Cookie`s.
pub fn cookies_of(headers: &HeaderMap) -> String {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ")
}
