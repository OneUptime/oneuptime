//! Microsoft Entra ID's logs through Microsoft Graph, and the Microsoft 365 audit log through the
//! Office 365 Management Activity API (`MicrosoftEntraIdClient.ts`).
//!
//! - Graph's lists filter a time with `ge` and `le` alone, and answer newest first.
//! - The Management API reads a content type once the app has a subscription to it. It lists
//!   content by when Microsoft made it available, at most a day of it at a time and none older
//!   than a week, and each item's records are at an address of its own
//!   (<https://learn.microsoft.com/office/office-365-management-api/office-365-management-activity-api-reference>).

use crate::microsoft::{App, MicrosoftClient, RefusedSignIn, GOVERNMENT_LOGIN, PUBLIC_LOGIN};
use crate::transport::{ConnectorTransport, HttpResponse};
use crate::{iso, ConnectorError, FetchWindow};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use http::Method;
use ou_security::log_parsers::helpers::read_string;
use ou_security::log_parsers::json::{JsObject, JsValue};
use std::sync::Arc;
use std::time::Duration as StdDuration;

/// The most records a page of Graph's holds.
pub(super) const PAGE_SIZE: usize = 500;

/// A cloud a tenant can be in: where it signs in, and where Graph and the Management API of its
/// Microsoft 365 plan answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cloud {
    pub name: &'static str,
    /// What a test's message calls it.
    pub label: &'static str,
    pub login: &'static str,
    pub graph: &'static str,
    pub manage: &'static str,
}

pub(super) const CLOUDS: [Cloud; 4] = [
    Cloud {
        name: "public",
        label: "Azure public",
        login: PUBLIC_LOGIN,
        graph: "https://graph.microsoft.com",
        manage: "https://manage.office.com",
    },
    Cloud {
        name: "gcc",
        label: "Azure public (Microsoft 365 GCC)",
        login: PUBLIC_LOGIN,
        graph: "https://graph.microsoft.com",
        manage: "https://manage-gcc.office.com",
    },
    Cloud {
        name: "usgov",
        label: "Azure Government (GCC High)",
        login: GOVERNMENT_LOGIN,
        graph: "https://graph.microsoft.us",
        manage: "https://manage.office365.us",
    },
    Cloud {
        name: "dod",
        label: "Azure Government (DoD)",
        login: GOVERNMENT_LOGIN,
        graph: "https://dod-graph.microsoft.us",
        manage: "https://manage.protection.apps.mil",
    },
];

/// The Microsoft 365 content types read: Entra ID's own records come from Graph.
pub(super) const CONTENT_TYPES: [&str; 3] = ["Audit.Exchange", "Audit.SharePoint", "Audit.General"];

/// One of Graph's lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GraphLog {
    DirectoryAudits,
    SignIns,
    RiskDetections,
    /// Sign-ins apps make for a person: Graph's beta list alone has them, and apps' own, and takes
    /// one kind at a time.
    BackgroundSignIns,
    AppSignIns,
}

impl GraphLog {
    /// Its list, the time it is listed by, and what else its filter asks for.
    fn list(self) -> (&'static str, &'static str, Option<&'static str>) {
        let kind = |kind| Some(kind);
        match self {
            Self::DirectoryAudits => ("v1.0/auditLogs/directoryAudits", "activityDateTime", None),
            Self::SignIns => ("v1.0/auditLogs/signIns", "createdDateTime", None),
            Self::RiskDetections => (
                "v1.0/identityProtection/riskDetections",
                "detectedDateTime",
                None,
            ),
            Self::BackgroundSignIns => (
                "beta/auditLogs/signIns",
                "createdDateTime",
                kind("signInEventTypes/any(t: t eq 'nonInteractiveUser')"),
            ),
            Self::AppSignIns => (
                "beta/auditLogs/signIns",
                "createdDateTime",
                kind("signInEventTypes/any(t: t eq 'servicePrincipal')"),
            ),
        }
    }

    /// When a record of it was created: the time it is listed by.
    pub(super) fn created(self, record: &JsObject) -> Option<String> {
        Some(read_string(record, self.list().1)).filter(|created| !created.is_empty())
    }

    /// What its requests are called in an error.
    pub(super) fn step(self) -> &'static str {
        match self {
            Self::DirectoryAudits => "audit logs request",
            Self::SignIns => "sign-ins request",
            Self::RiskDetections => "risk detections request",
            Self::BackgroundSignIns => "background sign-ins request",
            Self::AppSignIns => "app sign-ins request",
        }
    }
}

/// A page of a log.
pub(super) struct Page {
    pub records: Vec<JsObject>,
    /// The address of the next one.
    pub next: Option<String>,
}

impl Page {
    /// How many records there are, as far as one page tells.
    pub(super) fn count(&self) -> String {
        let more = if self.next.is_some() { "+" } else { "" };
        format!("{}{more}", self.records.len())
    }
}

/// An item of Microsoft 365 content: where its records are, and when Microsoft made it available.
pub(super) struct Content {
    pub uri: String,
    pub created: String,
}

/// A client of one tenant.
pub(super) struct EntraClient {
    microsoft: MicrosoftClient,
    pub cloud: Cloud,
    tenant_id: String,
}

fn sign_in_hint(refused: &RefusedSignIn) -> &'static str {
    if refused.is_of_the_secret() {
        "Microsoft Entra rejected the client secret. It is wrong, expired, or belongs to another app registration."
    } else if refused.is_of_the_app() {
        "Microsoft Entra did not find the Application (client) ID in this tenant."
    } else if refused.is_of_the_tenant() {
        "Microsoft Entra did not find the tenant."
    } else if refused.error == "invalid_scope" {
        "Microsoft Entra refused the token scope for this cloud."
    } else {
        match refused.status {
            429 => "Microsoft Entra throttled the token request.",
            500.. => "Microsoft Entra reported a server-side error.",
            _ => "",
        }
    }
}

/// The Management API's time: to the second, in UTC, without saying so.
fn management_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
        .trim_end_matches('Z')
        .to_owned()
}

impl EntraClient {
    pub(super) fn new(
        cloud: Cloud,
        tenant_id: String,
        client_id: String,
        client_secret: String,
        transport: Arc<dyn ConnectorTransport>,
        timeout: StdDuration,
    ) -> Self {
        let app = App {
            login_host: cloud.login,
            tenant_id: tenant_id.clone(),
            client_id,
            client_secret,
        };
        Self {
            microsoft: MicrosoftClient::new(
                "Microsoft Entra ID",
                app,
                sign_in_hint,
                transport,
                timeout,
            ),
            cloud,
            tenant_id,
        }
    }

    pub(super) fn request_count(&self) -> u64 {
        self.microsoft.request_count()
    }

    /// Signs in for Graph.
    pub(super) async fn sign_in(&self) -> Result<(), ConnectorError> {
        self.microsoft.token(self.cloud.graph).await.map(|_| ())
    }

    /// The answer to a request, refused unless it is one of success.
    async fn ask(
        &self,
        step: &str,
        resource: &str,
        method: Method,
        url: String,
    ) -> Result<HttpResponse, ConnectorError> {
        let is_post = method == Method::POST;
        let request = self.microsoft.request(method, url);
        let request = if is_post {
            // A subscription with no webhook.
            request.json("{}".to_owned())
        } else {
            request
        };
        let response = self.microsoft.ask(step, resource, request).await?;
        if response.is_success() {
            Ok(response)
        } else {
            Err(self.microsoft.refused(step, &response, ""))
        }
    }

    /// The newest page of `log`'s records of `window`.
    pub(super) async fn first_page(
        &self,
        log: GraphLog,
        window: FetchWindow,
        size: usize,
    ) -> Result<Page, ConnectorError> {
        let (list, field, kind) = log.list();
        // `le` takes its end in, so the end is the last moment before the window's.
        let end = window.end - Duration::milliseconds(1);
        let range = format!(
            "{field} ge {} and {field} le {}",
            iso(window.start),
            iso(end)
        );
        let filter = match kind {
            Some(kind) => format!("({range}) and {kind}"),
            None => range,
        };
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("$filter", &filter)
            .append_pair("$top", &size.clamp(1, PAGE_SIZE).to_string())
            .finish();
        self.page_at(log, format!("{}/{list}?{query}", self.cloud.graph))
            .await
    }

    /// The page of `log` at `url`, which the one before it gave.
    pub(super) async fn page_at(&self, log: GraphLog, url: String) -> Result<Page, ConnectorError> {
        let (step, graph) = (log.step(), self.cloud.graph);
        let response = self.ask(step, graph, Method::GET, url).await?;
        let body = self.microsoft.object(step, &response)?;
        let next = body
            .get("@odata.nextLink")
            .and_then(JsValue::as_str)
            .filter(|link| !link.is_empty())
            .map(|link| self.microsoft.followed(step, graph, link))
            .transpose()?;
        Ok(Page {
            records: self.microsoft.values(step, body)?,
            next,
        })
    }

    fn management_url(&self, path: &str, query: &[(&str, &str)]) -> String {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(query)
            // Requests that name a publisher share a quota of their own, and not the one of
            // everybody who names none.
            .append_pair("PublisherIdentifier", &self.tenant_id)
            .finish();
        format!(
            "{}/api/v1.0/{}/activity/feed/{path}?{query}",
            self.cloud.manage,
            self.microsoft.tenant()
        )
    }

    /// The list of objects an answer of the Management API is.
    fn list_of(
        &self,
        step: &str,
        response: &HttpResponse,
    ) -> Result<Vec<JsObject>, ConnectorError> {
        match &response.body_json {
            Some(JsValue::Array(items)) => Ok(items
                .iter()
                .filter_map(JsValue::as_object)
                .cloned()
                .collect()),
            _ => Err(self
                .microsoft
                .error(step, "returned an unrecognized response shape.")),
        }
    }

    /// The content types the app has a subscription to.
    pub(super) async fn subscribed(&self) -> Result<Vec<&'static str>, ConnectorError> {
        let step = "subscriptions request";
        let url = self.management_url("subscriptions/list", &[]);
        let response = self.ask(step, self.cloud.manage, Method::GET, url).await?;
        let enabled: Vec<String> = self
            .list_of(step, &response)
            .unwrap_or_default()
            .iter()
            .filter(|subscription| {
                read_string(subscription, "status").eq_ignore_ascii_case("enabled")
            })
            .map(|subscription| read_string(subscription, "contentType"))
            .collect();
        Ok(CONTENT_TYPES
            .into_iter()
            .filter(|known| enabled.iter().any(|kind| kind.eq_ignore_ascii_case(known)))
            .collect())
    }

    /// Subscribes the app to `content_type`.
    pub(super) async fn subscribe(&self, content_type: &str) -> Result<(), ConnectorError> {
        let url = self.management_url("subscriptions/start", &[("contentType", content_type)]);
        self.ask("subscription start", self.cloud.manage, Method::POST, url)
            .await
            .map(|_| ())
    }

    /// The address of the first page of the content of `window`, at most a day of it.
    pub(super) fn content_url(&self, content_type: &str, window: FetchWindow) -> String {
        let (start, end) = (management_time(window.start), management_time(window.end));
        self.management_url(
            "subscriptions/content",
            &[
                ("contentType", content_type),
                ("startTime", &start),
                ("endTime", &end),
            ],
        )
    }

    /// The page of content at `url`, and the address of the next one.
    pub(super) async fn content_at(
        &self,
        url: String,
    ) -> Result<(Vec<Content>, Option<String>), ConnectorError> {
        let step = "content request";
        let manage = self.cloud.manage;
        let response = self.ask(step, manage, Method::GET, url).await?;
        let next = response
            .header("nextpageuri")
            .filter(|uri| !uri.is_empty())
            .map(|uri| self.microsoft.followed(step, manage, uri))
            .transpose()?;
        let content = self
            .list_of(step, &response)?
            .iter()
            .map(|item| Content {
                uri: read_string(item, "contentUri"),
                created: read_string(item, "contentCreated"),
            })
            .filter(|content| !content.uri.is_empty())
            .collect();
        Ok((content, next))
    }

    /// The records of an item of content.
    pub(super) async fn records_of(
        &self,
        content: &Content,
    ) -> Result<Vec<JsObject>, ConnectorError> {
        let step = "content blob request";
        let manage = self.cloud.manage;
        let url = self.microsoft.followed(step, manage, &content.uri)?;
        let response = self.ask(step, manage, Method::GET, url).await?;
        self.list_of(step, &response)
    }
}
