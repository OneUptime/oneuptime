//! Google Workspace Admin SDK Directory API containment & read-back client
//! (`GoogleWorkspaceResponseClient.ts`).
//!
//! - `POST {token_uri}` (service-account JWT assertion impersonating `admin_email`)
//! - `GET  https://admin.googleapis.com/admin/directory/v1/users/{key}?projection=basic`
//! - `PUT  https://admin.googleapis.com/admin/directory/v1/users/{id}` (`{ "suspended": true | false }`)
//! - `POST https://admin.googleapis.com/admin/directory/v1/users/{id}/signOut` (`{}`)

use super::encode_uri_component;
use crate::google::ServiceAccount;
use crate::redaction::{bounded, redact_text, safe_body, scrub};
use crate::response_http::{failure, send, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use chrono::Utc;
use http::Method;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Directory user management scope.
pub const GOOGLE_WORKSPACE_DIRECTORY_USER_SCOPE: &str =
    "https://www.googleapis.com/auth/admin.directory.user";
/// Directory user security (sign-out / OAuth tokens) scope.
pub const GOOGLE_WORKSPACE_DIRECTORY_SECURITY_SCOPE: &str =
    "https://www.googleapis.com/auth/admin.directory.user.security";
/// Directory read-only group membership scope.
pub const GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE: &str =
    "https://www.googleapis.com/auth/admin.directory.group.member.readonly";

/// Directory users endpoint.
pub const GOOGLE_WORKSPACE_DIRECTORY_USERS_URL: &str =
    "https://admin.googleapis.com/admin/directory/v1/users";

/// Directory groups endpoint (`GOOGLE_WORKSPACE_DIRECTORY_GROUPS_URL`).
pub const GOOGLE_WORKSPACE_DIRECTORY_GROUPS_URL: &str =
    "https://admin.googleapis.com/admin/directory/v1/groups";

/// `ConnectorError::code` set when Google refuses group-membership access because the scope
/// was not delegated or the admin may not read groups (`GoogleWorkspaceAccessNotGranted`).
pub const GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE: &str = "google_workspace_access_not_granted";

/// One Google Workspace user record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleWorkspaceUser {
    pub id: String,
    pub primary_email: String,
    pub suspended: bool,
    pub is_enrolled_in_2sv: bool,
    pub is_admin: bool,
    pub is_delegated_admin: bool,
}

/// Outcome of a Google Workspace containment/undo call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoogleWorkspaceContainmentOutcome {
    Done,
    AlreadyDone,
}

/// Google Workspace Admin SDK Directory API response client.
pub struct GoogleWorkspaceResponseClient {
    service_account_json: String,
    admin_email: String,
    transport: Arc<dyn ConnectorTransport>,
    /// Cached access tokens keyed by OAuth scope.
    tokens: Mutex<HashMap<&'static str, String>>,
}

impl fmt::Debug for GoogleWorkspaceResponseClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleWorkspaceResponseClient")
            .field("admin_email", &self.admin_email)
            .finish_non_exhaustive()
    }
}

impl GoogleWorkspaceResponseClient {
    /// Creates a client using the connection's service account JSON and delegated `admin_email`.
    pub fn new(
        service_account_json: String,
        admin_email: String,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Self {
        Self {
            service_account_json,
            admin_email,
            transport,
            tokens: Mutex::new(HashMap::new()),
        }
    }

    fn secrets(&self) -> Vec<String> {
        self.tokens.lock().values().cloned().collect()
    }

    async fn get_access_token(&self, scope: &'static str) -> Result<String, ConnectorError> {
        if let Some(existing) = self.tokens.lock().get(scope).cloned() {
            return Ok(existing);
        }
        let account = ServiceAccount::read(&self.service_account_json)?;
        let (assertion, req) =
            account.exchange(scope, Some(&self.admin_email), Utc::now(), REQUEST_TIMEOUT)?;
        let resp = self.transport.send(req).await.map_err(|failed| {
            let why = scrub(
                &redact_text(&failed.to_string()),
                &[&assertion, &account.private_key],
            );
            ConnectorError::new(format!(
                "Google Workspace token request did not complete: {why}"
            ))
        })?;
        if !resp.is_success() {
            let body_json = serde_json::from_str::<Value>(&resp.body_text).ok();
            let err_code = body_json
                .as_ref()
                .and_then(|v| v.get("error").and_then(Value::as_str))
                .unwrap_or_default();
            let desc = body_json
                .as_ref()
                .and_then(|v| v.get("error_description").and_then(Value::as_str))
                .unwrap_or_default()
                .to_ascii_lowercase();
            let hint = match err_code {
                "unauthorized_client" | "access_denied" => format!(
                    " — Google refused to let the service account act as the administrator: its client ID has no domain-wide delegation for the {} scope.",
                    scope.rsplit('/').next().unwrap_or(scope)
                ),
                "invalid_grant" if desc.contains("email") => {
                    " — Google does not know the Administrator email as a user of this Google Workspace."
                        .to_owned()
                }
                "invalid_grant" if desc.contains("signature") => {
                    " — Google no longer accepts this key: it was deleted or disabled.".to_owned()
                }
                _ => String::new(),
            };
            let said = bounded(&safe_body(&resp, &[&assertion, &account.private_key]), 1000);
            let mut error = ConnectorError::new(format!(
                "Google Workspace token request failed (HTTP {}): {said}{hint}",
                resp.status
            ))
            .with_status(resp.status);
            if !err_code.is_empty() {
                error = error.with_code(err_code.to_owned());
            }
            return Err(error);
        }
        let token = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| {
                v.get("access_token")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                ConnectorError::new("Google Workspace token request returned no access_token.")
            })?;
        self.tokens.lock().insert(scope, token.clone());
        Ok(token)
    }

    async fn ask(
        &self,
        step: &str,
        scope: &'static str,
        method: Method,
        url: String,
        body: Option<String>,
    ) -> Result<HttpResponse, ConnectorError> {
        let token = self.get_access_token(scope).await?;
        let mut req = HttpRequest::new(method, url, REQUEST_TIMEOUT)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/json");
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let secrets = self.secrets();
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        send(self.transport.as_ref(), req, step, &secret_refs).await
    }

    fn dir_failure(&self, step: &str, resp: &HttpResponse) -> ConnectorError {
        let secrets = self.secrets();
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let hint = matches!(resp.status, 401 | 403).then(|| {
            format!(
                "The administrator {} the connection acts as must be one who manages this user.",
                self.admin_email
            )
        });
        failure(step, resp, &secret_refs, hint.as_deref())
    }

    fn read_user(value: &Value) -> Option<GoogleWorkspaceUser> {
        let obj = value.as_object()?;
        let id = obj.get("id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() {
            return None;
        }
        Some(GoogleWorkspaceUser {
            id: id.to_owned(),
            primary_email: obj
                .get("primaryEmail")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            suspended: obj.get("suspended") == Some(&Value::Bool(true)),
            is_enrolled_in_2sv: obj.get("isEnrolledIn2Sv") == Some(&Value::Bool(true)),
            is_admin: obj.get("isAdmin") == Some(&Value::Bool(true)),
            is_delegated_admin: obj.get("isDelegatedAdmin") == Some(&Value::Bool(true)),
        })
    }

    /// Finds a user by primary email, alias, or ID; returns `Ok(None)` on 404 or 400.
    pub async fn find_user(
        &self,
        value: &str,
    ) -> Result<Option<GoogleWorkspaceUser>, ConnectorError> {
        let step = "Google Workspace user lookup";
        let user_key = value.trim();
        if user_key.is_empty() {
            return Ok(None);
        }
        let url = format!(
            "{GOOGLE_WORKSPACE_DIRECTORY_USERS_URL}/{}?projection=basic",
            encode_uri_component(user_key)
        );
        let resp = self
            .ask(
                step,
                GOOGLE_WORKSPACE_DIRECTORY_USER_SCOPE,
                Method::GET,
                url,
                None,
            )
            .await?;
        if resp.status == 404 || resp.status == 400 {
            return Ok(None);
        }
        if !resp.is_success() {
            return Err(self.dir_failure(step, &resp));
        }
        let parsed = serde_json::from_str::<Value>(&resp.body_text).ok();
        let user = parsed
            .as_ref()
            .and_then(Self::read_user)
            .ok_or_else(|| ConnectorError::new(format!("{step} returned a user without an id.")))?;
        Ok(Some(user))
    }

    /// Suspends `user`; returns `AlreadyDone` if already suspended.
    pub async fn suspend_user(
        &self,
        user: &GoogleWorkspaceUser,
    ) -> Result<GoogleWorkspaceContainmentOutcome, ConnectorError> {
        if user.suspended {
            return Ok(GoogleWorkspaceContainmentOutcome::AlreadyDone);
        }
        self.set_suspended(user, true, "Google Workspace suspend")
            .await?;
        Ok(GoogleWorkspaceContainmentOutcome::Done)
    }

    /// Unsuspends `user`; returns `AlreadyDone` if not suspended.
    pub async fn unsuspend_user(
        &self,
        user: &GoogleWorkspaceUser,
    ) -> Result<GoogleWorkspaceContainmentOutcome, ConnectorError> {
        if !user.suspended {
            return Ok(GoogleWorkspaceContainmentOutcome::AlreadyDone);
        }
        self.set_suspended(user, false, "Google Workspace unsuspend")
            .await?;
        Ok(GoogleWorkspaceContainmentOutcome::Done)
    }

    async fn set_suspended(
        &self,
        user: &GoogleWorkspaceUser,
        suspended: bool,
        step: &str,
    ) -> Result<(), ConnectorError> {
        let url = format!(
            "{GOOGLE_WORKSPACE_DIRECTORY_USERS_URL}/{}",
            encode_uri_component(&user.id)
        );
        let body = json!({ "suspended": suspended }).to_string();
        let resp = self
            .ask(
                step,
                GOOGLE_WORKSPACE_DIRECTORY_USER_SCOPE,
                Method::PUT,
                url,
                Some(body),
            )
            .await?;
        if !resp.is_success() {
            return Err(self.dir_failure(step, &resp));
        }
        Ok(())
    }

    /// Whether an app still holds an OAuth token for `user` (`hasToken`, `#10603`).
    pub async fn has_token(
        &self,
        user: &GoogleWorkspaceUser,
        client_id: &str,
    ) -> Result<bool, ConnectorError> {
        let step = "Google Workspace app access lookup";
        let url = format!(
            "{GOOGLE_WORKSPACE_DIRECTORY_USERS_URL}/{}/tokens/{}",
            encode_uri_component(&user.id),
            encode_uri_component(client_id)
        );
        let resp = self
            .ask(
                step,
                GOOGLE_WORKSPACE_DIRECTORY_SECURITY_SCOPE,
                Method::GET,
                url,
                None,
            )
            .await?;
        if resp.status == 404 {
            return Ok(false);
        }
        if !resp.is_success() {
            return Err(self.dir_failure(step, &resp));
        }
        Ok(true)
    }

    /// Whether `member_key` is a direct member of `group_key` (`isGroupMember`, `#10901`).
    ///
    /// Returns a `ConnectorError` with code [`GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE`] when the
    /// delegation lacks the read-only group member scope or Google returns HTTP 403.
    pub async fn is_group_member(
        &self,
        group_key: &str,
        member_key: &str,
    ) -> Result<bool, ConnectorError> {
        let step = "Google Workspace group membership lookup";
        let scope = GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE;
        let url = format!(
            "{GOOGLE_WORKSPACE_DIRECTORY_GROUPS_URL}/{}/members/{}",
            encode_uri_component(group_key.trim()),
            encode_uri_component(member_key.trim())
        );
        let resp = match self.ask(step, scope, Method::GET, url, None).await {
            Ok(resp) => resp,
            Err(err) => {
                if matches!(err.code(), Some("unauthorized_client" | "access_denied")) {
                    return Err(ConnectorError::new(format!(
                        "Google refused to let the connection read groups: its domain-wide delegation does not have the {scope} scope."
                    ))
                    .with_code(GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE));
                }
                return Err(err);
            }
        };
        if resp.status == 404 {
            return Ok(false);
        }
        if resp.status == 403 {
            return Err(ConnectorError::new(format!(
                "Google would not show the administrator {} the group's members: the administrator must be one who may read groups.",
                self.admin_email
            ))
            .with_status(403)
            .with_code(GOOGLE_WORKSPACE_ACCESS_NOT_GRANTED_CODE));
        }
        if !resp.is_success() {
            return Err(self.dir_failure(step, &resp));
        }
        Ok(true)
    }

    /// Signs `user` out of every browser and device session.
    pub async fn sign_out(
        &self,
        user: &GoogleWorkspaceUser,
    ) -> Result<GoogleWorkspaceContainmentOutcome, ConnectorError> {
        let step = "Google Workspace sign-out";
        let url = format!(
            "{GOOGLE_WORKSPACE_DIRECTORY_USERS_URL}/{}/signOut",
            encode_uri_component(&user.id)
        );
        let resp = self
            .ask(
                step,
                GOOGLE_WORKSPACE_DIRECTORY_SECURITY_SCOPE,
                Method::POST,
                url,
                Some("{}".to_owned()),
            )
            .await?;
        if !resp.is_success() {
            return Err(self.dir_failure(step, &resp));
        }
        Ok(GoogleWorkspaceContainmentOutcome::Done)
    }
}
