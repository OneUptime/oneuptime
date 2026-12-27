//! `HOST`'s DNS-01 challenge through Cloudflare's API (#12984, Node's `CloudflareDns`).
//!
//! `ACME_DNS_CLOUDFLARE_API_TOKEN` is an API token with Zone > Zone > Read, to find `HOST`'s zone
//! by its name, and Zone > DNS > Edit, to add the challenge's TXT record and remove it again.
//! Cloudflare says nothing of when its name servers serve a record. They do within seconds of
//! the answer that adds it, so it is given [`SERVED_WITHIN`] before the ACME server looks.

use super::{client, send, zone_candidates_of, AcmeDnsProvider, AcmeDnsRecord};
use async_trait::async_trait;
use parking_lot::Mutex;
use reqwest::{Client, Method};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

pub(super) const TITLE: &str = "Cloudflare";

const API_URL: &str = "https://api.cloudflare.com/client/v4";

/// The shortest TTL Cloudflare takes on every plan.
const RECORD_TTL_SECONDS: u32 = 120;

/// How long a record is given to reach Cloudflare's name servers, as long as Certbot gives it.
const SERVED_WITHIN: Duration = Duration::from_secs(10);

const TOKEN_HINT: &str = "Check ACME_DNS_CLOUDFLARE_API_TOKEN: an API token of the Cloudflare account whose zone holds HOST, with Zone > Zone > Read and Zone > DNS > Edit for that zone.";

/// Cloudflare's DNS.
pub struct CloudflareDns {
    api_url: String,
    api_token: String,
    http: Client,
    served_within: Duration,
    /// The zone and the ID of each record this process added, to remove it by.
    added: Mutex<HashMap<AcmeDnsRecord, (String, String)>>,
}

impl fmt::Debug for CloudflareDns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudflareDns")
            .field("api_url", &self.api_url)
            .finish_non_exhaustive()
    }
}

/// One call of the API, and what it is for, as the error says it: `add the TXT record ...`.
struct Call<'a> {
    method: Method,
    path: &'a [&'a str],
    query: &'a [(&'a str, &'a str)],
    body: Option<Value>,
    step: String,
}

impl CloudflareDns {
    /// The zones `api_token` may edit.
    ///
    /// # Errors
    ///
    /// When no HTTP client can be made.
    pub fn new(api_token: impl Into<String>) -> Result<Self, String> {
        Ok(Self {
            api_url: API_URL.to_string(),
            api_token: api_token.into(),
            http: client()?,
            served_within: SERVED_WITHIN,
            added: Mutex::new(HashMap::new()),
        })
    }

    /// The same, asked at `api_url`, which serves a record at once (a test's).
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_api(mut self, api_url: impl Into<String>) -> Self {
        self.api_url = api_url.into();
        self.served_within = Duration::ZERO;
        self
    }

    /// The zone whose name the record's name ends with, nearest first.
    async fn find_zone_id(&self, record_name: &str) -> Result<String, String> {
        for candidate in zone_candidates_of(record_name) {
            let answer = self
                .call(Call {
                    method: Method::GET,
                    path: &["zones"],
                    query: &[("name", &candidate)],
                    body: None,
                    step: format!("find the zone of {record_name}"),
                })
                .await?;
            let found = objects(answer.get("result")).find_map(|zone| {
                let name = zone.get("name")?.as_str()?;
                (name.to_lowercase() == candidate)
                    .then(|| zone.get("id")?.as_str())
                    .flatten()
            });
            if let Some(id) = found {
                return Ok(id.to_string());
            }
        }
        Err(format!(
            "Cloudflare has no zone that holds {record_name}, as far as ACME_DNS_CLOUDFLARE_API_TOKEN may see. {TOKEN_HINT}"
        ))
    }

    /// The IDs of the zone's TXT records of that name and value.
    async fn find_record_ids(
        &self,
        zone_id: &str,
        record: &AcmeDnsRecord,
    ) -> Result<Vec<String>, String> {
        let answer = self
            .call(Call {
                method: Method::GET,
                path: &["zones", zone_id, "dns_records"],
                query: &[("type", "TXT"), ("name", &record.name)],
                body: None,
                step: format!("find the TXT record {}", record.name),
            })
            .await?;
        Ok(objects(answer.get("result"))
            .filter(|found| unquoted(found.get("content")) == record.value)
            .filter_map(|found| Some(found.get("id")?.as_str()?.to_string()))
            .collect())
    }

    /// Asks the API: its answer, or why it refused. A record to remove that is gone already is
    /// nothing to do.
    async fn call(&self, call: Call<'_>) -> Result<Map<String, Value>, String> {
        let Call {
            method,
            path,
            query,
            body,
            step,
        } = call;
        let is_removal = method == Method::DELETE;
        let mut url = reqwest::Url::parse(&self.api_url)
            .map_err(|err| format!("Cloudflare's API has no address to be asked at: {err}"))?;
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.extend(path);
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self
            .http
            .request(method, url)
            .bearer_auth(&self.api_token)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = &body {
            request = request.json(body);
        }
        let response = send(request).await.map_err(|reason| {
            format!("OneUptime could not reach Cloudflare's API (api.cloudflare.com) to {step}: {reason}. Let this server make HTTPS requests to api.cloudflare.com, or set HTTPS_PROXY to the proxy it must go through.")
        })?;
        // Not JSON: its status says what happened.
        let answer = serde_json::from_str::<Value>(&response.body)
            .ok()
            .and_then(|answer| match answer {
                Value::Object(answer) => Some(answer),
                _ => None,
            })
            .unwrap_or_default();
        let is_success = answer.get("success") != Some(&Value::Bool(false));
        if (response.is_success() && is_success) || (is_removal && response.status == 404) {
            return Ok(answer);
        }
        let errors = objects(answer.get("errors"))
            .map(|error| {
                let message = error.get("message").and_then(Value::as_str).unwrap_or("");
                let message = message.trim();
                let message = message.strip_suffix('.').unwrap_or(message);
                match error.get("code") {
                    Some(Value::String(code)) => format!("{message} ({code})"),
                    Some(code) => format!("{message} ({code})"),
                    None => message.to_string(),
                }
            })
            .filter(|error| !error.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        let reason = if errors.is_empty() {
            format!("it answered {}", response.status)
        } else {
            errors
        };
        // What to change, after what happened, when Cloudflare refuses the token.
        let hint = if matches!(response.status, 401 | 403) {
            format!(" {TOKEN_HINT}")
        } else {
            String::new()
        };
        Err(format!("Cloudflare refused to {step}: {reason}.{hint}"))
    }
}

/// The objects of a JSON list.
fn objects(value: Option<&Value>) -> impl Iterator<Item = &Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
}

/// A TXT record's content, as Cloudflare may give it back in quotes.
fn unquoted(content: Option<&Value>) -> &str {
    let text = content.and_then(Value::as_str).unwrap_or("").trim();
    text.strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(text)
}

#[async_trait]
impl AcmeDnsProvider for CloudflareDns {
    fn title(&self) -> &'static str {
        TITLE
    }

    async fn add_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String> {
        let zone_id = self.find_zone_id(&record.name).await?;
        let answer = self
            .call(Call {
                method: Method::POST,
                path: &["zones", &zone_id, "dns_records"],
                query: &[],
                body: Some(json!({
                    "type": "TXT",
                    "name": record.name,
                    "content": record.value,
                    "ttl": RECORD_TTL_SECONDS,
                })),
                step: format!("add the TXT record {}", record.name),
            })
            .await?;
        let id = answer
            .get("result")
            .and_then(|created| created.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        if let Some(id) = id {
            self.added
                .lock()
                .insert(record.clone(), (zone_id, id.to_string()));
        }
        tokio::time::sleep(self.served_within).await;
        Ok(())
    }

    async fn remove_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String> {
        let added = self.added.lock().get(record).cloned();
        let (zone_id, record_ids) = match added {
            Some((zone_id, id)) => (zone_id, vec![id]),
            None => {
                let zone_id = self.find_zone_id(&record.name).await?;
                let ids = self.find_record_ids(&zone_id, record).await?;
                (zone_id, ids)
            }
        };
        for id in record_ids {
            self.call(Call {
                method: Method::DELETE,
                path: &["zones", &zone_id, "dns_records", &id],
                query: &[],
                body: None,
                step: format!("remove the TXT record {}", record.name),
            })
            .await?;
        }
        self.added.lock().remove(record);
        Ok(())
    }
}
