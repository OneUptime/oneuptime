//! Okta account containment & read-back client (`OktaResponseClient.ts`).
//!
//! - `GET    {orgUrl}/api/v1/users/{login or id}`
//! - `POST   {orgUrl}/api/v1/users/{id}/lifecycle/suspend`
//! - `POST   {orgUrl}/api/v1/users/{id}/lifecycle/unsuspend`
//! - `DELETE {orgUrl}/api/v1/users/{id}/sessions?oauthTokens=true`
//! - Read-back helpers for Response Plan checks (`read_user_state`, `read_password_changed`,
//!   `read_sessions_cleared_at`, `has_active_factor`, `list_factors`, `list_groups`, `list_roles`,
//!   `is_app_assigned`, `has_api_token`).

use super::encode_uri_component;
use crate::okta::{LogQuery, OktaClient};
use crate::response_http::{failure, send, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use chrono::{DateTime, SecondsFormat, Utc};
use http::Method;
use ou_security::log_parsers::json::JsValue;
use std::fmt;
use std::sync::Arc;
use url::Url;

/// Okta System Log event recorded when every session of a user is cleared.
pub const OKTA_SESSIONS_CLEARED_EVENT: &str = "user.session.clear";
/// Page size for reading cleared-session events.
pub const OKTA_SESSIONS_CLEARED_PAGE_SIZE: usize = 100;
/// Page size for listing a user's groups.
pub const OKTA_LIST_PAGE_SIZE: usize = 200;

/// An Okta user record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OktaUser {
    pub id: String,
    pub status: String,
    pub login: String,
}

/// Outcome of an Okta containment/undo call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OktaContainmentOutcome {
    Done,
    AlreadyDone,
}

/// One factor, group, or admin role held on an Okta user record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OktaUserObject {
    pub id: String,
    pub status: String,
    pub object_type: String,
    pub name: String,
}

/// Parses an Okta org URL into its normalized base URL without trailing slash.
pub fn build_base_url(org_url: &str) -> Result<String, ConnectorError> {
    let trimmed = org_url.trim();
    if trimmed.is_empty() {
        return Err(ConnectorError::new("Okta organization URL is required."));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| ConnectorError::new("Okta organization URL must be a valid https:// URL."))?;
    if parsed.scheme() != "https" {
        return Err(ConnectorError::new(
            "Okta organization URL must start with https://.",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ConnectorError::new(
            "Okta organization URL must not contain embedded credentials.",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ConnectorError::new(
            "Okta organization URL must not contain a query string or fragment.",
        ));
    }
    let path = parsed.path().trim_end_matches('/');
    Ok(format!("{}{path}", parsed.origin().ascii_serialization()))
}

/// A user's admin console page in Okta, when the org sits on Okta's own domains (`getOktaUserUrl`).
pub fn okta_user_url(org_url: &str, user_id: &str) -> Option<String> {
    let parsed = Url::parse(org_url.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    for suffix in [".okta.com", ".oktapreview.com", ".okta-emea.com"] {
        if let Some(prefix) = host.strip_suffix(suffix) {
            let org = prefix.strip_suffix("-admin").unwrap_or(prefix);
            if !org.is_empty()
                && org
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                let domain = suffix.trim_start_matches('.');
                return Some(format!(
                    "https://{org}-admin.{domain}/admin/user/profile/view/{}",
                    encode_uri_component(user_id)
                ));
            }
        }
    }
    None
}

fn read_text(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> String {
    obj.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn read_okta_user_object(value: &serde_json::Value) -> OktaUserObject {
    let Some(record) = value.as_object() else {
        return OktaUserObject {
            id: String::new(),
            status: String::new(),
            object_type: String::new(),
            name: String::new(),
        };
    };
    let profile = record.get("profile").and_then(serde_json::Value::as_object);
    let profile_text = |key: &str| {
        profile
            .and_then(|p| p.get(key))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned()
    };
    let object_type = {
        let t = read_text(record, "type");
        if !t.is_empty() {
            t
        } else {
            read_text(record, "factorType")
        }
    };
    let name = [
        read_text(record, "label"),
        profile_text("name"),
        profile_text("deviceName"),
        read_text(record, "provider"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();

    OktaUserObject {
        id: read_text(record, "id"),
        status: read_text(record, "status"),
        object_type,
        name,
    }
}

/// Okta Management API client for containment, undo, and read-back.
pub struct OktaResponseClient {
    base_url: String,
    api_token: String,
    transport: Arc<dyn ConnectorTransport>,
}

impl fmt::Debug for OktaResponseClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OktaResponseClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl OktaResponseClient {
    /// Builds a client for `org_url` using an SSWS `api_token`.
    ///
    /// # Errors
    ///
    /// When `org_url` is not a valid HTTP(S) URL.
    pub fn new(
        org_url: &str,
        api_token: String,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, ConnectorError> {
        let base_url = build_base_url(org_url)?;
        Ok(Self {
            base_url,
            api_token,
            transport,
        })
    }

    async fn ask(
        &self,
        step: &str,
        method: Method,
        path: &str,
    ) -> Result<HttpResponse, ConnectorError> {
        let mut req = HttpRequest::new(
            method.clone(),
            format!("{}{path}", self.base_url),
            REQUEST_TIMEOUT,
        )
        .header("Authorization", format!("SSWS {}", self.api_token))
        .header("Accept", "application/json")
        .header("Content-Type", "application/json");
        if method == Method::POST {
            req = req.json("{}".to_owned());
        }
        send(self.transport.as_ref(), req, step, &[&self.api_token]).await
    }

    async fn fetch_user(
        &self,
        login_or_id: &str,
    ) -> Result<Option<(OktaUser, serde_json::Map<String, serde_json::Value>)>, ConnectorError>
    {
        let step = "Okta user lookup";
        let resp = self
            .ask(
                step,
                Method::GET,
                &format!("/api/v1/users/{}", encode_uri_component(login_or_id)),
            )
            .await?;
        if resp.status == 404 {
            return Ok(None);
        }
        if !resp.is_success() {
            let hint = if matches!(resp.status, 401 | 403) {
                Some("The connection's API token cannot read users: create it as an admin who manages them.")
            } else {
                None
            };
            return Err(failure(step, &resp, &[&self.api_token], hint));
        }
        let body: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&resp.body_text)
                .ok()
                .and_then(|v: serde_json::Value| v.as_object().cloned())
                .unwrap_or_default();
        let id = read_text(&body, "id");
        if id.is_empty() {
            return Err(ConnectorError::new(format!(
                "{step} returned a user without an id."
            )));
        }
        let login = body
            .get("profile")
            .and_then(serde_json::Value::as_object)
            .and_then(|p| p.get("login"))
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(login_or_id)
            .to_owned();
        let user = OktaUser {
            id,
            status: read_text(&body, "status"),
            login,
        };
        Ok(Some((user, body)))
    }

    /// Finds an Okta user by login or ID, returning `Ok(None)` on 404.
    pub async fn find_user(&self, login_or_id: &str) -> Result<Option<OktaUser>, ConnectorError> {
        Ok(self.fetch_user(login_or_id).await?.map(|(user, _)| user))
    }

    /// Reads user status and `statusChanged` timestamp for Response Plan read-back.
    pub async fn read_user_state(
        &self,
        login_or_id: &str,
    ) -> Result<Option<(OktaUser, Option<DateTime<Utc>>)>, ConnectorError> {
        let Some((user, body)) = self.fetch_user(login_or_id).await? else {
            return Ok(None);
        };
        let changed = body
            .get("statusChanged")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        Ok(Some((user, changed)))
    }

    /// Reads user and `passwordChanged` timestamp.
    pub async fn read_password_changed(
        &self,
        login_or_id: &str,
    ) -> Result<Option<(OktaUser, Option<DateTime<Utc>>)>, ConnectorError> {
        let Some((user, body)) = self.fetch_user(login_or_id).await? else {
            return Ok(None);
        };
        let changed = body
            .get("passwordChanged")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        Ok(Some((user, changed)))
    }

    /// Reads the latest `user.session.clear` event for `user` in `[since, until]`.
    pub async fn read_sessions_cleared_at(
        &self,
        user: &OktaUser,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, ConnectorError> {
        let parsed = Url::parse(&self.base_url).map_err(|_| {
            ConnectorError::new("Okta organization URL must be a valid https:// URL.")
        })?;
        let client = OktaClient::new(
            parsed,
            self.api_token.clone(),
            Arc::clone(&self.transport),
            REQUEST_TIMEOUT,
        );
        let since_str = since.to_rfc3339_opts(SecondsFormat::Millis, true);
        let until_str = until.to_rfc3339_opts(SecondsFormat::Millis, true);
        let safe_id = user.id.replace('"', "");
        let filter =
            format!(r#"eventType eq "{OKTA_SESSIONS_CLEARED_EVENT}" and target.id eq "{safe_id}""#);
        let page = client
            .list(LogQuery {
                since: &since_str,
                until: &until_str,
                limit: OKTA_SESSIONS_CLEARED_PAGE_SIZE,
                filter: &filter,
            })
            .await?;
        let mut latest: Option<DateTime<Utc>> = None;
        for event in page.events {
            let published = event
                .get("published")
                .and_then(JsValue::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            if let Some(ts) = published {
                if latest.is_none_or(|prev| ts > prev) {
                    latest = Some(ts);
                }
            }
        }
        Ok(latest)
    }

    /// Whether the user has at least one `ACTIVE` MFA factor.
    pub async fn has_active_factor(&self, user: &OktaUser) -> Result<bool, ConnectorError> {
        let factors = self.list_factors(user).await?;
        Ok(factors
            .iter()
            .any(|f| f.status.eq_ignore_ascii_case("ACTIVE")))
    }

    /// Lists factors on the user record.
    pub async fn list_factors(
        &self,
        user: &OktaUser,
    ) -> Result<Vec<OktaUserObject>, ConnectorError> {
        self.read_list(
            "Okta factors lookup",
            &format!("/api/v1/users/{}/factors", encode_uri_component(&user.id)),
            "this user's factors",
        )
        .await
    }

    /// Lists groups on the user record.
    pub async fn list_groups(
        &self,
        user: &OktaUser,
    ) -> Result<Vec<OktaUserObject>, ConnectorError> {
        self.read_list(
            "Okta groups lookup",
            &format!(
                "/api/v1/users/{}/groups?limit={OKTA_LIST_PAGE_SIZE}",
                encode_uri_component(&user.id)
            ),
            "this user's groups",
        )
        .await
    }

    /// Lists admin roles on the user record.
    pub async fn list_roles(&self, user: &OktaUser) -> Result<Vec<OktaUserObject>, ConnectorError> {
        self.read_list(
            "Okta admin roles lookup",
            &format!("/api/v1/users/{}/roles", encode_uri_component(&user.id)),
            "this user's admin roles",
        )
        .await
    }

    /// Whether `app_id` is still assigned to `user`.
    pub async fn is_app_assigned(
        &self,
        app_id: &str,
        user: &OktaUser,
    ) -> Result<bool, ConnectorError> {
        self.exists(
            "Okta app assignment lookup",
            &format!(
                "/api/v1/apps/{}/users/{}",
                encode_uri_component(app_id),
                encode_uri_component(&user.id)
            ),
            "this app's assignments",
        )
        .await
    }

    /// Whether an Okta API token still exists.
    pub async fn has_api_token(&self, token_id: &str) -> Result<bool, ConnectorError> {
        self.exists(
            "Okta API token lookup",
            &format!("/api/v1/api-tokens/{}", encode_uri_component(token_id)),
            "the org's API tokens",
        )
        .await
    }

    async fn read_list(
        &self,
        step: &str,
        path: &str,
        what: &str,
    ) -> Result<Vec<OktaUserObject>, ConnectorError> {
        let resp = self.ask(step, Method::GET, path).await?;
        if !resp.is_success() {
            return Err(self.read_failure(step, &resp, what));
        }
        let items = serde_json::from_str::<serde_json::Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        Ok(items.iter().map(read_okta_user_object).collect())
    }

    async fn exists(&self, step: &str, path: &str, what: &str) -> Result<bool, ConnectorError> {
        let resp = self.ask(step, Method::GET, path).await?;
        if resp.status == 404 {
            return Ok(false);
        }
        if !resp.is_success() {
            return Err(self.read_failure(step, &resp, what));
        }
        Ok(true)
    }

    fn read_failure(&self, step: &str, resp: &HttpResponse, what: &str) -> ConnectorError {
        let hint = if matches!(resp.status, 401 | 403) {
            Some(format!(
                "The connection's API token cannot read {what}: create it as an admin who manages them."
            ))
        } else {
            None
        };
        failure(step, resp, &[&self.api_token], hint.as_deref())
    }

    /// Suspends an ACTIVE Okta user; returns `AlreadyDone` if already `SUSPENDED`.
    pub async fn suspend_user(
        &self,
        user: &OktaUser,
    ) -> Result<OktaContainmentOutcome, ConnectorError> {
        if user.status.eq_ignore_ascii_case("SUSPENDED") {
            return Ok(OktaContainmentOutcome::AlreadyDone);
        }
        let step = "Okta suspend";
        let resp = self
            .ask(
                step,
                Method::POST,
                &format!(
                    "/api/v1/users/{}/lifecycle/suspend",
                    encode_uri_component(&user.id)
                ),
            )
            .await?;
        if !resp.is_success() {
            let hint = if resp.status == 403 {
                Some("The connection's API token was created by an admin who cannot suspend this user.".to_owned())
            } else if resp.status == 400 {
                let state = if user.status.is_empty() {
                    "in another state"
                } else {
                    &user.status
                };
                Some(format!(
                    "Okta suspends only ACTIVE users; this one is {state}."
                ))
            } else {
                None
            };
            return Err(failure(step, &resp, &[&self.api_token], hint.as_deref()));
        }
        Ok(OktaContainmentOutcome::Done)
    }

    /// Unsuspends a `SUSPENDED` Okta user; returns `AlreadyDone` if not suspended.
    pub async fn unsuspend_user(
        &self,
        user: &OktaUser,
    ) -> Result<OktaContainmentOutcome, ConnectorError> {
        if !user.status.eq_ignore_ascii_case("SUSPENDED") {
            return Ok(OktaContainmentOutcome::AlreadyDone);
        }
        let step = "Okta unsuspend";
        let resp = self
            .ask(
                step,
                Method::POST,
                &format!(
                    "/api/v1/users/{}/lifecycle/unsuspend",
                    encode_uri_component(&user.id)
                ),
            )
            .await?;
        if !resp.is_success() {
            let hint = if resp.status == 403 {
                Some("The connection's API token was created by an admin who cannot unsuspend this user.")
            } else {
                None
            };
            return Err(failure(step, &resp, &[&self.api_token], hint));
        }
        Ok(OktaContainmentOutcome::Done)
    }

    /// Ends every session and revokes OAuth tokens of `user`.
    pub async fn end_sessions(
        &self,
        user: &OktaUser,
    ) -> Result<OktaContainmentOutcome, ConnectorError> {
        let step = "Okta end sessions";
        let resp = self
            .ask(
                step,
                Method::DELETE,
                &format!(
                    "/api/v1/users/{}/sessions?oauthTokens=true",
                    encode_uri_component(&user.id)
                ),
            )
            .await?;
        if !resp.is_success() {
            let hint = if resp.status == 403 {
                Some("The connection's API token was created by an admin who cannot manage this user's sessions.")
            } else {
                None
            };
            return Err(failure(step, &resp, &[&self.api_token], hint));
        }
        Ok(OktaContainmentOutcome::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, FakeApi};
    use serde_json::json;

    #[test]
    fn build_base_url_enforces_https_and_rejects_credentials_query_and_fragment() {
        assert_eq!(
            build_base_url("https://acme.okta.com/").ok().as_deref(),
            Some("https://acme.okta.com")
        );
        assert!(build_base_url("http://acme.okta.com").is_err());
        assert!(build_base_url("http://127.0.0.1:8080").is_err());
        assert!(build_base_url("https://user:secret@acme.okta.com").is_err());
        assert!(build_base_url("https://user@acme.okta.com").is_err());
        assert!(build_base_url("https://acme.okta.com?foo=bar").is_err());
        assert!(build_base_url("https://acme.okta.com#frag").is_err());
        assert!(build_base_url("   ").is_err());
        assert!(okta_user_url("https://acme.okta.com", "u1")
            .is_some_and(|u| u.contains("acme-admin.okta.com")));
        assert!(okta_user_url("https://custom.example.com", "u1").is_none());
        assert_eq!(read_okta_user_object(&json!("bad")).id, "");
        let obj = read_okta_user_object(&json!({
            "id": "f1",
            "status": "ACTIVE",
            "factorType": "push",
            "profile": { "deviceName": "iPhone" }
        }));
        assert_eq!(obj.object_type, "push");
        assert_eq!(obj.name, "iPhone");
    }

    #[tokio::test]
    async fn okta_response_client_covers_read_back_and_error_branches() -> Result<(), String> {
        let api = FakeApi::new(|req, _| {
            if req.url.contains("/users/missing") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/users/denied") {
                return Ok(answer(403, &json!({ "errorSummary": "denied" })));
            }
            if req.url.contains("/users/no-id") {
                return Ok(answer(200, &json!({ "status": "ACTIVE" })));
            }
            if req.url.contains("/users/u1/factors") {
                return Ok(answer(401, &json!({ "errorSummary": "unauthorized" })));
            }
            if req.url.contains("/users/u2/factors") {
                return Ok(answer(
                    200,
                    &json!([{ "id": "f1", "status": "ACTIVE", "factorType": "token" }]),
                ));
            }
            if req.url.contains("/api-tokens/gone") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/api-tokens/err") {
                return Ok(answer(500, &json!({ "errorSummary": "boom" })));
            }
            if req.url.contains("/api-tokens/ok") {
                return Ok(answer(200, &json!({ "id": "ok" })));
            }
            if req.url.contains("/lifecycle/suspend") {
                if req.url.contains("/u-400/") {
                    return Ok(answer(400, &json!({ "errorSummary": "bad state" })));
                }
                return Ok(answer(403, &json!({ "errorSummary": "forbidden" })));
            }
            if req.url.contains("/lifecycle/unsuspend") {
                return Ok(answer(403, &json!({ "errorSummary": "forbidden" })));
            }
            if req.url.contains("/sessions") {
                return Ok(answer(403, &json!({ "errorSummary": "forbidden" })));
            }
            if req.url.contains("/users/u1") {
                return Ok(answer(
                    200,
                    &json!({
                        "id": "u1",
                        "status": "ACTIVE",
                        "statusChanged": "2026-04-01T10:00:00Z",
                        "passwordChanged": "2026-04-01T09:00:00Z",
                        "profile": { "login": "alice@acme.test" }
                    }),
                ));
            }
            Ok(answer(200, &json!([])))
        });

        let client = OktaResponseClient::new("https://acme.okta.com", "tok".into(), api)
            .map_err(|e| e.message().to_owned())?;
        assert!(format!("{client:?}").contains("OktaResponseClient"));
        assert!(client.find_user("missing").await.ok().flatten().is_none());
        assert!(client.find_user("denied").await.is_err());
        assert!(client.find_user("no-id").await.is_err());
        assert!(client
            .read_user_state("missing")
            .await
            .ok()
            .flatten()
            .is_none());
        assert!(client
            .read_password_changed("missing")
            .await
            .ok()
            .flatten()
            .is_none());
        let st = client
            .read_user_state("u1")
            .await
            .map_err(|e| e.message().to_owned())?;
        assert!(st.is_some_and(|(_, ts)| ts.is_some()));
        let pw = client
            .read_password_changed("u1")
            .await
            .map_err(|e| e.message().to_owned())?;
        assert!(pw.is_some_and(|(_, ts)| ts.is_some()));

        let u1 = OktaUser {
            id: "u1".into(),
            status: "ACTIVE".into(),
            login: "alice@acme.test".into(),
        };
        let u2 = OktaUser {
            id: "u2".into(),
            status: "SUSPENDED".into(),
            login: "bob@acme.test".into(),
        };
        let u_bad = OktaUser {
            id: "u-400".into(),
            status: String::new(),
            login: "c@acme.test".into(),
        };
        assert!(client.list_factors(&u1).await.is_err());
        assert_eq!(client.has_active_factor(&u2).await.ok(), Some(true));
        assert_eq!(client.has_api_token("gone").await.ok(), Some(false));
        assert_eq!(client.has_api_token("ok").await.ok(), Some(true));
        assert!(client.has_api_token("err").await.is_err());

        assert_eq!(
            client.suspend_user(&u2).await.ok(),
            Some(OktaContainmentOutcome::AlreadyDone)
        );
        assert!(client.suspend_user(&u1).await.is_err());
        assert!(client.suspend_user(&u_bad).await.is_err());
        assert_eq!(
            client.unsuspend_user(&u1).await.ok(),
            Some(OktaContainmentOutcome::AlreadyDone)
        );
        assert!(client.unsuspend_user(&u2).await.is_err());
        assert!(client.end_sessions(&u1).await.is_err());
        Ok(())
    }
}
