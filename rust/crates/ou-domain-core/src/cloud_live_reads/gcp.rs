//! The live reads of a Google Cloud project (Node's `LiveRead/GcpLiveRead.ts`), signed in as
//! the connection's service account (Monitoring Viewer, Cloud Asset Viewer, Logs Viewer - no
//! Compute or Cloud Run viewer, so nothing here calls those APIs):
//!
//! - `describe`: Cloud Asset Inventory's current record of the resource (searchAllResources by
//!   its exact full name): its state, location, labels and the attributes Cloud Asset indexes - a
//!   Cloud Run service's revisions and traffic among them. Never the resource's own data
//!   (versionedResources), which can hold an environment.
//! - `recent-events`: the project's Admin Activity audit log entries that name the resource; of
//!   each only the method, the caller, the time and whether it failed.
//! - `quota-usage`: Cloud Monitoring's quota metrics (allocation usage and limit) of the
//!   resource's service in its region.
//! - `read-logs`: Cloud Logging entries.list for a Cloud Run service's revisions, a Compute
//!   Engine VM or a Cloud SQL instance.
//!
//! Every value put into a Logging filter comes from the catalog-checked command, and is escaped
//! for the filter language anyway.

use super::format::{
    count_entries, format_number, live_entries, live_header, live_text, live_time, live_time_of,
    live_usage, value_text, LiveReadText, LIVE_READ_MAX_LOG_LINE_LENGTH,
};
use super::{called, LiveReadFailure, LiveReadTarget};
use crate::cloud_costs::gcp::{encode, read_key, request, sign_in};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_savings::cloud::ConnectionSettings;
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Utc};
use ou_resource_policy::cloud_catalog::{
    get_cloud_integer_flag, get_cloud_resource_kind, CloudParamValue, CloudProvider,
    CLOUD_DEFAULT_EVENT_HOURS, CLOUD_DEFAULT_LOG_MINUTES, CLOUD_DEFAULT_ROW_LIMIT,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const GCP_LIVE_READ_SETUP_HINT: &str = "Run the Google Cloud connection's setup command again: it gives the service account the Monitoring Viewer, Cloud Asset Viewer and Logs Viewer roles OneUptime AI's live reads use.";
const QUOTA_USAGE_METRIC: &str = "serviceruntime.googleapis.com/quota/allocation/usage";
const QUOTA_LIMIT_METRIC: &str = "serviceruntime.googleapis.com/quota/limit";
/// The quota limit is written once a day: a little more than a day is read.
const QUOTA_WINDOW_SECONDS: i64 = 25 * 60 * 60;
const MAX_LOG_PAGES: usize = 3;
const MAX_LABELS: usize = 20;
const MAX_ATTRIBUTES: usize = 20;
const HOUR_MS: i64 = 60 * 60 * 1000;

/// The fields a search answers with, named so Cloud Asset never sends the others:
/// versionedResources and attachedResources carry a resource's own data.
pub const GCP_ASSET_READ_MASK: &str = "name,assetType,displayName,description,location,labels,networkTags,createTime,updateTime,state,additionalAttributes,parentFullResourceName";

/// The fields of a traffic or revision entry shown; any other (a container, its env) never is.
const ENTRY_FIELDS: &[&str] = &[
    "revisionName",
    "revision",
    "percent",
    "tag",
    "latestRevision",
    "type",
];

/// `/^(?:[a-z][a-z0-9-]{4,28}[a-z0-9]|[0-9]{1,20})$/`.
fn is_project(project: &str) -> bool {
    let named = project.len() >= 6
        && project.len() <= 30
        && project.starts_with(|c: char| c.is_ascii_lowercase())
        && project.ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && project
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let numbered = (1..=20).contains(&project.len()) && project.bytes().all(|b| b.is_ascii_digit());
    named || numbered
}

/// An attribute name that may hold an environment, a secret or a key.
fn is_hidden_attribute(key: &str) -> bool {
    let lower = key.to_lowercase();
    [
        "env",
        "secret",
        "token",
        "passw",
        "credential",
        "key",
        "auth",
        "cert",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// An attribute of entries (a service's traffic, its revisions).
fn is_entry_attribute(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower.contains("traffic") || lower.contains("revision")
}

/// `toLoggingString`: a Cloud Logging filter string, backslashes and quotes escaped.
pub fn to_logging_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `plain`: a plain value off Google's JSON as text; "" for an object or a list.
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .filter(|n| n.is_finite())
            .map(format_number)
            .unwrap_or_default(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

fn cut_with_ellipsis(text: &str, max: usize) -> String {
    if super::format::utf16_len(text) > max {
        format!("{}…", super::format::slice_whole(text, max))
    } else {
        text.to_string()
    }
}

/// `shownValue`: plain values as they are, the rest as compact JSON, cut.
fn shown_value(value: &Value, max_length: usize) -> String {
    let text = plain(value);
    if !text.is_empty() || value.is_null() {
        return text;
    }
    if let Value::Array(items) = value {
        if items.iter().all(|item| !plain(item).is_empty()) {
            return items
                .iter()
                .take(20)
                .map(plain)
                .collect::<Vec<_>>()
                .join(", ");
        }
    }
    cut_with_ellipsis(&value.to_string(), max_length)
}

/// `shownGcpAttribute`: one additional attribute of a Cloud Asset record as shown, or `None`:
/// plain values and lists of them; a traffic or revision entry by the fields [`ENTRY_FIELDS`]
/// names; nothing whose name looks like it holds an environment, a secret or a key, and no
/// other object.
pub fn shown_gcp_attribute(key: &str, value: &Value) -> Option<String> {
    if is_hidden_attribute(key) {
        return None;
    }
    let text = plain(value);
    if !text.is_empty() {
        return Some(cut_with_ellipsis(&text, 300));
    }
    let items: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    if !items.is_empty() && items.iter().all(|item| !plain(item).is_empty()) {
        return Some(
            items
                .iter()
                .take(20)
                .map(|item| plain(item))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if !is_entry_attribute(key) {
        return None;
    }
    let entries: Vec<String> = items
        .iter()
        .take(10)
        .map(|item| {
            let entry = item.as_object().cloned().unwrap_or_default();
            ENTRY_FIELDS
                .iter()
                .filter_map(|field| {
                    let shown = entry.get(*field).map(plain).unwrap_or_default();
                    (!shown.is_empty()).then(|| format!("{field}={shown}"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|entry| !entry.is_empty())
        .collect();
    (!entries.is_empty()).then(|| entries.join("; "))
}

fn object_of(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn array_of(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// One read of a Google Cloud project.
struct GcpLiveRead<'a> {
    clouds: &'a Clouds,
    settings: &'a ConnectionSettings,
    target: &'a LiveReadTarget,
    budget: &'a ReadBudget,
    at: DateTime<Utc>,
    token: Option<String>,
    notes: Vec<String>,
}

/// One live read of the command's resource: the text the model reads.
pub async fn read(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    target: &LiveReadTarget,
    budget: &ReadBudget,
    at: DateTime<Utc>,
    secrets: &mut Vec<String>,
) -> Result<String, LiveReadFailure> {
    let mut reader = GcpLiveRead {
        clouds,
        settings,
        target,
        budget,
        at,
        token: None,
        notes: Vec::new(),
    };
    let answer = match target.command.operation.name {
        "describe" => reader.describe().await,
        "recent-events" => reader.recent_events().await,
        "quota-usage" => reader.quota_usage().await,
        "read-logs" => reader.read_logs().await,
        other => Err(LiveReadFailure::Refused(format!(
            "cloud {other} is not one of the reads OneUptime makes on Google Cloud."
        ))),
    };
    if let Some(token) = reader.token.take() {
        secrets.push(token);
    }
    answer
}

impl GcpLiveRead<'_> {
    fn id(&self) -> &str {
        &self.target.resource.id
    }

    fn part(&self, name: &str) -> &str {
        self.target.resource.part(name)
    }

    fn kind_name(&self) -> &'static str {
        get_cloud_resource_kind(CloudProvider::Gcp, self.target.resource.kind)
            .map_or("resource", |kind| kind.display_name)
    }

    fn integer_flag(&self, name: &str, fallback: u32) -> u32 {
        get_cloud_integer_flag(&self.target.command, name).unwrap_or(fallback)
    }

    fn text_flag(&self, name: &str) -> String {
        match self.target.command.flags.get(name) {
            Some(CloudParamValue::Word(word)) => word.clone(),
            _ => String::new(),
        }
    }

    /// The project every call names: the account's own id.
    fn project(&self) -> Result<String, LiveReadFailure> {
        let project = self.target.account_id.trim().to_string();
        if !is_project(&project) {
            return Err(LiveReadFailure::Refused(format!(
                "The account's project id {} is not a Google Cloud project id.",
                live_text(&project, 100, false)
            )));
        }
        Ok(project)
    }

    /// The resource's name without "//service/": "projects/p/locations/l/services/s".
    fn relative_name(&self) -> String {
        let without_slashes = self.id().get(2..).unwrap_or_default();
        match without_slashes.find('/') {
            Some(slash) => without_slashes[slash + 1..].to_string(),
            None => without_slashes.to_string(),
        }
    }

    async fn token(&mut self) -> Result<String, LiveReadFailure> {
        if let Some(token) = &self.token {
            return Ok(token.clone());
        }
        let key = read_key(self.settings)?;
        let token = sign_in(self.clouds, self.settings, &key).await?;
        self.token = Some(token.clone());
        Ok(token)
    }

    async fn call(
        &mut self,
        url: &str,
        body: Option<&Value>,
        step: &str,
        api: &str,
        permission: &str,
    ) -> Result<Value, LiveReadFailure> {
        let token = self.token().await?;
        called(
            permission,
            None,
            request(self.clouds, &token, url, body, step, api, self.budget).await,
        )
    }

    fn header(&self, calls: &[&str], subject: &str) -> LiveReadText {
        LiveReadText::new(live_header("Google Cloud", &self.at, calls, subject))
    }

    fn finish(&self, mut text: LiveReadText) -> String {
        for note in &self.notes {
            text.note(note);
        }
        text.text()
    }

    // ---- describe -------------------------------------------------------------------------

    async fn describe(&mut self) -> Result<String, LiveReadFailure> {
        let url = format!(
            "{}/projects/{}:searchAllResources?query={}&readMask={}&pageSize=5",
            self.clouds.endpoints.gcp_asset(),
            encode(&self.project()?),
            encode(&format!("name={}", to_logging_string(self.id()))),
            encode(GCP_ASSET_READ_MASK)
        );
        let answer = self
            .call(
                &url,
                None,
                "asset search",
                "cloudasset.googleapis.com",
                "cloudasset.assets.searchAllResources",
            )
            .await?;
        let Some(asset) = array_of(answer.get("results"))
            .into_iter()
            .filter_map(|raw| raw.as_object().cloned())
            .find(|candidate| text_of(candidate.get("name")) == self.id())
        else {
            return Err(LiveReadFailure::NotFound(format!(
                "Cloud Asset Inventory has no {} {} in project {}: it may have been deleted since OneUptime listed it, or created in the last few minutes.",
                self.kind_name(),
                live_text(self.id(), 300, false),
                self.target.account_id
            )));
        };
        let mut text = self.header(
            &["Cloud Asset searchAllResources"],
            &format!("{} {}", self.kind_name(), self.id()),
        );
        text.fact_value("asset type", asset.get("assetType"));
        text.fact_value("display name", asset.get("displayName"));
        text.fact_value("state", asset.get("state"));
        text.fact_value("location", asset.get("location"));
        text.fact_value("description", asset.get("description"));
        text.fact(
            "created",
            &live_time(
                &asset.get("createTime").map(plain).unwrap_or_default(),
                false,
            ),
        );
        text.fact(
            "updated",
            &live_time(
                &asset.get("updateTime").map(plain).unwrap_or_default(),
                false,
            ),
        );
        text.fact_value("parent", asset.get("parentFullResourceName"));
        let labels = object_of(asset.get("labels"));
        text.list(
            "labels",
            &live_entries(Some(&labels), MAX_LABELS),
            Some(count_entries(asset.get("labels"))),
            None,
            None,
        );
        text.fact(
            "network tags",
            &array_of(asset.get("networkTags"))
                .iter()
                .take(MAX_LABELS)
                .map(plain)
                .collect::<Vec<_>>()
                .join(", "),
        );
        let attributes = object_of(asset.get("additionalAttributes"));
        let mut shown: Vec<(String, String)> = attributes
            .iter()
            .filter_map(|(key, value)| {
                shown_gcp_attribute(key, value).map(|shown| (key.clone(), shown))
            })
            .collect();
        // A Cloud Run service's revisions and traffic, when Cloud Asset has them, first.
        shown.sort_by(|a, b| {
            let weight = |key: &str| u8::from(!is_entry_attribute(key));
            weight(&a.0)
                .cmp(&weight(&b.0))
                .then_with(|| a.0.encode_utf16().cmp(b.0.encode_utf16()))
        });
        let total = shown.len();
        text.list(
            "attributes",
            &shown
                .into_iter()
                .take(MAX_ATTRIBUTES)
                .map(|(key, value)| format!("{key}: {value}"))
                .collect::<Vec<_>>(),
            Some(total),
            None,
            None,
        );
        Ok(self.finish(text))
    }

    // ---- recent-events --------------------------------------------------------------------

    /// The Logging filter of the entries that name the resource (or a part of it).
    fn audit_resource_filter(&self) -> String {
        let relative = self.relative_name();
        let mut names = vec![
            format!("protoPayload.resourceName={}", to_logging_string(&relative)),
            format!(
                "protoPayload.resourceName:{}",
                to_logging_string(&format!("{relative}/"))
            ),
        ];
        // Cloud Run's v1 API names a service "namespaces/<project>/services/<name>".
        if self.target.resource.kind == Some("cloud-run-service") {
            names.push(format!(
                "protoPayload.resourceName={}",
                to_logging_string(&format!(
                    "namespaces/{}/services/{}",
                    self.part("project"),
                    self.part("name")
                ))
            ));
        }
        format!("({})", names.join(" OR "))
    }

    async fn list_entries(
        &mut self,
        filter: &str,
        limit: usize,
        step: &str,
    ) -> Result<Vec<Map<String, Value>>, LiveReadFailure> {
        let mut entries: Vec<Map<String, Value>> = Vec::new();
        let mut page_token = String::new();
        let project = self.project()?;
        let url = format!("{}/entries:list", self.clouds.endpoints.gcp_logging());
        for _ in 0..MAX_LOG_PAGES {
            if entries.len() >= limit {
                break;
            }
            let mut body = json!({
                "resourceNames": [format!("projects/{project}")],
                "filter": filter,
                "orderBy": "timestamp desc",
                "pageSize": limit.min(1000),
            });
            if !page_token.is_empty() {
                body["pageToken"] = json!(page_token);
            }
            let answer = self
                .call(
                    &url,
                    Some(&body),
                    step,
                    "logging.googleapis.com",
                    "logging.logEntries.list",
                )
                .await?;
            for raw in array_of(answer.get("entries")) {
                if entries.len() < limit {
                    entries.push(raw.as_object().cloned().unwrap_or_default());
                }
            }
            let next = text_of(answer.get("nextPageToken"));
            if next.is_empty() || next == page_token {
                break;
            }
            page_token = next;
        }
        Ok(entries)
    }

    async fn recent_events(&mut self) -> Result<String, LiveReadFailure> {
        let hours = self.integer_flag("hours", CLOUD_DEFAULT_EVENT_HOURS);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let project = self.project()?;
        let start = self.at - chrono::Duration::milliseconds(i64::from(hours) * HOUR_MS);
        let span = format!(
            "in the last {hours} hour{}",
            if hours == 1 { "" } else { "s" }
        );
        let filter = format!(
            "logName={} AND {} AND timestamp>={}",
            to_logging_string(&format!(
                "projects/{project}/logs/cloudaudit.googleapis.com%2Factivity"
            )),
            self.audit_resource_filter(),
            to_logging_string(&live_time_of(&start, true))
        );
        let entries = self
            .list_entries(&filter, limit, "audit log request")
            .await?;
        let relative = self.relative_name();
        let mut text = self.header(
            &["Cloud Logging entries.list (Admin Activity audit log)"],
            &format!(
                "what was done to {} {} {span}, newest first",
                self.kind_name(),
                self.id()
            ),
        );
        let events: Vec<String> = entries
            .iter()
            .map(|entry| {
                let payload = object_of(entry.get("protoPayload"));
                let status = object_of(payload.get("status"));
                let code = status.get("code").and_then(Value::as_f64);
                let failed = code.is_some_and(|code| code != 0.0);
                let caller =
                    text_of(object_of(payload.get("authenticationInfo")).get("principalEmail"));
                let target = text_of(payload.get("resourceName"));
                let message = text_of(status.get("message"));
                format!(
                    "{} {}{}{}{}",
                    live_time(&text_of(entry.get("timestamp")), false),
                    text_of(payload.get("methodName")),
                    if caller.is_empty() {
                        String::new()
                    } else {
                        format!(" by {caller}")
                    },
                    if !target.is_empty() && target != relative {
                        format!(" on {target}")
                    } else {
                        String::new()
                    },
                    if failed {
                        format!(
                            ", failed: {}{}",
                            format_number(code.unwrap_or_default()),
                            if message.is_empty() {
                                String::new()
                            } else {
                                format!(" {message}")
                            }
                        )
                    } else {
                        String::new()
                    }
                )
            })
            .collect();
        text.list("events", &events, None, Some(&format!("none {span}")), None);
        Ok(self.finish(text))
    }

    // ---- quota-usage ----------------------------------------------------------------------

    /// One quota metric's series in the window: each its labels and its latest value.
    async fn quota_series(
        &mut self,
        project: &str,
        metric_type: &str,
    ) -> Result<Vec<QuotaSeries>, LiveReadFailure> {
        let start = self.at - chrono::Duration::seconds(QUOTA_WINDOW_SECONDS);
        let url = format!(
            "{}/projects/{}/timeSeries?filter={}&interval.startTime={}&interval.endTime={}&aggregation.alignmentPeriod={}s&aggregation.perSeriesAligner=ALIGN_NEXT_OLDER",
            self.clouds.endpoints.gcp_monitoring(),
            encode(project),
            encode(&format!("metric.type = \"{metric_type}\"")),
            encode(&live_time_of(&start, true)),
            encode(&live_time_of(&self.at, true)),
            QUOTA_WINDOW_SECONDS
        );
        let answer = self
            .call(
                &url,
                None,
                "time series request",
                "monitoring.googleapis.com",
                "monitoring.timeSeries.list",
            )
            .await?;
        Ok(array_of(answer.get("timeSeries"))
            .iter()
            .map(|series| {
                let labels = |key: &str| -> BTreeMap<String, String> {
                    object_of(object_of(series.get(key)).get("labels"))
                        .into_iter()
                        .map(|(name, value)| (name, value_text(&value)))
                        .collect()
                };
                // Newest first: the first point is the latest value.
                let value = array_of(series.get("points"))
                    .first()
                    .map(|point| object_of(point.get("value")))
                    .and_then(|value| {
                        value
                            .get("int64Value")
                            .and_then(|v| {
                                v.as_str()
                                    .and_then(|t| t.parse::<f64>().ok())
                                    .or_else(|| v.as_f64())
                            })
                            .or_else(|| value.get("doubleValue").and_then(Value::as_f64))
                    })
                    .unwrap_or(f64::NAN);
                QuotaSeries {
                    metric_labels: labels("metric"),
                    resource_labels: labels("resource"),
                    value,
                }
            })
            .collect())
    }

    async fn quota_usage(&mut self) -> Result<String, LiveReadFailure> {
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let project = self.project()?;
        let named = self.part("service").to_string();
        // Cloud SQL's quotas are sqladmin's.
        let service = if named == "cloudsql.googleapis.com" {
            "sqladmin.googleapis.com".to_string()
        } else {
            named
        };
        let region = self
            .target
            .resource
            .region
            .clone()
            .filter(|region| !region.is_empty())
            .or_else(|| {
                self.target
                    .inventory
                    .as_ref()
                    .map(|row| row.region.clone())
                    .filter(|region| !region.is_empty())
            })
            .unwrap_or_default();
        let is_here = |series: &QuotaSeries| {
            let location = series
                .resource_labels
                .get("location")
                .cloned()
                .unwrap_or_default();
            series.resource_labels.get("service").map(String::as_str) == Some(service.as_str())
                && (location == "global"
                    || (!region.is_empty()
                        && (location == region || location.starts_with(&format!("{region}-")))))
        };
        let key_of = |series: &QuotaSeries| {
            format!(
                "{}|{}",
                series
                    .metric_labels
                    .get("quota_metric")
                    .cloned()
                    .unwrap_or_default(),
                series
                    .resource_labels
                    .get("location")
                    .cloned()
                    .unwrap_or_default()
            )
        };
        let usages: Vec<QuotaSeries> = self
            .quota_series(&project, QUOTA_USAGE_METRIC)
            .await?
            .into_iter()
            .filter(|series| is_here(series))
            .collect();
        let limits: Vec<QuotaSeries> = self
            .quota_series(&project, QUOTA_LIMIT_METRIC)
            .await?
            .into_iter()
            .filter(|series| is_here(series))
            .collect();
        let mut used: BTreeMap<String, f64> = BTreeMap::new();
        for series in &usages {
            if series.value.is_finite() {
                let key = key_of(series);
                let current = used.get(&key).copied().unwrap_or(0.0);
                used.insert(key, series.value.max(current));
            }
        }
        // Of several limits of one quota and location, the tightest is the one that binds.
        let mut tightest: Vec<(String, f64, String)> = Vec::new();
        for series in &limits {
            let key = key_of(series);
            if !series.value.is_finite() || series.value < 0.0 {
                continue;
            }
            let name = series
                .metric_labels
                .get("limit_name")
                .cloned()
                .unwrap_or_default();
            match tightest.iter_mut().find(|(known, _, _)| *known == key) {
                Some(entry) if series.value < entry.1 => {
                    entry.1 = series.value;
                    entry.2 = name;
                }
                Some(_) => {}
                None => tightest.push((key, series.value, name)),
            }
        }
        let mut rows: Vec<(String, f64, String)> = tightest
            .into_iter()
            .map(|(key, quota, name)| {
                let (metric, location) = key.split_once('|').unwrap_or((&key, ""));
                let usage = used.get(&key).copied();
                let ratio = match usage {
                    Some(usage) if quota > 0.0 => usage / quota,
                    _ => -1.0,
                };
                let shown = format!(
                    "{metric}{} in {location}: {}",
                    if name.is_empty() {
                        String::new()
                    } else {
                        format!(" ({name})")
                    },
                    match usage {
                        Some(usage) => live_usage(usage, quota, None),
                        None => format!("limit {}, usage not reported", format_number(quota)),
                    }
                );
                (key.clone(), ratio, shown)
            })
            .collect();
        rows.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        let total = rows.len();
        let mut text = self.header(
            &["Cloud Monitoring timeSeries.list (quota allocation usage and limit)"],
            &format!(
                "the {service} quotas of project {project}{}, for {} {}, highest usage first",
                if region.is_empty() {
                    String::new()
                } else {
                    format!(" in {region}")
                },
                self.kind_name(),
                self.id()
            ),
        );
        text.list(
            "quotas",
            &rows
                .into_iter()
                .take(limit)
                .map(|(_, _, shown)| shown)
                .collect::<Vec<_>>(),
            Some(total),
            Some(&format!(
                "none: Cloud Monitoring reported no {service} quota in the last 25 hours{}",
                if region.is_empty() {
                    String::new()
                } else {
                    format!(" for {region}")
                }
            )),
            None,
        );
        if region.is_empty() {
            self.notes.push(
                "The resource is in no region: only the project-wide (global) quotas are shown."
                    .to_string(),
            );
        }
        Ok(self.finish(text))
    }

    // ---- read-logs ------------------------------------------------------------------------

    /// The Logging filter of the resource's own log entries.
    fn log_resource_filter(&self) -> Result<String, LiveReadFailure> {
        Ok(match self.target.resource.kind {
            Some("cloud-run-service") => format!(
                "resource.type=\"cloud_run_revision\" AND resource.labels.service_name={} AND resource.labels.location={}",
                to_logging_string(self.part("name")),
                to_logging_string(self.part("location"))
            ),
            Some("compute-instance") => format!(
                "resource.type=\"gce_instance\" AND labels.\"compute.googleapis.com/resource_name\"={} AND resource.labels.zone={}",
                to_logging_string(self.part("name")),
                to_logging_string(self.part("zone"))
            ),
            Some("cloud-sql-instance") => format!(
                "resource.type=\"cloudsql_database\" AND resource.labels.database_id={}",
                to_logging_string(&format!("{}:{}", self.project()?, self.part("name")))
            ),
            _ => {
                return Err(LiveReadFailure::Refused(format!(
                    "cloud read-logs reads the Cloud Logging entries of a Cloud Run service, a Compute Engine VM or a Cloud SQL instance on Google Cloud; {} is none of those.",
                    live_text(self.id(), 200, false)
                )))
            }
        })
    }

    /// What one log entry says: its text, its JSON's message, or its HTTP request.
    fn entry_text(entry: &Map<String, Value>) -> String {
        let http = object_of(entry.get("httpRequest"));
        let part = |key: &str| http.get(key).map(plain).unwrap_or_default();
        let request = if part("status").is_empty() {
            String::new()
        } else {
            format!(
                "{} {} {}{}",
                part("requestMethod"),
                part("requestUrl"),
                part("status"),
                if part("latency").is_empty() {
                    String::new()
                } else {
                    format!(" {}", part("latency"))
                }
            )
        };
        let payload = object_of(entry.get("jsonPayload"));
        let audit = object_of(entry.get("protoPayload"));
        let first = [
            entry.get("textPayload").map(plain),
            payload.get("message").map(plain),
            payload.get("msg").map(plain),
            payload.get("textPayload").map(plain),
            payload.get("log").map(plain),
            audit.get("methodName").map(plain),
        ]
        .into_iter()
        .flatten()
        .find(|text| !text.is_empty());
        let said = first.unwrap_or_else(|| {
            if payload.is_empty() {
                String::new()
            } else {
                shown_value(
                    &Value::Object(payload.clone()),
                    LIVE_READ_MAX_LOG_LINE_LENGTH,
                )
            }
        });
        [request, said]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    async fn read_logs(&mut self) -> Result<String, LiveReadFailure> {
        let minutes = self.integer_flag("minutes", CLOUD_DEFAULT_LOG_MINUTES);
        let limit = self.integer_flag("limit", CLOUD_DEFAULT_ROW_LIMIT) as usize;
        let filter = self.text_flag("filter");
        let start = self.at - chrono::Duration::minutes(i64::from(minutes));
        let query = format!(
            "{} AND timestamp>={}{}",
            self.log_resource_filter()?,
            to_logging_string(&live_time_of(&start, true)),
            if filter.is_empty() {
                String::new()
            } else {
                format!(" AND {}", to_logging_string(&filter))
            }
        );
        let entries = self
            .list_entries(&query, limit, "log entries request")
            .await?;
        let span = format!(
            "the last {minutes} minute{}",
            if minutes == 1 { "" } else { "s" }
        );
        let containing = if filter.is_empty() {
            String::new()
        } else {
            format!(", containing \"{filter}\"")
        };
        let mut text = self.header(
            &["Cloud Logging entries.list"],
            &format!(
                "log lines of {} {}, {span}{containing}, newest first",
                self.kind_name(),
                self.id()
            ),
        );
        let lines: Vec<String> = entries
            .iter()
            .map(|entry| {
                let severity = text_of(entry.get("severity"));
                format!(
                    "{}{} {}",
                    live_time(&text_of(entry.get("timestamp")), true),
                    if !severity.is_empty() && severity != "DEFAULT" {
                        format!(" {severity}")
                    } else {
                        String::new()
                    },
                    live_text(
                        &Self::entry_text(entry),
                        LIVE_READ_MAX_LOG_LINE_LENGTH,
                        true
                    )
                )
            })
            .collect();
        text.list(
            "lines",
            &lines,
            None,
            Some(&format!(
                "none in {span}{}",
                if filter.is_empty() {
                    String::new()
                } else {
                    format!(" containing \"{filter}\"")
                }
            )),
            Some(LIVE_READ_MAX_LOG_LINE_LENGTH + 200),
        );
        Ok(self.finish(text))
    }
}

/// One quota series: its labels and its latest value.
#[derive(Debug, Clone)]
struct QuotaSeries {
    metric_labels: BTreeMap<String, String>,
    resource_labels: BTreeMap<String, String>,
    value: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::Router;
    use base64::Engine as _;
    use ou_resource_policy::cloud_catalog::parse_cloud_command;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn test_gcp_settings(
        token_uri: &str,
    ) -> Result<ConnectionSettings, Box<dyn std::error::Error>> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'_> = key.as_der()?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n");
        let sa = json!({
            "type": "service_account",
            "project_id": "acme-prod-1",
            "private_key_id": "kid-test-12345",
            "private_key": pem,
            "client_email": "reader@acme-prod-1.iam.gserviceaccount.com",
            "token_uri": token_uri,
        })
        .to_string();
        Ok(ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".to_string(),
            config: Map::from_iter([("projectId".into(), json!("acme-prod-1"))]),
            secrets: Map::from_iter([("serviceAccountJson".into(), json!(sa))]),
        })
    }

    fn make_target(
        argv: &[&str],
        account_id: &str,
    ) -> Result<LiveReadTarget, Box<dyn std::error::Error>> {
        let args: Vec<String> = argv.iter().map(|s| (*s).to_string()).collect();
        let command = parse_cloud_command(CloudProvider::Gcp, &args).map_err(|e| e.to_string())?;
        let resource = command.resource.clone().ok_or("parsed resource")?;
        Ok(LiveReadTarget {
            command,
            resource,
            account_id: account_id.to_string(),
            inventory: None,
        })
    }

    #[tokio::test]
    async fn gcp_live_read_covers_describe_events_quotas_logs_and_helpers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers
        assert_eq!(to_logging_string(r#"a"b\c"#), r#""a\"b\\c""#);
        assert!(is_project("acme-prod-1"));
        assert!(is_project("123456789"));
        assert!(!is_project("BAD_PROJECT"));
        assert_eq!(shown_gcp_attribute("envVars", &json!("secret")), None);
        assert_eq!(
            shown_gcp_attribute("plainStr", &json!("ok")).as_deref(),
            Some("ok")
        );
        assert_eq!(
            shown_gcp_attribute("arr", &json!(["a", "b"])).as_deref(),
            Some("a, b")
        );
        assert_eq!(shown_gcp_attribute("otherObj", &json!({"x": 1})), None);
        assert!(shown_gcp_attribute(
            "traffic",
            &json!([{"revisionName": "rev-1", "percent": 100, "secret": "hidden"}])
        )
        .is_some_and(|s| s.contains("revisionName=rev-1") && !s.contains("hidden")));
        assert_eq!(shown_value(&json!(["x", 2]), 50), "x, 2");
        assert!(shown_value(&json!({"a": "long".repeat(20)}), 12).ends_with('…'));

        let run_id = "//run.googleapis.com/projects/acme-prod-1/locations/us-central1/services/api";
        let vm_id =
            "//compute.googleapis.com/projects/acme-prod-1/zones/us-central1-a/instances/web-1";
        let sql_id = "//sqladmin.googleapis.com/projects/acme-prod-1/instances/pg-1";

        let app = Router::new()
            .route(
                "/token",
                post(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "gcp-live-tok", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/{*rest}",
                get(|Path(rest): Path<String>| async move {
                    if rest.contains("searchAllResources") {
                        return (
                            StatusCode::OK,
                            json!({
                                "results": [{
                                    "name": "//run.googleapis.com/projects/acme-prod-1/locations/us-central1/services/api",
                                    "assetType": "run.googleapis.com/Service",
                                    "displayName": "api",
                                    "state": "READY",
                                    "location": "us-central1",
                                    "description": "Main API",
                                    "createTime": "2026-01-01T00:00:00Z",
                                    "updateTime": "2026-01-02T00:00:00Z",
                                    "parentFullResourceName": "//cloudresourcemanager.googleapis.com/projects/acme-prod-1",
                                    "labels": {"env": "prod"},
                                    "networkTags": ["web"],
                                    "additionalAttributes": {
                                        "secretKey": "must-hide",
                                        "traffic": [{"revisionName": "api-00001", "percent": 100}],
                                        "ingress": "all"
                                    }
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("timeSeries") {
                        return (
                            StatusCode::OK,
                            json!({
                                "timeSeries": [
                                    {
                                        "metric": { "labels": { "quota_metric": "sqladmin.googleapis.com/instances", "limit_name": "InstancesPerProject" } },
                                        "resource": { "labels": { "service": "sqladmin.googleapis.com", "location": "global" } },
                                        "points": [{ "value": { "int64Value": "10" } }]
                                    },
                                    {
                                        "metric": { "labels": { "quota_metric": "sqladmin.googleapis.com/instances", "limit_name": "TightLimit" } },
                                        "resource": { "labels": { "service": "sqladmin.googleapis.com", "location": "global" } },
                                        "points": [{ "value": { "doubleValue": 5.0 } }]
                                    }
                                ]
                            })
                            .to_string(),
                        );
                    }
                    (StatusCode::OK, "{}".to_string())
                })
                .post(|Path(rest): Path<String>, body: String| async move {
                    if rest.contains("token") {
                        return (
                            StatusCode::OK,
                            json!({"access_token": "gcp-live-tok", "expires_in": 3600}).to_string(),
                        );
                    }
                    if rest.contains("entries:list") {
                        if body.contains("cloudaudit") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "entries": [
                                        {
                                            "timestamp": "2026-12-18T10:00:00Z",
                                            "protoPayload": {
                                                "methodName": "google.cloud.run.v2.Services.UpdateService",
                                                "resourceName": "projects/acme-prod-1/locations/us-central1/services/api/revisions/r1",
                                                "authenticationInfo": { "principalEmail": "dev@acme.com" },
                                                "status": { "code": 7, "message": "denied" }
                                            }
                                        }
                                    ]
                                })
                                .to_string(),
                            );
                        }
                        return (
                            StatusCode::OK,
                            json!({
                                "entries": [
                                    {
                                        "timestamp": "2026-12-18T10:01:00Z",
                                        "severity": "ERROR",
                                        "httpRequest": { "requestMethod": "GET", "requestUrl": "/health", "status": 500, "latency": "0.12s" },
                                        "jsonPayload": { "message": "db down" }
                                    },
                                    {
                                        "timestamp": "2026-12-18T10:00:00Z",
                                        "severity": "DEFAULT",
                                        "jsonPayload": { "custom": 123 }
                                    }
                                ]
                            })
                            .to_string(),
                        );
                    }
                    (StatusCode::OK, "{}".to_string())
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "k".to_string(),
                secret_access_key: "s".to_string(),
                session_token: None,
            },
        )?;
        let settings = test_gcp_settings("https://oauth2.googleapis.com/token")?;
        let budget = ReadBudget::new(20, std::time::Duration::from_secs(10));
        let now = Utc::now();
        let mut secrets = Vec::new();

        // 1. describe found (Cloud Run service) + NotFound (VM not in Asset response)
        let t_desc = make_target(&["cloud", "describe", run_id], "acme-prod-1")?;
        let desc = read(&clouds, &settings, &t_desc, &budget, now, &mut secrets)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(desc.contains("run.googleapis.com/Service"));
        assert!(desc.contains("revisionName=api-00001"));
        assert!(!desc.contains("must-hide"));
        assert!(secrets.iter().any(|s| s == "gcp-live-tok"));

        let t_missing = make_target(&["cloud", "describe", vm_id], "acme-prod-1")?;
        assert!(matches!(
            read(&clouds, &settings, &t_missing, &budget, now, &mut secrets).await,
            Err(LiveReadFailure::NotFound(_))
        ));

        // 2. recent-events (Cloud Run v1 namespace filter + failed audit status)
        let t_ev = make_target(
            &["cloud", "recent-events", run_id, "--hours", "1"],
            "acme-prod-1",
        )?;
        let ev = read(&clouds, &settings, &t_ev, &budget, now, &mut secrets)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(
            ev.contains("UpdateService") && ev.contains("dev@acme.com") && ev.contains("failed: 7")
        );

        // 3. quota-usage (Cloud SQL -> sqladmin mapping + no-region global note)
        let t_q = make_target(&["cloud", "quota-usage", sql_id], "acme-prod-1")?;
        let q = read(&clouds, &settings, &t_q, &budget, now, &mut secrets)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(q.contains("sqladmin.googleapis.com/instances"));
        assert!(q.contains("only the project-wide (global) quotas"));

        // 4. read-logs (Cloud Run, GCE VM, Cloud SQL, and filtered)
        for id in [run_id, vm_id, sql_id] {
            let t_log = make_target(
                &[
                    "cloud",
                    "read-logs",
                    id,
                    "--minutes",
                    "5",
                    "--filter",
                    "down",
                ],
                "acme-prod-1",
            )?;
            let logs = read(&clouds, &settings, &t_log, &budget, now, &mut secrets)
                .await
                .map_err(|e| format!("{e:?}"))?;
            assert!(logs.contains("GET /health 500 0.12s db down"), "{logs}");
        }

        // 5. Invalid project id refused
        let t_bad_proj = make_target(&["cloud", "describe", run_id], "BAD_ID")?;
        assert!(matches!(
            read(&clouds, &settings, &t_bad_proj, &budget, now, &mut secrets).await,
            Err(LiveReadFailure::Refused(_))
        ));
        Ok(())
    }
}
