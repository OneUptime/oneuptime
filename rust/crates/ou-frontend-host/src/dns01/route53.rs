//! `HOST`'s DNS-01 challenge through Amazon Route 53 (#12984, Node's `Route53Dns`).
//!
//! Signed with `ACME_DNS_ROUTE53_ACCESS_KEY_ID` and `ACME_DNS_ROUTE53_SECRET_ACCESS_KEY`, or,
//! without them, with the server's own AWS credentials, found where every AWS SDK finds them: an
//! IAM role of the instance, the task or the pod. They may list hosted zones by name
//! (`route53:ListHostedZonesByName`, unless `ACME_DNS_ROUTE53_HOSTED_ZONE_ID` names `HOST`'s),
//! change their record sets (`route53:ChangeResourceRecordSets`) and read a change
//! (`route53:GetChange`). The record is served once Route 53 says the change is `INSYNC`: on all
//! of its name servers.

use super::{client, send, zone_candidates_of, AcmeDnsProvider, AcmeDnsRecord};
use async_trait::async_trait;
use chrono::Utc;
use ou_notifications::aws_sts::AwsStsClient;
use ou_notifications::email_providers::{sign_aws_request, AwsSignInput};
use reqwest::{Client, Method, Url};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio::time::Instant;

pub(super) const TITLE: &str = "Amazon Route 53";

const HOST: &str = "route53.amazonaws.com";
/// Route 53 has one endpoint, signed for us-east-1.
const SIGNING_REGION: &str = "us-east-1";
const API_PATH: &str = "/2013-04-01";
const XML_NAMESPACE: &str = "https://route53.amazonaws.com/doc/2013-04-01/";

const RECORD_TTL_SECONDS: u32 = 60;

/// How often a change is asked about...
const CHANGE_POLL: Duration = Duration::from_secs(5);
/// ...and for how long, until it is `INSYNC`.
const CHANGE_WAIT: Duration = Duration::from_secs(3 * 60);

const CREDENTIALS_HINT: &str = "Check ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or the IAM role of the server when they are empty.";

const PERMISSIONS_HINT: &str = "The IAM user or role needs route53:ListHostedZonesByName, route53:ChangeResourceRecordSets and route53:GetChange, on HOST's hosted zone.";

/// The keys Route 53's requests are signed with.
#[derive(Clone, PartialEq, Eq)]
pub struct Route53Keys {
    /// The access key's ID.
    pub access_key_id: String,
    /// The access key's secret.
    pub secret_access_key: String,
    /// A role's session.
    pub session_token: Option<String>,
}

impl fmt::Debug for Route53Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Route53Keys")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

/// The server's own AWS credentials.
#[async_trait]
pub trait ServerAwsCredentials: Send + Sync + fmt::Debug {
    /// The keys.
    ///
    /// # Errors
    ///
    /// Why there are none.
    async fn aws_keys(&self) -> Result<Route53Keys, String>;
}

/// The credentials found where every AWS SDK finds them: the environment, else the IAM role of
/// the task, the pod or the instance (`AwsDefaultCredentialChain`).
#[derive(Debug, Default)]
pub struct DefaultCredentialChain(AwsStsClient);

#[async_trait]
impl ServerAwsCredentials for DefaultCredentialChain {
    async fn aws_keys(&self) -> Result<Route53Keys, String> {
        let found = self.0.resolve_server_credentials(SIGNING_REGION).await?;
        Ok(Route53Keys {
            access_key_id: found.access_key_id,
            secret_access_key: found.secret_access_key,
            session_token: found.session_token,
        })
    }
}

/// Amazon Route 53.
#[derive(Debug)]
pub struct Route53Dns {
    api_url: String,
    /// The keys it was given, or the server's own, read once: a role's outlive an order.
    keys: OnceCell<Route53Keys>,
    server_credentials: Arc<dyn ServerAwsCredentials>,
    /// `None`: the public hosted zone whose name `HOST` ends with.
    hosted_zone_id: Option<String>,
    http: Client,
    change_poll: Duration,
    change_wait: Duration,
}

/// One call of the API, and what it is for, as the error says it: `add the TXT record ...`.
struct Call<'a> {
    method: Method,
    path: String,
    query: &'a [(&'a str, &'a str)],
    body: Option<String>,
    step: String,
    /// Whether a record that is not there is nothing to do.
    is_gone_fine: bool,
}

/// The ID without the `/hostedzone/` or `/change/` Route 53 writes before it.
fn bare_id(id: &str) -> &str {
    id.trim().rsplit('/').next().unwrap_or_default()
}

/// A hosted zone's or a change's ID: letters and digits.
fn is_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// What each `<name>` of an answer holds, in order (`readXmlTags`).
fn xml_tags<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some((_, after)) = rest.split_once(open.as_str()) {
        let Some((content, next)) = after.split_once(close.as_str()) else {
            break;
        };
        found.push(content);
        rest = next;
    }
    found
}

/// What the first `<name>` of an answer holds, its entities read (`readXmlTag`).
fn xml_tag(xml: &str, name: &str) -> String {
    xml_tags(xml, name)
        .first()
        .unwrap_or(&"")
        .trim()
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

impl Route53Dns {
    /// The zones the `keys` may change, or the server's own credentials without them: the one
    /// `hosted_zone_id` names, as Route 53 writes it too (`/hostedzone/Z...`), or the public one
    /// whose name `HOST` ends with.
    ///
    /// # Errors
    ///
    /// What to change, when `hosted_zone_id` is no ID, or when no HTTP client can be made.
    pub fn new(
        keys: Option<Route53Keys>,
        hosted_zone_id: Option<&str>,
        server_credentials: Arc<dyn ServerAwsCredentials>,
    ) -> Result<Self, String> {
        if let Some(given) = hosted_zone_id.filter(|given| !is_id(bare_id(given))) {
            return Err(format!(
                "ACME_DNS_ROUTE53_HOSTED_ZONE_ID is \"{given}\", which is not a hosted zone's ID: set it to one such as Z0123456789ABCDEFGHIJ, or leave it empty to find HOST's zone by its name."
            ));
        }
        Ok(Self {
            api_url: format!("https://{HOST}"),
            keys: OnceCell::new_with(keys),
            server_credentials,
            hosted_zone_id: hosted_zone_id.map(|given| bare_id(given).to_string()),
            http: client()?,
            change_poll: CHANGE_POLL,
            change_wait: CHANGE_WAIT,
        })
    }

    /// The same, asked at `api_url`, and about a change every `change_poll` for `change_wait`
    /// (a test's).
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_api(
        mut self,
        api_url: impl Into<String>,
        change_poll: Duration,
        change_wait: Duration,
    ) -> Self {
        self.api_url = api_url.into();
        self.change_poll = change_poll;
        self.change_wait = change_wait;
        self
    }

    /// The public hosted zone whose name the record's name ends with, nearest first.
    async fn find_hosted_zone_id(&self, record_name: &str) -> Result<String, String> {
        if let Some(id) = &self.hosted_zone_id {
            return Ok(id.clone());
        }
        for candidate in zone_candidates_of(record_name) {
            let xml = self
                .call(Call {
                    method: Method::GET,
                    path: format!("{API_PATH}/hostedzonesbyname"),
                    query: &[("dnsname", &candidate), ("maxitems", "10")],
                    body: None,
                    step: format!("find the hosted zone of {record_name}"),
                    is_gone_fine: false,
                })
                .await?;
            for zone in xml_tags(&xml, "HostedZone") {
                let name = xml_tag(zone, "Name").to_lowercase();
                let name = name.strip_suffix('.').unwrap_or(&name);
                let id = xml_tag(zone, "Id");
                let id = bare_id(&id);
                if name == candidate && xml_tag(zone, "PrivateZone") != "true" && is_id(id) {
                    return Ok(id.to_string());
                }
            }
        }
        Err(format!(
            "Amazon Route 53 has no public hosted zone that holds {record_name}, as far as these AWS credentials may see. Set ACME_DNS_ROUTE53_HOSTED_ZONE_ID to the ID of HOST's public hosted zone, or use the credentials of the account that has it. {PERMISSIONS_HINT}"
        ))
    }

    /// Sends a change of the record, and returns the change's ID.
    async fn change(&self, action: &str, record: &AcmeDnsRecord) -> Result<String, String> {
        let zone_id = self.find_hosted_zone_id(&record.name).await?;
        let body = [
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            &format!(r#"<ChangeResourceRecordSetsRequest xmlns="{XML_NAMESPACE}">"#),
            "<ChangeBatch>",
            "<Comment>OneUptime: the ACME DNS-01 challenge of a certificate</Comment>",
            "<Changes><Change>",
            &format!("<Action>{action}</Action>"),
            "<ResourceRecordSet>",
            &format!("<Name>{}</Name>", xml_text(&record.name)),
            "<Type>TXT</Type>",
            &format!("<TTL>{RECORD_TTL_SECONDS}</TTL>"),
            &format!(
                r#"<ResourceRecords><ResourceRecord><Value>"{}"</Value></ResourceRecord></ResourceRecords>"#,
                xml_text(&record.value)
            ),
            "</ResourceRecordSet>",
            "</Change></Changes>",
            "</ChangeBatch>",
            "</ChangeResourceRecordSetsRequest>",
        ]
        .concat();
        let is_removal = action == "DELETE";
        let verb = if is_removal { "remove" } else { "add" };
        let xml = self
            .call(Call {
                method: Method::POST,
                path: format!("{API_PATH}/hostedzone/{zone_id}/rrset"),
                query: &[],
                body: Some(body),
                step: format!("{verb} the TXT record {}", record.name),
                // A record that is not there any more is removed already.
                is_gone_fine: is_removal,
            })
            .await?;
        Ok(bare_id(&xml_tag(&xml, "Id")).to_string())
    }

    /// Waits until every name server of Route 53 serves the change.
    async fn wait_until_in_sync(
        &self,
        change_id: &str,
        record: &AcmeDnsRecord,
    ) -> Result<(), String> {
        if !is_id(change_id) {
            return Ok(());
        }
        let deadline = Instant::now() + self.change_wait;
        loop {
            let xml = self
                .call(Call {
                    method: Method::GET,
                    path: format!("{API_PATH}/change/{change_id}"),
                    query: &[],
                    body: None,
                    step: format!("see whether the TXT record {} is served", record.name),
                    is_gone_fine: false,
                })
                .await?;
            if xml_tag(&xml, "Status") == "INSYNC" {
                return Ok(());
            }
            if Instant::now() + self.change_poll > deadline {
                return Err(format!(
                    "Amazon Route 53 did not serve the TXT record {} within {} minutes of adding it (change {change_id} is still PENDING). OneUptime orders again by itself.",
                    record.name,
                    CHANGE_WAIT.as_secs() / 60
                ));
            }
            tokio::time::sleep(self.change_poll).await;
        }
    }

    async fn signing_keys(&self) -> Result<&Route53Keys, String> {
        self.keys
            .get_or_try_init(|| async {
                self.server_credentials.aws_keys().await.map_err(|reason| {
                    let reason = reason.trim();
                    let reason = reason.strip_suffix('.').unwrap_or(reason);
                    format!("OneUptime found no AWS credentials to change HOST's DNS records in Amazon Route 53 with: {reason}. Set ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or give the server an IAM role that may.")
                })
            })
            .await
    }

    /// Asks the API, signed: its answer, or why it refused.
    async fn call(&self, call: Call<'_>) -> Result<String, String> {
        let Call {
            method,
            path,
            query,
            body,
            step,
            is_gone_fine,
        } = call;
        let keys = self.signing_keys().await?;
        let body = body.unwrap_or_default();
        let headers: &[(&str, &str)] = if body.is_empty() {
            &[]
        } else {
            &[("Content-Type", "application/xml")]
        };
        let signed = sign_aws_request(&AwsSignInput {
            method: method.as_str(),
            host: HOST,
            path: &path,
            query,
            headers,
            body: body.as_bytes(),
            access_key_id: keys.access_key_id.trim(),
            secret_access_key: &keys.secret_access_key,
            session_token: keys.session_token.as_deref(),
            region: SIGNING_REGION,
            service: "route53",
            now: Utc::now(),
        });
        let mut url = Url::parse(&format!("{}{path}", self.api_url))
            .map_err(|err| format!("Amazon Route 53 has no address to be asked at: {err}"))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self.http.request(method, url);
        for (name, value) in signed {
            request = request.header(name, value);
        }
        if !body.is_empty() {
            request = request.body(body);
        }
        let answer = send(request).await.map_err(|reason| {
            format!("OneUptime could not reach Amazon Route 53 ({HOST}) to {step}: {reason}. Let this server make HTTPS requests to {HOST}, or set HTTPS_PROXY to the proxy it must go through.")
        })?;
        if answer.is_success() {
            return Ok(answer.body);
        }
        let code = xml_tag(&answer.body, "Code");
        // Without its full stop: the code follows it.
        let message = xml_tag(&answer.body, "Message");
        let message = message.strip_suffix('.').unwrap_or(&message);
        if is_gone_fine && message.to_lowercase().contains("not found") {
            return Ok(String::new());
        }
        // AWS answers 403 to keys it does not know, too: their codes come first.
        let hint = match code.as_str() {
            "InvalidClientTokenId"
            | "SignatureDoesNotMatch"
            | "UnrecognizedClientException"
            | "ExpiredToken" => format!(" {CREDENTIALS_HINT}"),
            "AccessDenied" => format!(" {PERMISSIONS_HINT}"),
            _ if answer.status == 403 => format!(" {PERMISSIONS_HINT}"),
            _ => String::new(),
        };
        let reason = if message.is_empty() {
            format!("it answered {}", answer.status)
        } else {
            message.to_string()
        };
        let code = if code.is_empty() {
            String::new()
        } else {
            format!(" ({code})")
        };
        // What happened, then what to change.
        Err(format!(
            "Amazon Route 53 refused to {step}: {reason}{code}.{hint}"
        ))
    }
}

#[async_trait]
impl AcmeDnsProvider for Route53Dns {
    fn title(&self) -> &'static str {
        TITLE
    }

    async fn add_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String> {
        let change_id = self.change("UPSERT", record).await?;
        self.wait_until_in_sync(&change_id, record).await
    }

    async fn remove_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String> {
        self.change("DELETE", record).await.map(|_| ())
    }
}
