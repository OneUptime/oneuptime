//! AWS STS (`AssumeRole`, `GetCallerIdentity`) client for Amazon SES IAM role authentication
//! (`#14452` Finding 3), signing as the server's own credentials, which
//! [`AwsDefaultCredentialChain`] finds as the AWS SDKs do.
//!
//! Uses [`crate::email_providers::sign_aws_request`] (AWS Signature Version 4) and caches
//! assumed role credentials in memory until 5 minutes before their expiration.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_http_kit::trusting_process_roots;
use parking_lot::Mutex;
use reqwest::{redirect, Client};

use crate::aws_credentials::{AwsChainOptions, AwsCredentialSource, AwsDefaultCredentialChain};
use crate::email_providers::{encode_uri_component, sign_aws_request, AwsSignInput};

const CREDENTIAL_REFRESH_BUFFER_SECS: i64 = 300;

/// Temporary or static AWS credentials used to sign SES or STS requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl AwsCredentials {
    /// Whether these credentials are still valid with at least 5 minutes of headroom.
    pub fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        match self.expires_at {
            None => true,
            Some(exp) => exp - now > ChronoDuration::seconds(CREDENTIAL_REFRESH_BUFFER_SECS),
        }
    }
}

/// Validates an AWS IAM role ARN (`arn:aws(-cn|-us-gov)?:iam::<12 digits>:role/<name>`).
pub fn is_valid_aws_iam_role_arn(raw: &str) -> bool {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.splitn(6, ':').collect();
    if parts.len() != 6 {
        return false;
    }
    let [arn, partition, service, region, account, resource] =
        [parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]];
    arn == "arn"
        && matches!(partition, "aws" | "aws-cn" | "aws-us-gov")
        && service == "iam"
        && region.is_empty()
        && account.len() == 12
        && account.bytes().all(|b| b.is_ascii_digit())
        && resource.starts_with("role/")
        && resource.len() > "role/".len()
        && !resource.chars().any(char::is_whitespace)
}

/// Computes the STS endpoint host for `region`.
pub fn aws_sts_host(region: &str) -> String {
    let clean = region.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return "sts.amazonaws.com".to_owned();
    }
    let suffix = if clean.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("sts.{clean}.{suffix}")
}

/// Extracts `<tag>value</tag>` from an AWS STS XML response (with basic XML entity decoding).
fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let raw = xml[start..end].trim();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'"),
    )
}

fn parse_sts_credentials_xml(xml: &str) -> Result<AwsCredentials, String> {
    let access_key_id = extract_xml_tag(xml, "AccessKeyId")
        .ok_or_else(|| "AWS STS response missing AccessKeyId".to_owned())?;
    let secret_access_key = extract_xml_tag(xml, "SecretAccessKey")
        .ok_or_else(|| "AWS STS response missing SecretAccessKey".to_owned())?;
    let session_token = extract_xml_tag(xml, "SessionToken");
    let expires_at = extract_xml_tag(xml, "Expiration")
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    Ok(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token,
        expires_at,
    })
}

/// Pure-Rust AWS credentials resolver and STS client with in-memory credential caching.
#[derive(Debug, Clone)]
pub struct AwsStsClient {
    http: Client,
    /// Optional STS endpoint override (e.g. `http://127.0.0.1:PORT` for tests).
    pub sts_origin_override: Option<String>,
    /// Optional static base credentials override (skips the credential chain when set).
    pub base_credentials_override: Option<AwsCredentials>,
    /// Whether the server's credentials may come from any source of the chain; `false` reads
    /// keys in the environment alone.
    pub probe_instance_metadata: bool,
    /// Where the server's own credentials come from: the process's one chain, by default.
    pub chain: Arc<AwsDefaultCredentialChain>,
    assumed_cache: Arc<Mutex<HashMap<String, AwsCredentials>>>,
    caller_arn_cache: Arc<Mutex<Option<String>>>,
}

impl Default for AwsStsClient {
    fn default() -> Self {
        let http = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            http,
            sts_origin_override: None,
            base_credentials_override: None,
            probe_instance_metadata: true,
            chain: AwsDefaultCredentialChain::shared(),
            assumed_cache: Arc::new(Mutex::new(HashMap::new())),
            caller_arn_cache: Arc::new(Mutex::new(None)),
        }
    }
}

impl AwsStsClient {
    /// Creates an STS client pointing at a custom STS origin with explicit base credentials (for tests).
    pub fn with_override(sts_origin: impl Into<String>, base_credentials: AwsCredentials) -> Self {
        Self {
            sts_origin_override: Some(sts_origin.into()),
            base_credentials_override: Some(base_credentials),
            probe_instance_metadata: false,
            ..Self::default()
        }
    }

    fn sts_endpoint(&self, region: &str) -> (String, String) {
        if let Some(override_origin) = self
            .sts_origin_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let trimmed = override_origin.trim_end_matches('/');
            let host = reqwest::Url::parse(trimmed)
                .ok()
                .and_then(|u| {
                    u.host_str().map(|h| match u.port() {
                        Some(p) => format!("{h}:{p}"),
                        None => h.to_owned(),
                    })
                })
                .unwrap_or_else(|| aws_sts_host(region));
            return (format!("{trimmed}/"), host);
        }
        let host = aws_sts_host(region);
        (format!("https://{host}/"), host)
    }

    /// The server's own AWS credentials, from the first source the environment sets up, in the
    /// AWS SDKs' order ([`AwsDefaultCredentialChain`]); or why there are none, in words that say
    /// what to change. `region` is where the request goes: STS is asked there for a web identity
    /// when the server does not say which Region it runs in.
    pub async fn resolve_server_credentials(&self, region: &str) -> Result<AwsCredentials, String> {
        if let Some(creds) = &self.base_credentials_override {
            return Ok(creds.clone());
        }
        let found = if self.probe_instance_metadata {
            self.chain.credentials(Some(region)).await
        } else {
            // Keys in the environment alone.
            AwsDefaultCredentialChain::new(AwsChainOptions {
                sources: vec![AwsCredentialSource::Environment],
                ..AwsChainOptions::default()
            })
            .credentials(Some(region))
            .await
        };
        found
            .map(|credentials| AwsCredentials {
                access_key_id: credentials.access_key_id,
                secret_access_key: credentials.secret_access_key,
                session_token: credentials.session_token,
                expires_at: credentials.expires_at,
            })
            .map_err(|error| error.message)
    }

    /// Calls AWS STS `AssumeRole` using the server's AWS credentials and caches the
    /// temporary credentials until 5 minutes before expiration.
    pub async fn assume_role(
        &self,
        role_arn: &str,
        external_id: Option<&str>,
        region: &str,
    ) -> Result<AwsCredentials, String> {
        let role_arn = role_arn.trim();
        if !is_valid_aws_iam_role_arn(role_arn) {
            return Err(format!("Invalid AWS IAM role ARN: \"{role_arn}\""));
        }
        let cache_key = format!(
            "{role_arn}|{}|{}",
            external_id.unwrap_or(""),
            region.trim().to_ascii_lowercase()
        );
        let now = Utc::now();
        if let Some(cached) = self.assumed_cache.lock().get(&cache_key).cloned() {
            if cached.is_fresh(now) {
                return Ok(cached);
            }
        }

        let base = self.resolve_server_credentials(region).await?;
        let signing_region = if region.trim().is_empty() {
            "us-east-1"
        } else {
            region.trim()
        };
        let (url, host) = self.sts_endpoint(signing_region);
        let mut form_body = format!(
            "Action=AssumeRole&Version=2011-06-15&RoleArn={}&RoleSessionName=oneuptime-ses&DurationSeconds=3600",
            encode_uri_component(role_arn)
        );
        if let Some(ext) = external_id.map(str::trim).filter(|s| !s.is_empty()) {
            form_body.push_str("&ExternalId=");
            form_body.push_str(&encode_uri_component(ext));
        }

        let content_type = "application/x-www-form-urlencoded; charset=utf-8";
        let headers = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: "/",
            query: &[],
            headers: &[("Content-Type", content_type)],
            body: form_body.as_bytes(),
            access_key_id: &base.access_key_id,
            secret_access_key: &base.secret_access_key,
            session_token: base.session_token.as_deref(),
            region: signing_region,
            service: "sts",
            now,
        });

        let mut req = self.http.post(&url).body(form_body);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("AWS STS AssumeRole transport error: {e}"))?;
        let status = resp.status();
        let xml = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let msg = extract_xml_tag(&xml, "Message")
                .or_else(|| extract_xml_tag(&xml, "Code"))
                .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            return Err(format!("AWS STS AssumeRole failed: {msg}"));
        }

        let creds = parse_sts_credentials_xml(&xml)?;
        self.assumed_cache.lock().insert(cache_key, creds.clone());
        Ok(creds)
    }

    /// Calls AWS STS `GetCallerIdentity` to resolve the server's trusted IAM principal ARN.
    pub async fn get_caller_identity_arn(&self, region: &str) -> Result<String, String> {
        if let Some(arn) = self.caller_arn_cache.lock().clone() {
            return Ok(arn);
        }
        let base = self.resolve_server_credentials(region).await?;
        let signing_region = if region.trim().is_empty() {
            "us-east-1"
        } else {
            region.trim()
        };
        let (url, host) = self.sts_endpoint(signing_region);
        let form_body = "Action=GetCallerIdentity&Version=2011-06-15";
        let content_type = "application/x-www-form-urlencoded; charset=utf-8";
        let headers = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: "/",
            query: &[],
            headers: &[("Content-Type", content_type)],
            body: form_body.as_bytes(),
            access_key_id: &base.access_key_id,
            secret_access_key: &base.secret_access_key,
            session_token: base.session_token.as_deref(),
            region: signing_region,
            service: "sts",
            now: Utc::now(),
        });

        let mut req = self.http.post(&url).body(form_body);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("AWS STS GetCallerIdentity transport error: {e}"))?;
        let status = resp.status();
        let xml = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let msg = extract_xml_tag(&xml, "Message")
                .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            return Err(format!("AWS STS GetCallerIdentity failed: {msg}"));
        }
        let arn = extract_xml_tag(&xml, "Arn")
            .ok_or_else(|| "AWS STS GetCallerIdentity response missing Arn".to_owned())?;
        *self.caller_arn_cache.lock() = Some(arn.clone());
        Ok(arn)
    }
}
