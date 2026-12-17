//! What Azure says of an App Service app's instances and deployments (Node's
//! `Types/Cloud/AppServiceSiteActivity.ts`, #10294), and the parts of an
//! Azure resource id (`parseAzureResourceId` of
//! `Types/Cloud/CloudMonitoredResource.ts`).
//!
//! Resource Manager answers these for any reader of the site (the
//! Monitoring Reader role a cloud connection's app has):
//!
//! - `GET {site}/instances?api-version=2023-12-01`: its scale-out instances,
//!   each named by its instance id (`WEBSITE_INSTANCE_ID`, which the App
//!   Service resource detectors put in `service.instance.id`), with its
//!   `properties.state` `READY`, `STOPPED` or `UNKNOWN`;
//! - `GET {site}/deployments?api-version=2023-12-01`: its deployments as Kudu
//!   keeps them - id, status (Kudu's `DeployStatus`: 0 pending, 1 building,
//!   2 deploying, 3 failed, 4 succeeded), whether it is the active one,
//!   author, deployer, message and times;
//! - `GET {site}/config/web?api-version=2023-12-01`: its configuration, whose
//!   `linuxFxVersion` or `windowsFxVersion` (`DOCKER|registry/checkout:1.4.2`)
//!   names the image a container app runs. Never its app settings, which
//!   Resource Manager keeps behind a list action no reader is given.
//!
//! This module reads those answers - only the fields named here - into what
//! an app's page shows (`readAppServiceSiteActivity` on the Dashboard reads
//! it back), and its tests feed it Azure's own answers.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// The api-version every read of a site is made at.
pub const APP_SERVICE_SITE_API_VERSION: &str = "2023-12-01";

/// The most instances kept from one read.
pub const APP_SERVICE_MAX_INSTANCES: usize = 100;

/// The most deployments kept from one read.
pub const APP_SERVICE_MAX_DEPLOYMENTS: usize = 20;

/// The longest text kept of a deployment's message, author or deployer.
pub const APP_SERVICE_MAX_TEXT_LENGTH: usize = 200;

/// The longest ARM id read: ids are far shorter.
const MAX_ID_LENGTH: usize = 1024;

/// An instance's runtime state, as Resource Manager writes it (`SiteRuntimeState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AppServiceInstanceState {
    /// Running.
    #[serde(rename = "READY")]
    Ready,
    /// Stopped.
    #[serde(rename = "STOPPED")]
    Stopped,
    /// Any state Azure does not say, or says otherwise.
    #[serde(rename = "UNKNOWN")]
    Unknown,
}

/// One scale-out instance of a site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppServiceSiteInstance {
    /// The instance id: `WEBSITE_INSTANCE_ID` on the instance itself.
    pub id: String,
    /// Its runtime state.
    pub state: AppServiceInstanceState,
}

/// A deployment's outcome, from Kudu's `DeployStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppServiceDeploymentStatus {
    /// 0.
    Pending,
    /// 1 (building) or 2 (deploying).
    InProgress,
    /// 3.
    Failed,
    /// 4.
    Succeeded,
    /// Anything else.
    Unknown,
}

/// One deployment of a site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppServiceSiteDeployment {
    /// Kudu's id: a commit for a Git deployment, a GUID for a ZIP one.
    pub id: String,
    /// Its outcome.
    pub status: AppServiceDeploymentStatus,
    /// Whether it is the deployment the site runs now.
    pub active: bool,
    /// Who made it.
    pub author: String,
    /// What made it (`GITHUB_ZIP_DEPLOY`, `OneDeploy`).
    pub deployer: String,
    /// Its message.
    pub message: String,
    /// When it began, as an ISO time; `None` when Azure does not say.
    pub start_time: Option<String>,
    /// When it ended, as an ISO time; `None` when Azure does not say.
    pub end_time: Option<String>,
}

/// Why a part of a read could not be read; the page says it in the reader's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppServiceSiteReadError {
    /// Azure refused the connection's app (401, 403): it lacks a role.
    NoAccess,
    /// Azure has no such app (404): deleted or moved since it was listed.
    NotFound,
    /// Asked too often: OneUptime's limit, or Azure's (429).
    Busy,
    /// Anything else Azure or the network answered.
    Failed,
}

impl AppServiceSiteReadError {
    /// The part's error for an answer of Azure's with `status` (Node's
    /// `getAppServiceSiteReadError`): a refused credential or role, a site
    /// gone, throttling, anything else.
    pub const fn of_status(status: u16) -> Self {
        match status {
            401 | 403 => Self::NoAccess,
            404 => Self::NotFound,
            429 => Self::Busy,
            _ => Self::Failed,
        }
    }
}

/// One part of a read: what it answered, or why it could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppServiceSiteActivityPart<T> {
    /// What Azure answered; `None` when the part could not be read.
    pub items: Option<Vec<T>>,
    /// Why the part could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<AppServiceSiteReadError>,
}

impl<T> AppServiceSiteActivityPart<T> {
    /// A part read.
    pub const fn read(items: Vec<T>) -> Self {
        Self {
            items: Some(items),
            error: None,
        }
    }

    /// A part that could not be read, and why.
    pub const fn failed(error: AppServiceSiteReadError) -> Self {
        Self {
            items: None,
            error: Some(error),
        }
    }
}

/// A site's instances, deployments and image, as Azure said them at `read_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppServiceSiteActivity {
    /// ISO time of the read.
    pub read_at: String,
    /// Its instances.
    pub instances: AppServiceSiteActivityPart<AppServiceSiteInstance>,
    /// Its deployments, newest first.
    pub deployments: AppServiceSiteActivityPart<AppServiceSiteDeployment>,
    /// The image a container app runs; `None` for a code app, or when unread.
    pub image: Option<String>,
}

fn read_object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// At most `max` characters of `text`.
fn capped(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// A number as JavaScript's `String(number)` writes it: a whole one without a fraction.
fn js_number_text(number: &serde_json::Number) -> Option<String> {
    if number.is_i64() || number.is_u64() {
        return Some(number.to_string());
    }
    let float = number.as_f64().filter(|f| f.is_finite())?;
    if float.fract() == 0.0 && float.abs() < 1e21 {
        return Some(format!("{float:.0}"));
    }
    Some(float.to_string())
}

/// Node's `readText`: a text trimmed and capped, a number as text, else nothing.
fn read_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => capped(text.trim(), APP_SERVICE_MAX_TEXT_LENGTH),
        Some(Value::Number(number)) => js_number_text(number).unwrap_or_default(),
        _ => String::new(),
    }
}

/// An ARM id as text, read whole up to `MAX_ID_LENGTH`: a text's cap would cut its end.
fn read_id(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => capped(text.trim(), MAX_ID_LENGTH),
        _ => String::new(),
    }
}

/// When a text says, in milliseconds since 1970 (JavaScript's `Date.parse` of
/// the times Azure writes): an ISO time with an offset, one without (read as
/// UTC, as the server's own clock), or a day.
fn parse_time_ms(text: &str) -> Option<i64> {
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.timestamp_millis());
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(time) = NaiveDateTime::parse_from_str(text, format) {
            return Some(time.and_utc().timestamp_millis());
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc().timestamp_millis())
}

/// A time as an ISO text, or `None` for none - and for Kudu's
/// `0001-01-01T00:00:00`, a time it does not have.
fn read_time(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str)?.trim();
    if text.is_empty() {
        return None;
    }
    let ms = parse_time_ms(text).filter(|ms| *ms > 0)?;
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// The last segment of an ARM id: an instance's or a deployment's own name.
fn last_segment(id: &str) -> &str {
    id.split('/').rfind(|part| !part.is_empty()).unwrap_or("")
}

/// What a deployment's status number means (Kudu's `DeployStatus`).
pub fn read_app_service_deployment_status(value: Option<&Value>) -> AppServiceDeploymentStatus {
    let status = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    match status {
        Some(0.0) => AppServiceDeploymentStatus::Pending,
        Some(1.0 | 2.0) => AppServiceDeploymentStatus::InProgress,
        Some(3.0) => AppServiceDeploymentStatus::Failed,
        Some(4.0) => AppServiceDeploymentStatus::Succeeded,
        _ => AppServiceDeploymentStatus::Unknown,
    }
}

fn read_instance_state(value: Option<&Value>) -> AppServiceInstanceState {
    match read_text(value).to_uppercase().as_str() {
        "READY" => AppServiceInstanceState::Ready,
        "STOPPED" => AppServiceInstanceState::Stopped,
        _ => AppServiceInstanceState::Unknown,
    }
}

/// The instances of a "List Instance Identifiers" answer's `value[]`, by
/// their id, each once, at most [`APP_SERVICE_MAX_INSTANCES`].
pub fn read_app_service_instances(items: &[Value]) -> Vec<AppServiceSiteInstance> {
    let mut instances = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in items.iter().filter_map(Value::as_object) {
        // ARM may name a child "site/instance": the instance is the last part.
        let name = read_id(row.get("name"));
        let by_name = last_segment(&name);
        let full_id = read_id(row.get("id"));
        let id = capped(
            if by_name.is_empty() {
                last_segment(&full_id)
            } else {
                by_name
            },
            APP_SERVICE_MAX_TEXT_LENGTH,
        );
        if id.is_empty() || !seen.insert(id.to_lowercase()) {
            continue;
        }
        let state =
            read_instance_state(read_object(row.get("properties")).and_then(|p| p.get("state")));
        instances.push(AppServiceSiteInstance { id, state });
        if instances.len() >= APP_SERVICE_MAX_INSTANCES {
            break;
        }
    }
    instances
}

/// When a deployment is dated: when it ended, else when it began.
fn deployment_time_ms(deployment: &AppServiceSiteDeployment) -> i64 {
    deployment
        .end_time
        .as_deref()
        .or(deployment.start_time.as_deref())
        .and_then(parse_time_ms)
        .unwrap_or(0)
}

/// The deployments of a "List Deployments" answer's `value[]`, newest first
/// (by when each ended, else began), at most [`APP_SERVICE_MAX_DEPLOYMENTS`].
pub fn read_app_service_deployments(items: &[Value]) -> Vec<AppServiceSiteDeployment> {
    let no_properties = Map::new();
    let mut deployments = Vec::new();
    for row in items.iter().filter_map(Value::as_object) {
        let properties = read_object(row.get("properties")).unwrap_or(&no_properties);
        // ARM names a deployment "site/deployment": the deployment is the last part.
        let own_id = read_text(properties.get("id"));
        let name = read_id(row.get("name"));
        let full_id = read_id(row.get("id"));
        let id = [own_id.as_str(), last_segment(&name), last_segment(&full_id)]
            .into_iter()
            .find(|candidate| !candidate.is_empty())
            .map(|found| capped(found, APP_SERVICE_MAX_TEXT_LENGTH))
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        deployments.push(AppServiceSiteDeployment {
            id,
            status: read_app_service_deployment_status(properties.get("status")),
            active: properties.get("active") == Some(&Value::Bool(true)),
            author: read_text(properties.get("author")),
            deployer: read_text(properties.get("deployer")),
            message: read_text(properties.get("message")),
            start_time: read_time(properties.get("start_time")),
            end_time: read_time(properties.get("end_time")),
        });
    }
    // Newest first; deployments of the same time keep Azure's order.
    deployments.sort_by_key(|deployment| std::cmp::Reverse(deployment_time_ms(deployment)));
    deployments.truncate(APP_SERVICE_MAX_DEPLOYMENTS);
    deployments
}

/// The image a container app runs, from its configuration's `linuxFxVersion`
/// or `windowsFxVersion` (`DOCKER|registry/checkout:1.4.2`). A code app's is
/// its stack (`NODE|20-lts`) and a Compose app's a whole file, neither an
/// image: `None` for those, and when the answer says neither.
pub fn read_app_service_image(config: &Value) -> Option<String> {
    let properties = read_object(config.get("properties"))?;
    ["linuxFxVersion", "windowsFxVersion"]
        .into_iter()
        .find_map(|key| {
            let value = read_text(properties.get(key));
            let separator = value.find('|').filter(|at| *at > 0)?;
            let image = value[separator + 1..].trim();
            (value[..separator].to_uppercase() == "DOCKER" && !image.is_empty())
                .then(|| image.to_string())
        })
}

/// The parts of an Azure resource id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAzureResourceId {
    /// The subscription it is in.
    pub subscription_id: String,
    /// Its resource group, or empty for a resource of none.
    pub resource_group: String,
    /// `Microsoft.Web/sites/slots`, as the id spells it.
    pub resource_type: String,
    /// `shop/staging`: every name after the provider namespace.
    pub name: String,
}

/// `/subscriptions/{sub}/resourceGroups/{rg}/providers/{namespace}/{type}/{name}[/{type}/{name}...]`
/// as its parts (Node's `parseAzureResourceId`): a child resource's type and
/// name carry every level (`Microsoft.Web/sites/slots`, `shop/staging`), as
/// the ARM API lists them. Segment names are matched without regard to case,
/// as ARM does. `None` for anything that is not a resource id.
pub fn parse_azure_resource_id(resource_id: &str) -> Option<ParsedAzureResourceId> {
    let segments: Vec<&str> = resource_id
        .trim()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.len() < 2 || !segments[0].eq_ignore_ascii_case("subscriptions") {
        return None;
    }
    // The last `providers` segment: an extension resource's own provider.
    let providers_index = (2..segments.len())
        .rev()
        .find(|index| segments[*index].eq_ignore_ascii_case("providers"))?;
    let namespace = segments.get(providers_index + 1).copied().unwrap_or("");
    let type_and_names = segments.get(providers_index + 2..).unwrap_or(&[]);
    // At least one type/name pair, and every type has its name.
    if namespace.is_empty() || type_and_names.len() < 2 || type_and_names.len() % 2 != 0 {
        return None;
    }
    let types: Vec<&str> = type_and_names.iter().step_by(2).copied().collect();
    let names: Vec<&str> = type_and_names.iter().skip(1).step_by(2).copied().collect();
    let resource_group = if segments.len() > 3
        && segments[2].eq_ignore_ascii_case("resourcegroups")
        && providers_index > 3
    {
        segments[3].to_string()
    } else {
        String::new()
    };
    Some(ParsedAzureResourceId {
        subscription_id: segments[1].to_string(),
        resource_group,
        resource_type: format!("{namespace}/{}", types.join("/")),
        name: names.join("/"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SITE_ID: &str = "/subscriptions/8c5e2b7a-3f91-4d06-b4a8-6e1f0c9d2b57/resourceGroups/rg-monitoring/providers/Microsoft.Web/sites/azure-monitor-collector-northcentralus";
    const INSTANCE: &str = "8f0a3d1c2b4e6f8a0c2e4a6b8d0f1e3c5a7b9d1f3e5c7a9b1d3f5e7c9a1b3d5e";

    #[test]
    fn instances_are_read_by_their_id_each_once() {
        let items = vec![
            json!({
                "id": format!("{SITE_ID}/instances/{INSTANCE}"),
                "name": INSTANCE,
                "type": "Microsoft.Web/sites/instances",
                "properties": { "state": "READY" },
            }),
            // The same instance again, in other capitals: once.
            json!({ "name": INSTANCE.to_uppercase(), "properties": { "state": "READY" } }),
            // Named "site/instance": the instance is the last part.
            json!({ "name": "azure-monitor/abc", "properties": { "state": "stopped" } }),
            // No name: its id's last segment.
            json!({ "id": format!("{SITE_ID}/instances/def"), "properties": { "state": "Starting" } }),
            // Nothing that names it, and what is no row at all.
            json!({ "properties": { "state": "READY" } }),
            json!("not a row"),
        ];
        assert_eq!(
            read_app_service_instances(&items),
            vec![
                AppServiceSiteInstance {
                    id: INSTANCE.to_string(),
                    state: AppServiceInstanceState::Ready,
                },
                AppServiceSiteInstance {
                    id: "abc".to_string(),
                    state: AppServiceInstanceState::Stopped,
                },
                AppServiceSiteInstance {
                    id: "def".to_string(),
                    state: AppServiceInstanceState::Unknown,
                },
            ]
        );
        let many: Vec<Value> = (0..150)
            .map(|index| json!({ "name": format!("instance-{index}") }))
            .collect();
        assert_eq!(
            read_app_service_instances(&many).len(),
            APP_SERVICE_MAX_INSTANCES
        );
    }

    #[test]
    fn deployments_are_read_newest_first_with_their_times() {
        let items = vec![
            json!({
                "id": format!("{SITE_ID}/deployments/older"),
                "name": "azure-monitor-collector-northcentralus/older",
                "properties": {
                    "status": 3,
                    "message": "  First try  ",
                    "author": "Ops Bot",
                    "deployer": "GitHub",
                    "start_time": "2026-11-19T09:31:12.6544526Z",
                    "end_time": "2026-11-19T09:31:45.2321301Z",
                    "active": false,
                },
            }),
            json!({
                "name": "azure-monitor-collector-northcentralus/4d1c9a8b",
                "properties": {
                    "id": "4d1c9a8b7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b",
                    "status": "4",
                    "author": "Ops Bot",
                    "deployer": "OneDeploy",
                    "message": "Merge pull request #212",
                    "start_time": "2026-11-20T09:31:12.6544526Z",
                    "end_time": "2026-11-20T09:31:45.2321301Z",
                    "active": true,
                },
            }),
            // Still running: dated by when it began; Kudu's "no time" is none.
            json!({
                "name": "site/building",
                "properties": {
                    "status": 1,
                    "start_time": "2026-11-21T08:00:00",
                    "end_time": "0001-01-01T00:00:00",
                    "active": "true",
                },
            }),
        ];
        let read = read_app_service_deployments(&items);
        assert_eq!(
            read.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            vec![
                "building",
                "4d1c9a8b7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b",
                "older"
            ]
        );
        assert_eq!(
            read[1],
            AppServiceSiteDeployment {
                id: "4d1c9a8b7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b".to_string(),
                status: AppServiceDeploymentStatus::Succeeded,
                active: true,
                author: "Ops Bot".to_string(),
                deployer: "OneDeploy".to_string(),
                message: "Merge pull request #212".to_string(),
                start_time: Some("2026-11-20T09:31:12.654Z".to_string()),
                end_time: Some("2026-11-20T09:31:45.232Z".to_string()),
            }
        );
        assert_eq!(read[0].status, AppServiceDeploymentStatus::InProgress);
        assert!(!read[0].active);
        assert_eq!(
            read[0].start_time.as_deref(),
            Some("2026-11-21T08:00:00.000Z")
        );
        assert_eq!(read[0].end_time, None);
        assert_eq!(read[2].message, "First try");
        assert_eq!(read[2].status, AppServiceDeploymentStatus::Failed);

        let many: Vec<Value> = (0..30)
            .map(|index| json!({ "name": format!("site/d{index}") }))
            .collect();
        assert_eq!(
            read_app_service_deployments(&many).len(),
            APP_SERVICE_MAX_DEPLOYMENTS
        );
    }

    #[test]
    fn a_deployment_status_is_kudus_number() {
        for (value, status) in [
            (json!(0), AppServiceDeploymentStatus::Pending),
            (json!(1), AppServiceDeploymentStatus::InProgress),
            (json!("2"), AppServiceDeploymentStatus::InProgress),
            (json!(3), AppServiceDeploymentStatus::Failed),
            (json!(" 4 "), AppServiceDeploymentStatus::Succeeded),
            (json!(4.0), AppServiceDeploymentStatus::Succeeded),
            (json!(5), AppServiceDeploymentStatus::Unknown),
            (json!(""), AppServiceDeploymentStatus::Unknown),
            (json!("done"), AppServiceDeploymentStatus::Unknown),
            (json!(null), AppServiceDeploymentStatus::Unknown),
        ] {
            assert_eq!(
                read_app_service_deployment_status(Some(&value)),
                status,
                "{value}"
            );
        }
        assert_eq!(
            read_app_service_deployment_status(None),
            AppServiceDeploymentStatus::Unknown
        );
    }

    #[test]
    fn only_a_container_app_names_an_image() {
        let image =
            |properties: Value| read_app_service_image(&json!({ "properties": properties }));
        assert_eq!(
            image(
                json!({ "linuxFxVersion": "DOCKER|otel/opentelemetry-collector-contrib:0.118.0" })
            ),
            Some("otel/opentelemetry-collector-contrib:0.118.0".to_string())
        );
        assert_eq!(
            image(
                json!({ "linuxFxVersion": "", "windowsFxVersion": "docker| registry/checkout:1.4.2 " })
            ),
            Some("registry/checkout:1.4.2".to_string())
        );
        assert_eq!(image(json!({ "linuxFxVersion": "NODE|20-lts" })), None);
        assert_eq!(
            image(json!({ "linuxFxVersion": "COMPOSE|dmVyc2lvbjo=" })),
            None
        );
        assert_eq!(image(json!({ "linuxFxVersion": "|image" })), None);
        assert_eq!(image(json!({ "linuxFxVersion": "DOCKER|" })), None);
        assert_eq!(image(json!({})), None);
        assert_eq!(read_app_service_image(&json!({ "name": "web" })), None);
    }

    #[test]
    fn the_read_is_written_as_the_page_reads_it() -> Result<(), serde_json::Error> {
        let activity = AppServiceSiteActivity {
            read_at: "2026-11-20T12:00:00.000Z".to_string(),
            instances: AppServiceSiteActivityPart::read(vec![AppServiceSiteInstance {
                id: INSTANCE.to_string(),
                state: AppServiceInstanceState::Ready,
            }]),
            deployments: AppServiceSiteActivityPart::failed(AppServiceSiteReadError::NoAccess),
            image: None,
        };
        assert_eq!(
            serde_json::to_value(&activity)?,
            json!({
                "readAt": "2026-11-20T12:00:00.000Z",
                "instances": { "items": [{ "id": INSTANCE, "state": "READY" }] },
                "deployments": { "items": null, "error": "no-access" },
                "image": null,
            })
        );
        let deployment = AppServiceSiteDeployment {
            id: "d".to_string(),
            status: AppServiceDeploymentStatus::InProgress,
            active: false,
            author: String::new(),
            deployer: String::new(),
            message: String::new(),
            start_time: None,
            end_time: Some("2026-11-20T09:31:45.232Z".to_string()),
        };
        assert_eq!(
            serde_json::to_value(&deployment)?,
            json!({
                "id": "d",
                "status": "in-progress",
                "active": false,
                "author": "",
                "deployer": "",
                "message": "",
                "startTime": null,
                "endTime": "2026-11-20T09:31:45.232Z",
            })
        );
        Ok(())
    }

    #[test]
    fn a_part_fails_as_azure_answered() {
        assert_eq!(
            AppServiceSiteReadError::of_status(401),
            AppServiceSiteReadError::NoAccess
        );
        assert_eq!(
            AppServiceSiteReadError::of_status(403),
            AppServiceSiteReadError::NoAccess
        );
        assert_eq!(
            AppServiceSiteReadError::of_status(404),
            AppServiceSiteReadError::NotFound
        );
        assert_eq!(
            AppServiceSiteReadError::of_status(429),
            AppServiceSiteReadError::Busy
        );
        assert_eq!(
            AppServiceSiteReadError::of_status(500),
            AppServiceSiteReadError::Failed
        );
        assert_eq!(
            AppServiceSiteReadError::of_status(400),
            AppServiceSiteReadError::Failed
        );
    }

    #[test]
    fn resource_ids_are_read_into_their_parts() {
        let site = parse_azure_resource_id(SITE_ID);
        assert_eq!(
            site,
            Some(ParsedAzureResourceId {
                subscription_id: "8c5e2b7a-3f91-4d06-b4a8-6e1f0c9d2b57".to_string(),
                resource_group: "rg-monitoring".to_string(),
                resource_type: "Microsoft.Web/sites".to_string(),
                name: "azure-monitor-collector-northcentralus".to_string(),
            })
        );
        let slot = parse_azure_resource_id(&format!("{SITE_ID}/slots/staging"))
            .map(|parsed| (parsed.resource_type, parsed.name));
        assert_eq!(
            slot,
            Some((
                "Microsoft.Web/sites/slots".to_string(),
                "azure-monitor-collector-northcentralus/staging".to_string()
            ))
        );
        // An extension resource: its own provider, the last one.
        let extension = parse_azure_resource_id(&format!(
            "{SITE_ID}/providers/Microsoft.Insights/diagnosticSettings/logs"
        ))
        .map(|parsed| parsed.resource_type);
        assert_eq!(
            extension,
            Some("Microsoft.Insights/diagnosticSettings".to_string())
        );
        // Segment names in any case; a resource of no resource group.
        let bare = parse_azure_resource_id("SUBSCRIPTIONS/s/PROVIDERS/Microsoft.Web/sites/a");
        assert_eq!(
            bare.map(|parsed| (parsed.resource_group, parsed.resource_type)),
            Some((String::new(), "Microsoft.Web/sites".to_string()))
        );
        for not_an_id in [
            "",
            "/subscriptions",
            "/subscriptions/s/resourceGroups/rg",
            "/subscriptions/s/resourceGroups/rg/providers/Microsoft.Web",
            "/subscriptions/s/resourceGroups/rg/providers/Microsoft.Web/sites",
            "/subscriptions/s/resourceGroups/rg/providers/Microsoft.Web/sites/a/slots",
            "/tenants/t/providers/Microsoft.Web/sites/a",
            "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc",
        ] {
            assert_eq!(parse_azure_resource_id(not_an_id), None, "{not_an_id}");
        }
    }

    #[test]
    fn texts_are_trimmed_and_capped_and_numbers_written_as_javascript_does() {
        let long = "x".repeat(300);
        assert_eq!(
            read_text(Some(&json!(long))).len(),
            APP_SERVICE_MAX_TEXT_LENGTH
        );
        assert_eq!(read_text(Some(&json!(12))), "12");
        assert_eq!(read_text(Some(&json!(12.0))), "12");
        assert_eq!(read_text(Some(&json!(1.5))), "1.5");
        assert_eq!(read_text(Some(&json!(true))), "");
        assert_eq!(read_id(Some(&json!("x".repeat(2000)))).len(), 1024);
        assert_eq!(read_time(Some(&json!("not a time"))), None);
        assert_eq!(read_time(Some(&json!("1970-01-01T00:00:00Z"))), None);
        assert_eq!(
            read_time(Some(&json!("2026-11-20"))),
            Some("2026-11-20T00:00:00.000Z".to_string())
        );
        assert_eq!(
            read_time(Some(&json!("2026-11-20T09:31:12+02:00"))),
            Some("2026-11-20T07:31:12.000Z".to_string())
        );
    }
}
