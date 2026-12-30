//! Google Workspace's audit logs through the Admin SDK Reports API (`GoogleWorkspaceClient.ts`),
//! read by a service account that acts as an administrator of the domain (domain-wide
//! delegation). The API lists an application's activities by when they happened, newest first
//! (<https://developers.google.com/admin-sdk/reports/reference/rest/v1/activities/list>).

use crate::google::ServiceAccount;
use crate::redaction::{bounded, redact_text, safe_body, scrub};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::{iso, ConnectorError, FetchWindow};
use chrono::Utc;
use http::Method;
use ou_security::log_parsers::helpers::{read_number, read_string};
use ou_security::log_parsers::json::{JsObject, JsValue};
use parking_lot::Mutex;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PRODUCT: &str = "Google Workspace";
const REPORTS: &str =
    "https://admin.googleapis.com/admin/reports/v1/activity/users/all/applications";
/// What the audit logs are read with, and nothing more.
pub(super) const AUDIT_SCOPE: &str = "https://www.googleapis.com/auth/admin.reports.audit.readonly";
/// The most activities of a page.
pub(super) const PAGE_SIZE: usize = 1000;

const TOKEN_SLACK: Duration = Duration::from_secs(60);
const USUAL_TOKEN_SECONDS: f64 = 300.0;
const MAX_QUOTED_LENGTH: usize = 1000;

/// An application whose log is read, and what its activities are called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Application {
    Admin,
    Login,
    Token,
    Saml,
    UserAccounts,
    Drive,
}

impl Application {
    /// As the API has it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Login => "login",
            Self::Token => "token",
            Self::Saml => "saml",
            Self::UserAccounts => "user_accounts",
            Self::Drive => "drive",
        }
    }
}

/// A page of activities, and what asks for the next one.
pub(super) struct Page {
    pub activities: Vec<JsObject>,
    pub next: Option<String>,
}

pub(super) struct WorkspaceClient {
    pub account: ServiceAccount,
    admin: String,
    scope: &'static str,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    token: Mutex<Option<(String, Instant)>>,
    request_count: AtomicU64,
}

impl fmt::Debug for WorkspaceClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkspaceClient")
            .field("account", &self.account)
            .field("admin", &self.admin)
            .finish_non_exhaustive()
    }
}

/// What Google names an error with, when it is made as a name is: one is never a credential, and
/// the redaction cannot tell.
fn is_reason(text: &str) -> bool {
    (2..=80).contains(&text.len())
        && text.starts_with(|first: char| first.is_ascii_alphabetic())
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The reason of an API's error: of its details, of its older list, or its status.
fn reason_of(response: &HttpResponse) -> Option<String> {
    let error = response.json_object()?.get("error")?.as_object()?;
    let of_list = |key: &str| match error.get(key) {
        Some(JsValue::Array(items)) => items
            .iter()
            .filter_map(JsValue::as_object)
            .map(|item| read_string(item, "reason"))
            .collect(),
        _ => Vec::new(),
    };
    of_list("details")
        .into_iter()
        .chain(of_list("errors"))
        .chain([read_string(error, "status")])
        .find(|reason| is_reason(reason))
}

impl WorkspaceClient {
    /// A client that signs in for `scope` with `account`, acting as `admin`.
    pub(super) fn new(
        account: ServiceAccount,
        admin: String,
        scope: &'static str,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            account,
            admin,
            scope,
            transport,
            timeout,
            token: Mutex::new(None),
            request_count: AtomicU64::new(0),
        }
    }

    pub(super) fn request_count(&self) -> u64 {
        self.request_count.load(Ordering::Relaxed)
    }

    async fn send(&self, step: &str, request: HttpRequest) -> Result<HttpResponse, ConnectorError> {
        self.request_count.fetch_add(1, Ordering::Relaxed);
        self.transport.send(request).await.map_err(|failed| {
            let why = scrub(
                &redact_text(&failed.to_string()),
                &[&self.account.private_key],
            );
            ConnectorError::new(format!("{PRODUCT} {step} did not complete: {why}"))
        })
    }

    /// The error a refusal of `step` is, for `reason`, with `hint` after what Google said.
    fn refused(
        step: &str,
        response: &HttpResponse,
        secrets: &[&str],
        reason: Option<String>,
        hint: &str,
    ) -> ConnectorError {
        let said = bounded(&safe_body(response, secrets), MAX_QUOTED_LENGTH);
        let error = ConnectorError::new(format!(
            "{PRODUCT} {step} failed (HTTP {}): {said}{hint}",
            response.status
        ))
        .with_status(response.status);
        match reason {
            Some(reason) => error.with_code(reason),
            None => error,
        }
    }

    /// A token, the one it has while it lasts.
    ///
    /// # Errors
    ///
    /// When Google refuses the account - its client ID has no delegation for the scope, or the
    /// administrator is no user of the domain - or cannot be asked.
    pub(super) async fn token(&self) -> Result<String, ConnectorError> {
        let held = self.token.lock().clone();
        if let Some((token, _)) = held.filter(|(_, until)| Instant::now() < *until) {
            return Ok(token);
        }
        let step = "token request";
        let (assertion, request) =
            self.account
                .exchange(self.scope, Some(&self.admin), Utc::now(), self.timeout)?;
        let response = self.send(step, request).await?;
        let body = response.json_object();
        let text = |key: &str| body.map(|body| read_string(body, key)).unwrap_or_default();
        if !response.is_success() {
            let reason = Some(text("error")).filter(|reason| is_reason(reason));
            let described = text("error_description").to_lowercase();
            let hint = match reason.as_deref() {
                Some("unauthorized_client" | "access_denied") => format!(" — Google refused to let the service account act as the administrator: its client ID has no domain-wide delegation for the {} scope.", self.scope.rsplit('/').next().unwrap_or(self.scope)),
                Some("invalid_grant") if described.contains("email") => " — Google does not know the Administrator email as a user of this Google Workspace.".to_owned(),
                Some("invalid_grant") if described.contains("signature") => " — Google no longer accepts this key: it was deleted or disabled.".to_owned(),
                _ => String::new(),
            };
            let secrets = [assertion.as_str(), &self.account.private_key];
            return Err(Self::refused(step, &response, &secrets, reason, &hint));
        }
        let token = text("access_token");
        if token.is_empty() {
            return Err(ConnectorError::new(format!(
                "{PRODUCT} {step} returned no access_token."
            )));
        }
        let seconds = body
            .and_then(|body| read_number(body, "expires_in"))
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(USUAL_TOKEN_SECONDS);
        let lasts = Duration::from_secs_f64(seconds.min(86_400.0)).saturating_sub(TOKEN_SLACK);
        *self.token.lock() = Some((token.clone(), Instant::now() + lasts));
        Ok(token)
    }

    /// A page of at most `size` of an application's activities of `window`, only those with
    /// `event` when one is named: the newest, or the page `next` asks for. One refused 401 with a
    /// token from before is asked for once more with a new one.
    ///
    /// # Errors
    ///
    /// When Google refuses it, or cannot be asked.
    pub(super) async fn activities(
        &self,
        application: Application,
        event: Option<&str>,
        window: FetchWindow,
        size: usize,
        next: Option<&str>,
    ) -> Result<Page, ConnectorError> {
        let url = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query
                .append_pair("startTime", &iso(window.start))
                .append_pair("endTime", &iso(window.end))
                .append_pair("maxResults", &size.clamp(1, PAGE_SIZE).to_string());
            if let Some(event) = event {
                query.append_pair("eventName", event);
            }
            if let Some(next) = next {
                query.append_pair("pageToken", next);
            }
            format!("{REPORTS}/{}?{}", application.name(), query.finish())
        };
        let step = format!("{} activities request", application.name());
        let signed = |token: String| {
            HttpRequest::new(Method::GET, &url, self.timeout)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
        };
        let had_token = self.token.lock().is_some();
        let mut response = self.send(&step, signed(self.token().await?)).await?;
        if response.status == 401 && had_token {
            *self.token.lock() = None;
            response = self.send(&step, signed(self.token().await?)).await?;
        }
        if !response.is_success() {
            let reason = reason_of(&response);
            let hint = reason
                .as_deref()
                .map(|reason| format!(" — reason {reason}"))
                .unwrap_or_default();
            return Err(Self::refused(&step, &response, &[], reason, &hint));
        }
        let unread = || {
            ConnectorError::new(format!(
                "{PRODUCT} {step} returned an unrecognized response shape."
            ))
        };
        let body = response.json_object().ok_or_else(unread)?;
        let activities = match body.get("items") {
            // A page without activities has no list of them at all.
            None => Vec::new(),
            Some(JsValue::Array(items)) => items
                .iter()
                .filter_map(JsValue::as_object)
                .cloned()
                .collect(),
            Some(_) => return Err(unread()),
        };
        Ok(Page {
            activities,
            next: Some(read_string(body, "nextPageToken")).filter(|next| !next.is_empty()),
        })
    }
}
