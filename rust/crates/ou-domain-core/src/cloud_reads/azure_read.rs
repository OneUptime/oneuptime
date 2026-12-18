//! A cloud connection's read of its Azure subscriptions (Node's `AzureCloudConnector.read`,
//! #14927): the resources OneUptime reads metrics of, from Azure Resource Manager.
//!
//! Every hour the subscriptions are listed - the ones the connection names, else every one the
//! app may read that is not turned off, fifty at most - and each one's resources with them,
//! four subscriptions at a time; a subscription listed in full is one whose resources that are
//! no longer listed are gone. Between listings the read takes the resources the connection
//! already holds, so they are seen at every read. A resource is kept only when it is of a type
//! OneUptime reads metrics of (the catalog's): not every alert rule and extension, nor a type
//! that publishes none and is listed by the inventory alone (a network security group, a
//! subnet).
//!
//! Each resource is the one the metrics ingest files an Azure Monitor series of
//! (`ou_telemetry::discovery::cloud_monitored`), so the read's rows and the ingest's are the
//! same rows. Then their key metrics are read since the last read ([`super::azure_metrics`]) and
//! handed to the metrics ingest under the connection's telemetry service.

use super::aws_read::{CloudReadResult, DiscoveredResource};
use super::azure_catalog::{key_metrics, max_metrics_per_resource, read_metric_names};
use super::azure_metrics::{
    build_request, call_aggregations, file_series, fingerprint, merge_selections, partition_calls,
    pick_definition_samples, read_cached_selection, read_definitions, read_groups,
    read_metric_series, resource_attributes, select_metrics, to_cached_selection, CallGroup,
    MetricSeries, ResourceToRead, SelectedMetric, AZURE_MAX_RESOURCES_WITH_METRICS,
};
use super::payload::{build_metrics_payloads, count_points, CloudMetricGroup};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_savings::azure::{explain_expired_secret, sign_in};
use crate::cloud_savings::cloud::URI_COMPONENT;
use crate::cloud_savings::cloud::{scrub, split_list, CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use ou_telemetry::discovery::cloud_monitored::{
    canonical_cloud_resource_type, is_catalogued_type, MonitoredResource,
};
use percent_encoding::utf8_percent_encode;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// The most subscriptions a read reads (`AZURE_MAX_SUBSCRIPTIONS`).
pub const AZURE_MAX_SUBSCRIPTIONS: usize = 50;
/// How often the subscriptions' resources are listed.
const INVENTORY_EVERY_MS: i64 = 60 * 60 * 1000;
/// Subscriptions listed at a time.
const LIST_CONCURRENCY: usize = 4;
/// The most pages of one listing.
const MAX_LIST_PAGES: usize = 50;
const AZURE_SUBSCRIPTIONS_API_VERSION: &str = "2022-12-01";
const AZURE_RESOURCES_API_VERSION: &str = "2021-04-01";
/// The setting the setup command keeps the app's secret's expiry in.
const AZURE_SECRET_EXPIRES_AT_KEY: &str = "clientSecretExpiresAt";
/// How long before the secret expires a read says so.
const AZURE_SECRET_EXPIRY_WARNING_DAYS: i64 = 30;
const PROVIDER_TITLE: &str = "Azure";

/// The types the inventory lists that publish no metrics of their own
/// (`INVENTORY_ONLY_RESOURCE_TYPES`, Azure's).
const INVENTORY_ONLY_TYPES: [&str; 4] = [
    "microsoft.network/virtualnetworks/subnets",
    "microsoft.network/networksecuritygroups",
    "microsoft.network/applicationgatewaywebapplicationfirewallpolicies",
    "microsoft.network/frontdoorwebapplicationfirewallpolicies",
];

/// What a read of an Azure connection is asked with.
#[derive(Debug, Clone, Copy)]
pub struct AzureReadAsk<'a> {
    /// The clouds' clients and endpoints.
    pub clouds: &'a Clouds,
    /// The connection's decrypted settings.
    pub settings: &'a ConnectionSettings,
    /// Where the last read got to (`pullState`).
    pub state: &'a Map<String, Value>,
    /// The resources the connection holds: read between listings.
    pub known: &'a [KnownResource],
    /// The connection's telemetry service, the `service.name` of what it writes.
    pub service_name: &'a str,
    /// The connection's id, on every resource it writes.
    pub connection_id: &'a str,
    /// The read's time.
    pub now: DateTime<Utc>,
    /// What the read may take.
    pub budget: &'a ReadBudget,
}

/// A resource the connection holds, as a read between listings takes it (`CloudKnownResource`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownResource {
    /// Its ARM id.
    pub provider_resource_id: String,
    /// Its name.
    pub name: String,
    /// Its type.
    pub resource_type: String,
    /// Its resource group.
    pub resource_group: String,
    /// Its region.
    pub region: String,
    /// Its subscription.
    pub account_id: String,
}

/// The Azure resources the connection holds and has not archived.
pub async fn load_known(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Vec<KnownResource>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT COALESCE("providerResourceId", '') AS "providerResourceId",
                  COALESCE("name", '') AS "name",
                  COALESCE("cloudResourceType", '') AS "cloudResourceType",
                  COALESCE("cloudResourceGroup", '') AS "cloudResourceGroup",
                  COALESCE("cloudRegion", '') AS "cloudRegion",
                  COALESCE("cloudAccountId", '') AS "cloudAccountId"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "cloudProvider" = 'azure'
             AND "cloudResourceKind" = 'resource' AND "isArchived" = FALSE
             AND "deletedAt" IS NULL
           LIMIT 10000"#,
    )
    .bind(project_id)
    .bind(connection_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(KnownResource {
                provider_resource_id: row.try_get("providerResourceId")?,
                name: row.try_get("name")?,
                resource_type: row.try_get("cloudResourceType")?,
                resource_group: row.try_get("cloudResourceGroup")?,
                region: row.try_get("cloudRegion")?,
                account_id: row.try_get("cloudAccountId")?,
            })
        })
        .collect()
}

/// A resource Resource Manager listed (`AzureResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmResource {
    /// Its ARM id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its type: "Microsoft.Compute/virtualMachines".
    pub resource_type: String,
    /// Its location: "westeurope".
    pub location: String,
    /// Resource Manager's kind of it: "functionapp,linux".
    pub kind: String,
}

fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// The resource group segment of an ARM id ("" when it has none).
fn resource_group_of(id: &str) -> String {
    let segments: Vec<&str> = id.split('/').collect();
    segments
        .windows(2)
        .find(|pair| pair[0].eq_ignore_ascii_case("resourcegroups"))
        .map(|pair| pair[1].to_string())
        .unwrap_or_default()
}

/// Whether OneUptime reads metrics of this type: one the catalog lists, and not one the
/// inventory lists alone.
pub fn is_read_type(resource_type: &str) -> bool {
    is_catalogued_type("azure", resource_type)
        && !INVENTORY_ONLY_TYPES.contains(&resource_type.trim().to_lowercase().as_str())
}

/// The resource as the ingest files its metrics (`toMonitored`): the azure_monitor receiver's
/// datapoint attributes, resolved.
pub fn monitored_of(
    arm_id: &str,
    name: &str,
    resource_type: &str,
    resource_group: &str,
    location: &str,
    subscription_id: &str,
) -> Option<MonitoredResource> {
    let mut attributes: BTreeMap<String, String> = BTreeMap::new();
    attributes.insert("azuremonitor.resource_id".to_string(), arm_id.to_string());
    attributes.insert("name".to_string(), name.to_string());
    attributes.insert("type".to_string(), resource_type.to_string());
    attributes.insert("resource_group".to_string(), resource_group.to_string());
    if !location.is_empty() {
        attributes.insert("location".to_string(), location.to_string());
    }
    attributes.insert("resource.service.name".to_string(), String::new());
    attributes.insert("resource.cloud.provider".to_string(), "azure".to_string());
    attributes.insert(
        "resource.azuremonitor.subscription_id".to_string(),
        subscription_id.to_string(),
    );
    MonitoredResource::of("azure_inventory", &attributes)
}

/// A listed resource as read (`fromArm`), or none for a type OneUptime reads no metrics of.
pub fn from_arm(
    resource: &ArmResource,
    subscription_id: &str,
) -> Option<(MonitoredResource, ResourceToRead)> {
    if !is_read_type(&resource.resource_type) {
        return None;
    }
    let resource_group = resource_group_of(&resource.id);
    let monitored = monitored_of(
        &resource.id,
        &resource.name,
        &canonical_cloud_resource_type("azure", &resource.resource_type),
        &resource_group,
        &resource.location,
        subscription_id,
    )?;
    let to_read = ResourceToRead {
        arm_id: resource.id.clone(),
        name: resource.name.clone(),
        resource_type: monitored.resource_type.clone(),
        resource_group,
        location: resource.location.clone(),
        subscription_id: subscription_id.to_string(),
        kind: resource.kind.clone(),
    };
    Some((monitored, to_read))
}

/// A held resource as read between listings (`fromKnown`).
fn from_known(known: &KnownResource) -> Option<(MonitoredResource, ResourceToRead)> {
    let monitored = monitored_of(
        &known.provider_resource_id,
        &known.name,
        &known.resource_type,
        &known.resource_group,
        &known.region,
        &known.account_id,
    )?;
    let to_read = ResourceToRead {
        arm_id: known.provider_resource_id.clone(),
        name: monitored.name.clone(),
        resource_type: monitored.resource_type.clone(),
        resource_group: monitored.resource_group.clone(),
        location: monitored.region.clone(),
        subscription_id: monitored.account_id.clone(),
        kind: String::new(),
    };
    Some((monitored, to_read))
}

/// The read's warning that the app's client secret expires soon (`getAzureSecretExpiryWarning`).
pub fn secret_expiry_warning(settings: &ConnectionSettings, now: DateTime<Utc>) -> Option<String> {
    let expires_at = ou_security::log_parsers::js::js_date_parse(
        &settings.config_text(AZURE_SECRET_EXPIRES_AT_KEY),
    )?;
    let days_left = (expires_at - now)
        .num_milliseconds()
        .div_euclid(24 * 60 * 60 * 1000);
    if !(0..=AZURE_SECRET_EXPIRY_WARNING_DAYS).contains(&days_left) {
        return None;
    }
    Some(format!(
        "The app's client secret expires on {}. Run the setup command again and paste what it prints before then, or reading stops.",
        expires_at.format("%Y-%m-%d")
    ))
}

/// One GET on the management host, signed in as the app, from the read's budget, sent again
/// while Azure fails for now.
async fn get(
    clouds: &Clouds,
    token: &str,
    secret: &str,
    url: &str,
    step: &str,
    budget: &ReadBudget,
) -> Result<Value, CloudError> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        if budget.spend().is_err() {
            return Err(budget_spent());
        }
        let response = match clouds
            .http
            .get(url)
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str(&body).unwrap_or(Value::Null));
        }
        if matches!(status, 429 | 500 | 502 | 503 | 504) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let said = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|body| {
                body.get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let secrets = [secret, token];
        return Err(CloudError::from_status(
            scrub(
                &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {said}"),
                &secrets,
            ),
            status,
            scrub(&body, &secrets),
        ));
    }
}

/// The marker of a read that stopped at its budget.
const BUDGET_SPENT: &str = "The read's budget is spent.";

fn budget_spent() -> CloudError {
    CloudError {
        message: BUDGET_SPENT.to_string(),
        kind: FailureKind::Other,
        status: None,
        body: String::new(),
    }
}

fn is_budget_spent(error: &CloudError) -> bool {
    error.status.is_none() && error.message == BUDGET_SPENT
}

/// Every page of a listing (`listPaged`): `nextLink` is followed on the management host only,
/// never with the token anywhere else.
async fn list_paged(
    clouds: &Clouds,
    token: &str,
    secret: &str,
    first_url: &str,
    step: &str,
    budget: &ReadBudget,
) -> Result<Vec<Value>, CloudError> {
    let management_host = reqwest::Url::parse(first_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    let mut items = Vec::new();
    let mut url = first_url.to_string();
    for _ in 0..MAX_LIST_PAGES {
        let answer = get(clouds, token, secret, &url, step, budget).await?;
        if let Some(values) = answer.get("value").and_then(Value::as_array) {
            items.extend(values.iter().cloned());
        }
        let next = text(answer.get("nextLink"));
        if next.is_empty() || next == url {
            break;
        }
        let next_host = reqwest::Url::parse(&next)
            .ok()
            .and_then(|next| next.host_str().map(str::to_string));
        if next_host.as_deref() != Some(management_host.as_str()) {
            break;
        }
        url = next;
    }
    Ok(items)
}

/// The subscriptions to read (`getSubscriptions`): the ones the connection names, or every one
/// the app may read that is not disabled or deleted.
async fn subscriptions(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    management: &str,
    token: &str,
    budget: &ReadBudget,
) -> Result<Vec<String>, CloudError> {
    let named = split_list(&settings.config_text("subscriptionIds"));
    if !named.is_empty() {
        return Ok(named);
    }
    let url = format!("{management}/subscriptions?api-version={AZURE_SUBSCRIPTIONS_API_VERSION}");
    let secret = settings.secret_text("clientSecret");
    Ok(list_paged(
        clouds,
        token,
        &secret,
        &url,
        "subscriptions request",
        budget,
    )
    .await?
    .iter()
    .filter(|subscription| {
        let state = text(subscription.get("state")).to_lowercase();
        state != "disabled" && state != "deleted"
    })
    .map(|subscription| text(subscription.get("subscriptionId")))
    .filter(|id| !id.is_empty())
    .collect())
}

/// A subscription's resources (`listResources`).
async fn list_resources(
    clouds: &Clouds,
    management: &str,
    token: &str,
    secret: &str,
    subscription_id: &str,
    budget: &ReadBudget,
) -> Result<Vec<ArmResource>, CloudError> {
    let url = format!(
        "{management}/subscriptions/{}/resources?api-version={AZURE_RESOURCES_API_VERSION}&%24top=1000",
        utf8_percent_encode(subscription_id.trim(), URI_COMPONENT)
    );
    Ok(
        list_paged(clouds, token, secret, &url, "resources request", budget)
            .await?
            .iter()
            .map(|resource| ArmResource {
                id: text(resource.get("id")),
                name: text(resource.get("name")),
                resource_type: text(resource.get("type")),
                location: text(resource.get("location")),
                kind: text(resource.get("kind")),
            })
            .filter(|resource| !resource.id.is_empty() && !resource.resource_type.is_empty())
            .collect(),
    )
}

fn is_older_than(iso: Option<&str>, age_ms: i64, now: DateTime<Utc>) -> bool {
    iso.and_then(ou_security::log_parsers::js::js_date_parse)
        .is_none_or(|at| (now - at).num_milliseconds() >= age_ms)
}

/// The read of an Azure connection's subscriptions (`AzureCloudConnector.read`): its resources,
/// listed every hour, else those it holds. A refused credential fails the read.
pub async fn read_subscriptions(ask: AzureReadAsk<'_>) -> Result<CloudReadResult, CloudError> {
    let result = read(ask).await.map_err(explain_expired_secret)?;
    let mut result = result;
    if let Some(expiry) = secret_expiry_warning(ask.settings, ask.now) {
        result.warnings.insert(0, expiry);
    }
    Ok(result)
}

async fn read(ask: AzureReadAsk<'_>) -> Result<CloudReadResult, CloudError> {
    let AzureReadAsk {
        clouds,
        settings,
        state,
        known,
        service_name,
        connection_id,
        now,
        budget,
    } = ask;
    let mut next_state = state.clone();
    let mut warnings = Vec::new();
    let mut found: HashMap<String, (MonitoredResource, ResourceToRead)> = HashMap::new();
    let us_government = settings.config_text("cloud").eq_ignore_ascii_case("usgov");
    let management = clouds.endpoints.azure_management(us_government);
    let secret = settings.secret_text("clientSecret");
    let mut completely_listed_accounts = Vec::new();
    let mut accounts: Vec<String> = state
        .get("accounts")
        .and_then(Value::as_array)
        .map(|accounts| accounts.iter().map(|id| text(Some(id))).collect())
        .unwrap_or_default();

    if is_older_than(
        state.get("inventoryAt").and_then(Value::as_str),
        INVENTORY_EVERY_MS,
        now,
    ) {
        let token = sign_in(clouds, settings, us_government).await?;
        let mut listed = subscriptions(clouds, settings, &management, &token, budget).await?;
        if listed.len() > AZURE_MAX_SUBSCRIPTIONS {
            warnings.push(format!(
                "The app may read {} subscriptions; the first {AZURE_MAX_SUBSCRIPTIONS} are read. Name the ones to read under Subscriptions.",
                listed.len()
            ));
            listed.truncate(AZURE_MAX_SUBSCRIPTIONS);
        }
        if listed.is_empty() {
            return Err(CloudError {
                message: "The app may read no subscription. Give it the Monitoring Reader role on a subscription.".to_string(),
                kind: FailureKind::Permission,
                status: None,
                body: String::new(),
            });
        }
        let outcomes: Vec<Result<Vec<ArmResource>, CloudError>> = stream::iter(
            listed
                .iter()
                .map(|subscription_id| {
                    list_resources(
                        clouds,
                        &management,
                        &token,
                        &secret,
                        subscription_id,
                        budget,
                    )
                })
                .collect::<Vec<_>>(),
        )
        .buffered(LIST_CONCURRENCY)
        .collect()
        .await;
        let mut listed_any = false;
        let mut first_error: Option<CloudError> = None;
        for (subscription_id, outcome) in listed.iter().zip(outcomes) {
            match outcome {
                Ok(resources) => {
                    listed_any = true;
                    completely_listed_accounts.push(subscription_id.clone());
                    for resource in &resources {
                        if let Some((monitored, to_read)) = from_arm(resource, subscription_id) {
                            found.insert(monitored.identifier(), (monitored, to_read));
                        }
                    }
                }
                Err(error) if is_budget_spent(&error) => {}
                Err(error) => {
                    warnings.push(format!(
                        "Could not list the resources of subscription {subscription_id}: {}",
                        error.message
                    ));
                    first_error.get_or_insert(error);
                }
            }
        }
        if let (false, Some(error)) = (listed_any, first_error) {
            return Err(error);
        }
        accounts = listed;
        next_state.insert(
            "inventoryAt".to_string(),
            Value::from(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
    } else {
        for resource in known {
            if let Some((monitored, to_read)) = from_known(resource) {
                found.insert(monitored.identifier(), (monitored, to_read));
            }
        }
    }
    next_state.insert(
        "accounts".to_string(),
        Value::Array(accounts.iter().cloned().map(Value::from).collect()),
    );

    // 2. Their key metrics since the last read.
    let mut reading: Vec<ResourceToRead> = found
        .values()
        .map(|(_, to_read)| to_read.clone())
        .filter(|to_read| key_metrics(&to_read.resource_type).is_some())
        .collect();
    reading.sort_by(|a, b| a.arm_id.cmp(&b.arm_id));
    let groups = if reading.is_empty() {
        Vec::new()
    } else {
        if reading.len() > AZURE_MAX_RESOURCES_WITH_METRICS {
            warnings.push(format!(
                "{} resources have metrics; the metrics of the first {AZURE_MAX_RESOURCES_WITH_METRICS} are read. Name fewer subscriptions to read the rest.",
                reading.len()
            ));
            reading.truncate(AZURE_MAX_RESOURCES_WITH_METRICS);
        }
        let token = sign_in(clouds, settings, us_government).await?;
        let metrics = MetricsAsk {
            clouds,
            management: &management,
            token: &token,
            secret: &secret,
            budget,
            now,
            service_name,
            connection_id,
            tenant_id: &settings.config_text("tenantId"),
            is_listing: !completely_listed_accounts.is_empty(),
        };
        read_metrics(&metrics, &reading, &mut next_state, &mut warnings).await?
    };

    let spent = budget.is_spent();
    if spent {
        warnings.push("This read stopped at its limit and carries on within a minute.".to_string());
    }
    let reported: HashSet<String> = HashSet::new();
    Ok(CloudReadResult {
        accounts,
        resources: found
            .into_values()
            .map(|(resource, _)| DiscoveredResource {
                resource,
                display_name: None,
            })
            .collect(),
        completely_listed_accounts: if spent {
            Vec::new()
        } else {
            completely_listed_accounts
        },
        payloads: build_metrics_payloads(&groups),
        points_written: count_points(&groups),
        reported,
        request_count: budget.used(),
        warnings,
        complete: !spent,
        next_state,
    })
}

/// What the metric read reads with.
struct MetricsAsk<'a> {
    clouds: &'a Clouds,
    management: &'a str,
    token: &'a str,
    secret: &'a str,
    budget: &'a ReadBudget,
    now: DateTime<Utc>,
    service_name: &'a str,
    connection_id: &'a str,
    tenant_id: &'a str,
    /// The read listed the subscriptions: a type's kept selection a day old is read again.
    is_listing: bool,
}

const AZURE_METRIC_DEFINITIONS_API_VERSION: &str = "2018-01-01";
const AZURE_METRICS_API_VERSION: &str = "2023-10-01";
/// Resources whose metrics are read at a time.
const METRIC_CONCURRENCY: usize = 8;

fn query(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// A resource type's selection (`getTypeSelection`): the kept one while it holds, else its
/// definitions read now from a few of its resources, their selections together.
async fn type_selection(
    ask: &MetricsAsk<'_>,
    resources: &[&ResourceToRead],
    cache: &mut Map<String, Value>,
) -> Result<Vec<SelectedMetric>, CloudError> {
    let Some(first) = resources.first() else {
        return Ok(Vec::new());
    };
    let Some(entry) = key_metrics(&first.resource_type) else {
        return Ok(Vec::new());
    };
    let key = first.resource_type.to_lowercase();
    let print = fingerprint(entry);
    if let Some(cached) = read_cached_selection(cache.get(&key), &print, ask.now, !ask.is_listing) {
        return Ok(cached);
    }
    let enough = read_metric_names(entry)
        .len()
        .min(max_metrics_per_resource());
    let mut selections: Vec<Vec<SelectedMetric>> = Vec::new();
    let mut first_error: Option<CloudError> = None;
    for sample in pick_definition_samples(resources) {
        let url = format!(
            "{}{}/providers/Microsoft.Insights/metricDefinitions?api-version={AZURE_METRIC_DEFINITIONS_API_VERSION}",
            ask.management, sample.arm_id
        );
        match get(
            ask.clouds,
            ask.token,
            ask.secret,
            &url,
            "metric definitions request",
            ask.budget,
        )
        .await
        {
            Ok(answer) => selections.push(select_metrics(entry, &read_definitions(&answer))),
            Err(error) if is_budget_spent(&error) => return Err(error),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
        // Every metric found: the other samples would add nothing.
        if merge_selections(entry, &selections).len() >= enough {
            break;
        }
    }
    if let (true, Some(error)) = (selections.is_empty(), first_error) {
        return Err(error);
    }
    let selected = merge_selections(entry, &selections);
    cache.insert(key, to_cached_selection(&selected, &print, ask.now));
    Ok(selected)
}

/// One call of a resource's metrics (`getMetrics`): its series, or why Azure did not answer.
async fn get_metrics(
    ask: &MetricsAsk<'_>,
    resource: &ResourceToRead,
    call: &CallGroup,
    metrics: &[SelectedMetric],
) -> Result<Vec<MetricSeries>, CloudError> {
    let names = metrics
        .iter()
        .map(|metric| metric.name.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let timespan = format!(
        "{}/{}",
        call.window
            .start
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        call.window.end.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    let mut url = format!(
        "{}{}/providers/Microsoft.Insights/metrics?api-version={AZURE_METRICS_API_VERSION}&metricnames={}&timespan={}&interval={}&aggregation={}",
        ask.management,
        resource.arm_id,
        query(&names),
        query(&timespan),
        query(&call.grain),
        query(&call_aggregations(metrics).join(",")),
    );
    if let Some(split_by) = &call.split_by {
        url.push_str(&format!(
            "&%24filter={}&top={}&ValidateDimensions=false",
            query(&format!("{split_by} eq '*'")),
            call.top.unwrap_or(1000)
        ));
    }
    let answer = get(
        ask.clouds,
        ask.token,
        ask.secret,
        &url,
        "metrics request",
        ask.budget,
    )
    .await?;
    let aggregation_of: HashMap<String, String> = metrics
        .iter()
        .map(|metric| (metric.name.to_lowercase(), metric.aggregation.clone()))
        .collect();
    Ok(read_metric_series(&answer, &aggregation_of))
}

/// What one resource's calls brought: each series with the grain it was asked at, the read
/// groups a call of was answered, the first failure, and whether Azure refused a call for
/// naming a metric the resource does not publish.
#[derive(Default)]
struct ResourceRead {
    series: Vec<(MetricSeries, String)>,
    groups_read: Vec<String>,
    answered: usize,
    failure: Option<CloudError>,
    refused: bool,
}

/// Resources at most whose own selection a connection keeps (`AZURE_MAX_RESOURCE_DEFINITIONS`).
const AZURE_MAX_RESOURCE_DEFINITIONS: usize = 500;

/// Azure Monitor refuses a whole metrics call that names a metric the resource does not
/// publish, with a 400 ("Failed to find metric configuration ... Valid metrics: ..."), rather
/// than answering the others: a vCore database has no DTUs (`isAzureUnsupportedMetricsRefusal`).
fn is_unsupported_metrics_refusal(error: &CloudError) -> bool {
    if error.status != Some(400) {
        return false;
    }
    let text = format!("{} {}", error.body, error.message).to_lowercase();
    text.contains("failed to find metric configuration") || text.contains("valid metrics:")
}

/// A resource's own selection, read from its own definitions and kept a day in `cache` (the
/// connection's `azureResourceMetricDefinitions`) by its lowercased ARM id, the oldest given way
/// past [`AZURE_MAX_RESOURCE_DEFINITIONS`] (`getResourceSelection`).
async fn resource_selection(
    ask: &MetricsAsk<'_>,
    resource: &ResourceToRead,
    cache: &mut Map<String, Value>,
) -> Result<Vec<SelectedMetric>, CloudError> {
    let Some(entry) = key_metrics(&resource.resource_type) else {
        return Ok(Vec::new());
    };
    let url = format!(
        "{}{}/providers/Microsoft.Insights/metricDefinitions?api-version={AZURE_METRIC_DEFINITIONS_API_VERSION}",
        ask.management, resource.arm_id
    );
    let answer = get(
        ask.clouds,
        ask.token,
        ask.secret,
        &url,
        "metric definitions request",
        ask.budget,
    )
    .await?;
    let selected = select_metrics(entry, &read_definitions(&answer));
    cache.insert(
        resource.arm_id.to_lowercase(),
        to_cached_selection(&selected, &fingerprint(entry), ask.now),
    );
    if cache.len() > AZURE_MAX_RESOURCE_DEFINITIONS {
        let mut by_age: Vec<(String, String)> = cache
            .iter()
            .map(|(key, kept)| {
                let at = kept
                    .get("at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (at, key.clone())
            })
            .collect();
        by_age.sort();
        let excess = cache.len() - AZURE_MAX_RESOURCE_DEFINITIONS;
        for (_, key) in by_age.into_iter().take(excess) {
            cache.remove(&key);
        }
    }
    Ok(selected)
}

async fn read_resource(
    ask: &MetricsAsk<'_>,
    resource: &ResourceToRead,
    calls: Vec<CallGroup>,
) -> ResourceRead {
    let mut read = ResourceRead::default();
    for call in calls {
        for metrics in partition_calls(&call.metrics) {
            match get_metrics(ask, resource, &call, &metrics).await {
                Ok(series) => {
                    read.answered += 1;
                    if !read.groups_read.contains(&call.group_key) {
                        read.groups_read.push(call.group_key.clone());
                    }
                    read.series.extend(
                        series
                            .into_iter()
                            .map(|series| (series, call.grain.clone())),
                    );
                }
                Err(error) => {
                    let stop = is_budget_spent(&error);
                    if is_unsupported_metrics_refusal(&error) {
                        read.refused = true;
                    }
                    read.failure.get_or_insert(error);
                    if stop {
                        return read;
                    }
                }
            }
        }
    }
    read
}

/// The key metrics of `resources` since the last read: each type's selection kept in
/// `state.azureMetricDefinitions`, each grain's window in `state.cursors`, the series filed by
/// subscription. A refused credential fails the read.
async fn read_metrics(
    ask: &MetricsAsk<'_>,
    resources: &[ResourceToRead],
    state: &mut Map<String, Value>,
    warnings: &mut Vec<String>,
) -> Result<Vec<CloudMetricGroup>, CloudError> {
    let mut cache: Map<String, Value> = state
        .get("azureMetricDefinitions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut by_type: Vec<(String, Vec<&ResourceToRead>)> = Vec::new();
    for resource in resources {
        let key = resource.resource_type.to_lowercase();
        match by_type.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, list)) => list.push(resource),
            None => by_type.push((key, vec![resource])),
        }
    }
    let mut selected_by_type: HashMap<String, Vec<SelectedMetric>> = HashMap::new();
    for (key, list) in &by_type {
        if ask.budget.is_spent() {
            break;
        }
        match type_selection(ask, list, &mut cache).await {
            Ok(selected) => {
                selected_by_type.insert(key.clone(), selected);
            }
            Err(error) if is_budget_spent(&error) => break,
            Err(error) if error.kind == FailureKind::Authentication => return Err(error),
            Err(error) => {
                selected_by_type.insert(key.clone(), Vec::new());
                let shown = list
                    .first()
                    .map_or(key.as_str(), |first| first.resource_type.as_str());
                warnings.push(format!(
                    "Could not read which metrics {shown} publishes: {}",
                    error.message
                ));
            }
        }
    }
    state.insert("azureMetricDefinitions".to_string(), Value::Object(cache));

    // Resources read with their own selection (a refusal of their type's, kept a day).
    let mut own_cache: Map<String, Value> = state
        .get("azureResourceMetricDefinitions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut selections: Vec<(Vec<SelectedMetric>, bool)> = resources
        .iter()
        .map(|resource| {
            let own = key_metrics(&resource.resource_type).and_then(|entry| {
                read_cached_selection(
                    own_cache.get(&resource.arm_id.to_lowercase()),
                    &fingerprint(entry),
                    ask.now,
                    false,
                )
            });
            match own {
                Some(own) => (own, true),
                None => (
                    selected_by_type
                        .get(&resource.resource_type.to_lowercase())
                        .cloned()
                        .unwrap_or_default(),
                    false,
                ),
            }
        })
        .collect();

    let mut cursors: Map<String, Value> = state
        .get("cursors")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let groups = read_groups(&cursors, ask.now);
    let requests: Vec<(&ResourceToRead, Vec<CallGroup>)> = resources
        .iter()
        .zip(&selections)
        .map(|(resource, (selected, _))| (resource, build_request(resource, selected, &groups)))
        .collect();
    let mut reads: Vec<ResourceRead> = stream::iter(
        requests
            .into_iter()
            .map(|(resource, calls)| read_resource(ask, resource, calls))
            .collect::<Vec<_>>(),
    )
    .buffered(METRIC_CONCURRENCY)
    .collect()
    .await;

    // A resource Azure refused its type's selection for publishes fewer metrics: it is read
    // again with its own definitions, and what the first read brought of it is dropped.
    for index in 0..resources.len() {
        let (Some(resource), Some(read)) = (resources.get(index), reads.get(index)) else {
            continue;
        };
        if !read.refused || selections.get(index).is_some_and(|(_, own)| *own) {
            continue;
        }
        match resource_selection(ask, resource, &mut own_cache).await {
            Ok(own) => {
                let calls = build_request(resource, &own, &groups);
                let again = read_resource(ask, resource, calls).await;
                if let (Some(slot), Some(selection)) =
                    (reads.get_mut(index), selections.get_mut(index))
                {
                    *slot = again;
                    *selection = (own, true);
                }
            }
            Err(error) if error.kind == FailureKind::Authentication => return Err(error),
            // Its own definitions could not be read: it is not read this time.
            Err(error) => {
                if let Some(slot) = reads.get_mut(index) {
                    *slot = ResourceRead {
                        failure: Some(error),
                        ..ResourceRead::default()
                    };
                }
            }
        }
    }
    state.insert(
        "azureResourceMetricDefinitions".to_string(),
        Value::Object(own_cache),
    );

    let mut metric_groups: Vec<(String, CloudMetricGroup)> = Vec::new();
    let mut groups_read: HashSet<String> = HashSet::new();
    let mut failed_resources = 0usize;
    let mut first_failure: Option<String> = None;
    for ((resource, read), (selected, _)) in resources.iter().zip(reads).zip(&selections) {
        if let Some(error) = &read.failure {
            if error.kind == FailureKind::Authentication {
                return Err(error.clone());
            }
            if read.answered == 0 && !is_budget_spent(error) {
                failed_resources += 1;
                first_failure.get_or_insert_with(|| error.message.clone());
            }
        }
        groups_read.extend(read.groups_read.iter().cloned());
        for (series, grain) in &read.series {
            file_series(
                &mut metric_groups,
                resource,
                selected,
                series,
                grain,
                || {
                    resource_attributes(
                        ask.service_name,
                        ask.connection_id,
                        &resource.subscription_id,
                        ask.tenant_id,
                    )
                },
            );
        }
    }
    if failed_resources > 0 {
        warnings.push(format!(
            "Could not read the metrics of {failed_resources} {} this time: {}",
            if failed_resources == 1 {
                "resource"
            } else {
                "resources"
            },
            first_failure.unwrap_or_default()
        ));
    }
    // A grain's window moves on once a call of it was answered.
    for key in groups_read {
        if let Some(group) = groups.get(&key) {
            if let Some(window) = group.window {
                cursors.insert(
                    group.cursor_key.clone(),
                    Value::from(window.end.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
        }
    }
    state.insert("cursors".to_string(), Value::Object(cursors));
    Ok(metric_groups.into_iter().map(|(_, group)| group).collect())
}
