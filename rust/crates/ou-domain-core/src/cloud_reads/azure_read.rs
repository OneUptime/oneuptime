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
//! same rows. Then their key metrics are read since the last read ([`super::azure_metrics`]):
//! the resources of a subscription, Region and type in batches of 50 from Azure Monitor's
//! regional data plane (`metrics:getBatch`), a few calls at once per subscription and Region,
//! and what Azure is too busy for asked again after a wait ([`super::azure_metric_reads`]). What
//! Azure would not read of a resource, and the batches it refused, are kept in the connection's
//! state ([`super::azure_metric_memory`]): a metric it does not serve for a resource is not asked
//! for again for a day. The series are handed to the metrics ingest under the connection's
//! telemetry service.

use super::aws_read::{CloudReadResult, DiscoveredResource};
use super::azure_catalog::{key_metrics, max_split_series_per_metric};
use super::azure_metric_memory::{
    batches_off_json, describe_not_read, describe_read_failure, describe_unresolved_resources,
    is_batch_off, next_status, prune_statuses, read_batches_off, read_resources_without_metrics,
    read_statuses, remember_batch_refusals, statuses_json, MetricStatus,
};
use super::azure_metric_reads::{
    CallFailure, MetricPlace, MetricReader, MetricRequest, MetricsAnswer, MetricsApi, NotRead,
    ReadResult, ResourceRead, AZURE_METRICS_BATCH_MAX_RESOURCES,
};
use super::azure_metrics::{
    additions_of_resource, apply_splits, build_request, call_aggregations, file_series,
    fingerprint, merge_selections, pick_definition_samples, read_cached_selection,
    read_capped_metrics, read_definitions, read_groups, read_metric_failures, read_metric_series,
    resource_additions, resource_attributes, select_metrics, selection_size, to_cached_selection,
    type_additions, with_resource_additions, CallGroup, ResourceToRead, SelectedMetric,
    AZURE_MAX_RESOURCES_WITH_METRICS,
};
use super::payload::{build_metrics_payloads, count_points, CloudMetricGroup};
use crate::cloud_connections::CloudAddedMetric;
use crate::cloud_costs::azure_pacing::read_rate_limit;
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_savings::azure::{
    explain_expired_secret, is_guid, is_resource_id, sign_in, sign_in_for,
};
use crate::cloud_savings::cloud::{
    answer_to, json_answer, scrub, split_list, Answer, CloudError, ConnectionSettings, FailureKind,
    URI_COMPONENT,
};
use crate::cloud_savings::clouds::Clouds;
use crate::cloud_shared::name_a_few;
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
    /// What people added to the reads, beyond the key metrics (`CloudConnection.addedMetrics`).
    pub added_metrics: &'a [CloudAddedMetric],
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
             AND "deletedAt" IS NULL"#,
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
pub(super) async fn get(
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
        let request = clouds
            .http
            .get(url)
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json");
        let answer = match answer_to(request).await {
            Ok(answer) => answer,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let Answer {
            status, text: body, ..
        } = answer;
        if (200..300).contains(&status) {
            return json_answer(PROVIDER_TITLE, step, body.as_bytes());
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

pub(super) fn is_budget_spent(error: &CloudError) -> bool {
    error.status.is_none() && error.message == BUDGET_SPENT
}

/// What a read, and a test, of an app that may read no subscription fails with.
pub(super) fn no_subscription() -> CloudError {
    CloudError {
        message: "The app may read no subscription. Give it the Monitoring Reader role on a subscription.".to_string(),
        kind: FailureKind::Permission,
        status: None,
        body: String::new(),
    }
}

/// What a read, and a test, says of a subscription whose resources Azure did not list.
pub(super) fn subscription_not_listed(subscription_id: &str, error: &CloudError) -> String {
    format!(
        "Could not list the resources of subscription {subscription_id}: {}",
        error.message
    )
}

/// The first `max_pages` pages of a listing, and whether it has more (`listPaged`): `nextLink`
/// is followed on the management host only, never with the token anywhere else.
async fn list_paged(
    clouds: &Clouds,
    token: &str,
    secret: &str,
    first_url: &str,
    step: &str,
    max_pages: usize,
    budget: &ReadBudget,
) -> Result<(Vec<Value>, bool), CloudError> {
    let management_host = reqwest::Url::parse(first_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    let mut items = Vec::new();
    let mut url = first_url.to_string();
    for _ in 0..max_pages {
        let answer = get(clouds, token, secret, &url, step, budget).await?;
        if let Some(values) = answer.get("value").and_then(Value::as_array) {
            items.extend(values.iter().cloned());
        }
        let next = text(answer.get("nextLink"));
        if next.is_empty() || next == url {
            return Ok((items, false));
        }
        let next_host = reqwest::Url::parse(&next)
            .ok()
            .and_then(|next| next.host_str().map(str::to_string));
        if next_host.as_deref() != Some(management_host.as_str()) {
            return Ok((items, false));
        }
        url = next;
    }
    Ok((items, true))
}

/// A subscription a connection reads (`AzureSubscription`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Subscription {
    pub(super) id: String,
    /// What Azure shows it as; its id, for one the connection names.
    pub(super) name: String,
}

/// The subscriptions to read (`getSubscriptions`): the ones the connection names, or every one
/// the app may read that is not disabled or deleted.
pub(super) async fn subscriptions(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    management: &str,
    token: &str,
    budget: &ReadBudget,
) -> Result<Vec<Subscription>, CloudError> {
    let named = split_list(&settings.config_text("subscriptionIds"));
    if !named.is_empty() {
        return Ok(named
            .into_iter()
            .map(|id| Subscription {
                name: id.clone(),
                id,
            })
            .collect());
    }
    let url = format!("{management}/subscriptions?api-version={AZURE_SUBSCRIPTIONS_API_VERSION}");
    let secret = settings.secret_text("clientSecret");
    let (listed, _) = list_paged(
        clouds,
        token,
        &secret,
        &url,
        "subscriptions request",
        MAX_LIST_PAGES,
        budget,
    )
    .await?;
    Ok(listed
        .iter()
        .filter(|subscription| {
            let state = text(subscription.get("state")).to_lowercase();
            state != "disabled" && state != "deleted"
        })
        .map(|subscription| {
            let id = text(subscription.get("subscriptionId"));
            let name = text(subscription.get("displayName"));
            Subscription {
                name: if name.is_empty() { id.clone() } else { name },
                id,
            }
        })
        .filter(|subscription| !subscription.id.is_empty())
        .collect())
}

/// The first `max_pages` pages of a subscription's resources, and whether it has more
/// (`listResources`).
pub(super) async fn list_resources(
    clouds: &Clouds,
    management: &str,
    token: &str,
    secret: &str,
    subscription_id: &str,
    max_pages: usize,
    budget: &ReadBudget,
) -> Result<(Vec<ArmResource>, bool), CloudError> {
    let url = format!(
        "{management}/subscriptions/{}/resources?api-version={AZURE_RESOURCES_API_VERSION}&%24top=1000",
        utf8_percent_encode(subscription_id.trim(), URI_COMPONENT)
    );
    let (listed, has_more) = list_paged(
        clouds,
        token,
        secret,
        &url,
        "resources request",
        max_pages,
        budget,
    )
    .await?;
    let resources = listed
        .iter()
        .map(|resource| ArmResource {
            id: text(resource.get("id")),
            name: text(resource.get("name")),
            resource_type: text(resource.get("type")),
            location: text(resource.get("location")),
            kind: text(resource.get("kind")),
        })
        .filter(|resource| !resource.id.is_empty() && !resource.resource_type.is_empty())
        .collect();
    Ok((resources, has_more))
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
        added_metrics,
    } = ask;
    let mut next_state = state.clone();
    let mut warnings = Vec::new();
    let mut found: HashMap<String, (MonitoredResource, ResourceToRead)> = HashMap::new();
    let us_government = settings.is_azure_government()?;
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
        let mut listed: Vec<String> = subscriptions(clouds, settings, &management, &token, budget)
            .await?
            .into_iter()
            .map(|subscription| subscription.id)
            .collect();
        if listed.len() > AZURE_MAX_SUBSCRIPTIONS {
            warnings.push(format!(
                "The app may read {} subscriptions; the first {AZURE_MAX_SUBSCRIPTIONS} are read. Name the ones to read under Subscriptions.",
                listed.len()
            ));
            listed.truncate(AZURE_MAX_SUBSCRIPTIONS);
        }
        if listed.is_empty() {
            return Err(no_subscription());
        }
        let outcomes: Vec<Result<(Vec<ArmResource>, bool), CloudError>> = stream::iter(
            listed
                .iter()
                .map(|subscription_id| {
                    list_resources(
                        clouds,
                        &management,
                        &token,
                        &secret,
                        subscription_id,
                        MAX_LIST_PAGES,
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
                Ok((resources, _)) => {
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
                    warnings.push(subscription_not_listed(subscription_id, &error));
                    first_error.get_or_insert(error);
                }
            }
        }
        if let (false, Some(error)) = (listed_any, first_error) {
            return Err(error);
        }
        accounts = listed;
        // The next read lists again what the server's stop cut short.
        if !budget.has_stopped() {
            next_state.insert(
                "inventoryAt".to_string(),
                Value::from(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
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

    // 2. Their key metrics since the last read - but of the resources the inventory found Azure
    // Monitor keeps none of (#12990).
    let without_metrics =
        read_resources_without_metrics(next_state.get("azureResourcesWithoutMetrics"));
    let mut reading: Vec<ResourceToRead> = found
        .values()
        .map(|(_, to_read)| to_read.clone())
        .filter(|to_read| {
            key_metrics(&to_read.resource_type).is_some()
                && !without_metrics.contains(&to_read.arm_id.to_lowercase())
        })
        .collect();
    reading.sort_by(|a, b| a.arm_id.cmp(&b.arm_id));
    let groups = if reading.is_empty() {
        // Nothing to ask: what earlier reads kept of resources now left out, or no longer
        // read, ages as it would, and refused batches past their day are dropped.
        forget_metric_reads(&mut next_state, &without_metrics, now);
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
            settings,
            us_government,
            management: &management,
            token: &token,
            secret: &secret,
            budget,
            now,
            service_name,
            connection_id,
            tenant_id: &settings.config_text("tenantId"),
            is_listing: !completely_listed_accounts.is_empty(),
            added_metrics,
        };
        read_metrics(
            &metrics,
            &reading,
            &without_metrics,
            &mut next_state,
            &mut warnings,
        )
        .await?
    };

    let spent = budget.is_spent();
    if spent {
        warnings.push("This read stopped at its limit and carries on within a minute.".to_string());
        completely_listed_accounts.clear();
    }
    let reported: HashSet<String> = HashSet::new();
    Ok(CloudReadResult {
        accounts,
        accounts_read: completely_listed_accounts.clone(),
        resources: found
            .into_values()
            .map(|(resource, _)| DiscoveredResource {
                resource,
                display_name: None,
            })
            .collect(),
        completely_listed_accounts,
        payloads: build_metrics_payloads(&groups),
        points_written: count_points(&groups),
        reported,
        request_count: budget.used(),
        warnings,
        complete: !spent,
        next_state,
    })
}

/// What a read with no metrics to ask keeps of what earlier reads could not read: none of a
/// resource left out, nothing older than a week, and the refused batches still in force.
fn forget_metric_reads(
    state: &mut Map<String, Value>,
    without_metrics: &HashSet<String>,
    now: DateTime<Utc>,
) {
    let mut statuses = read_statuses(state.get("azureMetricStatus"));
    statuses.retain(|id, _| !without_metrics.contains(id));
    state.insert(
        "azureMetricStatus".to_string(),
        statuses_json(&prune_statuses(statuses, now)),
    );
    let batches_off = read_batches_off(state.get("azureMetricBatchesOff"), now);
    state.insert(
        "azureMetricBatchesOff".to_string(),
        batches_off_json(&batches_off),
    );
}

/// What the metric read reads with.
struct MetricsAsk<'a> {
    clouds: &'a Clouds,
    settings: &'a ConnectionSettings,
    us_government: bool,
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
    /// What people added to the reads.
    added_metrics: &'a [CloudAddedMetric],
}

const AZURE_METRIC_DEFINITIONS_API_VERSION: &str = "2018-01-01";
const AZURE_METRICS_API_VERSION: &str = "2023-10-01";
/// The batch API's version (`AZURE_METRICS_BATCH_API_VERSION`).
const AZURE_METRICS_BATCH_API_VERSION: &str = "2023-10-01";
/// What a token for Azure Monitor's regional data plane is asked for
/// (`AZURE_METRICS_DATA_PLANE_RESOURCE`).
const AZURE_METRICS_DATA_PLANE_SCOPE: &str = "https://metrics.monitor.azure.com/.default";
/// Definitions read at a time, of the resources read again with their own.
const DEFINITION_CONCURRENCY: usize = 8;
/// The longest message a refused call keeps (`MAX_LLM_PROVIDER_ERROR_LENGTH`).
const MAX_ERROR_LENGTH: usize = 1000;
const TRUNCATION_MARKER: &str = "... (truncated)";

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
    // The metrics added to every resource of the type.
    let added = type_additions(ask.added_metrics, &first.resource_type);
    let print = fingerprint(entry, &added);
    if let Some(cached) = read_cached_selection(cache.get(&key), &print, ask.now, !ask.is_listing) {
        return Ok(cached);
    }
    let enough = selection_size(entry, &added);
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
            Ok(answer) => {
                selections.push(select_metrics(entry, &read_definitions(&answer), &added))
            }
            Err(error) if is_budget_spent(&error) => return Err(error),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
        // Every metric found: the other samples would add nothing.
        if merge_selections(entry, &selections, &added).len() >= enough {
            break;
        }
    }
    if let (true, Some(error)) = (selections.is_empty(), first_error) {
        return Err(error);
    }
    let selected = merge_selections(entry, &selections, &added);
    cache.insert(key, to_cached_selection(&selected, &print, ask.now));
    Ok(selected)
}

/// Resources at most whose own selection a connection keeps (`AZURE_MAX_RESOURCE_DEFINITIONS`).
const AZURE_MAX_RESOURCE_DEFINITIONS: usize = 500;

/// A resource's own selection, read from its own definitions, with the metrics added to it
/// (`added`: its type's and its own) its definitions list (`getResourceSelection`).
async fn resource_selection(
    ask: &MetricsAsk<'_>,
    resource: &ResourceToRead,
    added: &[CloudAddedMetric],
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
    Ok(select_metrics(entry, &read_definitions(&answer), added))
}

/// A resource's own selection kept a day in `cache` (the connection's
/// `azureResourceMetricDefinitions`) by its lowercased ARM id, the oldest given way past
/// [`AZURE_MAX_RESOURCE_DEFINITIONS`].
fn keep_resource_selection(
    cache: &mut Map<String, Value>,
    resource: &ResourceToRead,
    selected: &[SelectedMetric],
    added: &[CloudAddedMetric],
    now: DateTime<Utc>,
) {
    let Some(entry) = key_metrics(&resource.resource_type) else {
        return;
    };
    cache.insert(
        resource.arm_id.to_lowercase(),
        to_cached_selection(selected, &fingerprint(entry, added), now),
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
}

/// A refused call's message, as Node's providers word one: the step, the status and Azure's
/// answer, [`MAX_ERROR_LENGTH`] at most.
fn refusal_message(step: &str, status: u16, body: &str, secrets: &[&str]) -> String {
    let message = scrub(
        &format!(
            "{PROVIDER_TITLE} {step} failed with HTTP {status}: {}",
            body.trim()
        ),
        secrets,
    );
    if message.chars().count() <= MAX_ERROR_LENGTH {
        return message;
    }
    let kept: String = message
        .chars()
        .take(MAX_ERROR_LENGTH - TRUNCATION_MARKER.len())
        .collect();
    format!("{kept}{TRUNCATION_MARKER}")
}

/// One metric call, asked once - its caller asks again (`getOnce`): its JSON, or Azure's
/// refusal with the wait its headers asked for.
async fn send_once(
    request: reqwest::RequestBuilder,
    step: &str,
    secrets: &[&str],
) -> Result<Value, CallFailure> {
    let failed = |error| CallFailure::Failed {
        error,
        retry_after_ms: None,
    };
    let Answer {
        status,
        headers,
        text: body,
    } = answer_to(request)
        .await
        .map_err(|error| failed(CloudError::unreachable(PROVIDER_TITLE, step, &error)))?;
    let retry_after_ms = read_rate_limit(&headers, Utc::now().timestamp_millis()).retry_after_ms;
    if (200..300).contains(&status) {
        return json_answer(PROVIDER_TITLE, step, body.as_bytes()).map_err(failed);
    }
    Err(CallFailure::Failed {
        error: CloudError::from_status(
            refusal_message(step, status, &body, secrets),
            status,
            scrub(&body, secrets),
        ),
        retry_after_ms,
    })
}

fn settings_failure(message: impl Into<String>) -> CallFailure {
    CallFailure::Failed {
        error: CloudError::settings(message),
        retry_after_ms: None,
    }
}

/// A metrics answer of one resource, each series read with its metric's aggregation.
fn answer_of(answer: &Value, group: &CallGroup, metrics: &[SelectedMetric]) -> MetricsAnswer {
    let aggregation_of: HashMap<String, String> = metrics
        .iter()
        .map(|metric| (metric.name.to_lowercase(), metric.aggregation.clone()))
        .collect();
    MetricsAnswer {
        series: read_metric_series(answer, &aggregation_of),
        failures: read_metric_failures(answer),
        capped: if group.split_by.is_some() {
            read_capped_metrics(answer, split_top(group))
        } else {
            Vec::new()
        },
    }
}

/// The most series of each metric a split read asks for.
fn split_top(group: &CallGroup) -> usize {
    group
        .top
        .filter(|top| *top > 0)
        .unwrap_or_else(max_split_series_per_metric)
}

/// A split read's order, the busiest values first ("sum desc"), as Azure Monitor takes one.
fn split_order(group: &CallGroup) -> Option<&str> {
    group.order_by.as_deref().filter(|order| {
        order
            .strip_suffix(" desc")
            .is_some_and(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase()))
    })
}

/// A dimension name a split read may name in its filter: letters and digits.
fn is_dimension_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && name.len() <= 64
        && characters.all(|c| c.is_ascii_alphanumeric())
}

/// Azure Monitor as the read asks it (Node's `AzureArm` metric calls): Resource Manager for one
/// resource, the regional data plane for a batch.
struct ArmMetrics<'a> {
    ask: &'a MetricsAsk<'a>,
}

#[async_trait::async_trait]
impl MetricsApi for ArmMetrics<'_> {
    /// Azure Monitor's data plane answers `getBatch` in the public cloud, at a host of each
    /// Region's own. A global resource (a Front Door profile) and Azure Government's are read a
    /// resource at a time (`canBatchMetrics`).
    fn can_batch_metrics(&self, region: &str) -> bool {
        let name = region.trim().to_lowercase();
        !self.ask.us_government
            && name != "global"
            && (2..=40).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }

    async fn sign_in_for_batches(&self) -> Result<(), CloudError> {
        sign_in_for(
            self.ask.clouds,
            self.ask.settings,
            self.ask.us_government,
            AZURE_METRICS_DATA_PLANE_SCOPE,
        )
        .await
        .map(|_| ())
    }

    /// Up to 20 metrics of one resource over the call's window, each with its own aggregation.
    /// Split by a dimension, the same one call answers a series per value of it, up to `top`;
    /// `ValidateDimensions=false`: a metric without the dimension is answered whole.
    async fn get_metrics(
        &self,
        resource_id: &str,
        group: &CallGroup,
        metrics: &[SelectedMetric],
    ) -> Result<MetricsAnswer, CallFailure> {
        if !is_resource_id(resource_id) {
            return Err(settings_failure(format!(
                "\"{resource_id}\" is not an Azure resource ID."
            )));
        }
        let split_by = group.split_by.as_deref().map(str::trim).unwrap_or("");
        if !split_by.is_empty() && !is_dimension_name(split_by) {
            return Err(settings_failure(format!(
                "Cannot split metrics by \"{split_by}\"."
            )));
        }
        if !self.ask.budget.take() {
            return Err(CallFailure::BudgetSpent);
        }
        let names = metrics
            .iter()
            .map(|metric| metric.name.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let timespan = format!(
            "{}/{}",
            group
                .window
                .start
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            group
                .window
                .end
                .to_rfc3339_opts(SecondsFormat::Millis, true)
        );
        let mut url = format!(
            "{}{}/providers/Microsoft.Insights/metrics?api-version={AZURE_METRICS_API_VERSION}&metricnames={}&timespan={}&interval={}&aggregation={}",
            self.ask.management,
            resource_id,
            query(&names),
            query(&timespan),
            query(&group.grain),
            query(&call_aggregations(metrics).join(",")),
        );
        if !split_by.is_empty() {
            url.push_str(&format!(
                "&%24filter={}&top={}",
                query(&format!("{split_by} eq '*'")),
                split_top(group)
            ));
            if let Some(order) = split_order(group) {
                url.push_str(&format!("&orderby={}", query(order)));
            }
            url.push_str("&ValidateDimensions=false");
        }
        let request = self
            .ask
            .clouds
            .http
            .get(&url)
            .bearer_auth(self.ask.token)
            .header(reqwest::header::ACCEPT, "application/json");
        let answer = send_once(
            request,
            "metrics request",
            &[self.ask.secret, self.ask.token],
        )
        .await?;
        Ok(answer_of(&answer, group, metrics))
    }

    /// The same metrics of up to 50 resources of one subscription, Region and type at once,
    /// from Azure Monitor's regional data plane (`metrics:getBatch`), signed in for it - which
    /// takes Monitoring Reader on the subscription itself; the token goes to that Region's host
    /// alone. Split by a dimension, each resource's answer has a series per value of it, up to
    /// `top`, as the batch API's filter, top and orderby take it.
    async fn get_metrics_batch(
        &self,
        place: &MetricPlace,
        resource_ids: &[String],
        group: &CallGroup,
        metrics: &[SelectedMetric],
    ) -> Result<HashMap<String, MetricsAnswer>, CallFailure> {
        if !is_guid(place.subscription_id.trim()) {
            return Err(settings_failure("Subscription ID must be a GUID."));
        }
        let split_by = group.split_by.as_deref().map(str::trim).unwrap_or("");
        if !split_by.is_empty() && !is_dimension_name(split_by) {
            return Err(settings_failure(format!(
                "Cannot split metrics by \"{split_by}\"."
            )));
        }
        let region = place.region.trim().to_lowercase();
        if !self.can_batch_metrics(&region) {
            return Err(settings_failure(format!(
                "Azure Monitor's metrics cannot be read in batches in \"{}\".",
                place.region
            )));
        }
        if resource_ids.is_empty() || resource_ids.len() > AZURE_METRICS_BATCH_MAX_RESOURCES {
            return Err(settings_failure(format!(
                "A metrics batch reads 1 to {AZURE_METRICS_BATCH_MAX_RESOURCES} resources."
            )));
        }
        // Leave out any ID that fails validation so one bad name never costs the whole batch
        // (`#21771`); fail only when nothing in the batch is a valid ARM resource ID.
        let valid_ids: Vec<&String> = resource_ids
            .iter()
            .filter(|id| is_resource_id(id))
            .collect();
        if valid_ids.is_empty() {
            let bad = resource_ids.first().map(String::as_str).unwrap_or("");
            return Err(settings_failure(format!(
                "\"{bad}\" is not an Azure resource ID."
            )));
        }
        if !self.ask.budget.take() {
            return Err(CallFailure::BudgetSpent);
        }
        let names = metrics
            .iter()
            .map(|metric| metric.name.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let mut url = format!(
            "{}/subscriptions/{}/metrics:getBatch?starttime={}&endtime={}&interval={}&metricnamespace={}&metricnames={}&aggregation={}",
            self.ask.clouds.endpoints.azure_metrics_batch(&region),
            query(place.subscription_id.trim()),
            query(&group.window.start.to_rfc3339_opts(SecondsFormat::Millis, true)),
            query(&group.window.end.to_rfc3339_opts(SecondsFormat::Millis, true)),
            query(&group.grain),
            query(&place.resource_type),
            query(&names),
            query(&call_aggregations(metrics).join(",")),
        );
        if !split_by.is_empty() {
            url.push_str(&format!(
                "&filter={}&top={}",
                query(&format!("{split_by} eq '*'")),
                split_top(group)
            ));
            if let Some(order) = split_order(group) {
                url.push_str(&format!("&orderby={}", query(order)));
            }
        }
        url.push_str(&format!("&api-version={AZURE_METRICS_BATCH_API_VERSION}"));
        let token = sign_in_for(
            self.ask.clouds,
            self.ask.settings,
            self.ask.us_government,
            AZURE_METRICS_DATA_PLANE_SCOPE,
        )
        .await
        .map_err(|error| CallFailure::Failed {
            error,
            retry_after_ms: None,
        })?;
        // The property's name is lower case, as the reference requires.
        let request = self
            .ask
            .clouds
            .http
            .post(&url)
            .bearer_auth(&token)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(&serde_json::json!({ "resourceids": valid_ids }));
        let answer = send_once(
            request,
            "metrics batch request",
            &[self.ask.secret, token.as_str()],
        )
        .await?;
        Ok(answer
            .get("values")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|values| {
                let id = text(values.get("resourceid")).to_lowercase();
                (!id.is_empty()).then(|| (id, answer_of(values, group, metrics)))
            })
            .collect())
    }

    async fn sleep(&self, wait_ms: i64) {
        self.ask
            .clouds
            .wait_as_asked(std::time::Duration::from_millis(
                u64::try_from(wait_ms).unwrap_or(0),
            ))
            .await;
    }
}

/// A resource whose metrics Azure Monitor read, and what it was read with.
struct ReadOf {
    read: ResourceRead,
    /// Its type's selection, or its own.
    selected: Vec<SelectedMetric>,
}

async fn read_type_metric_selections(
    ask: &MetricsAsk<'_>,
    resources: &[ResourceToRead],
    state: &mut Map<String, Value>,
    warnings: &mut Vec<String>,
) -> Result<HashMap<String, Vec<SelectedMetric>>, CloudError> {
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
    Ok(selected_by_type)
}

#[allow(clippy::too_many_arguments)]
fn collect_metric_read_outcomes(
    ask: &MetricsAsk<'_>,
    resources: &[ResourceToRead],
    reads: &[ReadOf],
    statuses: &mut BTreeMap<String, MetricStatus>,
    batches_off: &mut BTreeMap<String, String>,
    first_read: &ReadResult,
    warnings: &mut Vec<String>,
) -> Vec<CloudMetricGroup> {
    let mut metric_groups: Vec<(String, CloudMetricGroup)> = Vec::new();
    let mut failed_resources = 0usize;
    let mut first_failure: Option<CloudError> = None;
    // "metric|kind|code": what Azure Monitor answered, and of how many resources.
    let mut metric_failures: Vec<(String, NotRead, usize)> = Vec::new();
    // Resources Azure Monitor could not resolve, and what it said of the first.
    let mut unresolved: Vec<String> = Vec::new();
    let mut unresolved_said: Option<String> = None;
    // Resources with more queues and topics than a read reads.
    let mut capped: Vec<String> = Vec::new();
    for (resource, item) in resources.iter().zip(reads) {
        let read = &item.read;
        let key = resource.arm_id.to_lowercase();
        match next_status(statuses.get(&key), read, ask.now) {
            Some(status) => {
                statuses.insert(key, status);
            }
            None => {
                statuses.remove(&key);
            }
        }
        if let (0, Some(failure)) = (
            read.answered_calls,
            read.failure.as_ref().or(read.refusal.as_ref()),
        ) {
            failed_resources += 1;
            first_failure.get_or_insert_with(|| failure.clone());
            continue;
        }
        // Said once for the resource, not once for each of its metrics.
        if let Some(first) = read.not_read.iter().find(|not_read| not_read.is_unresolved) {
            unresolved.push(resource.name.clone());
            unresolved_said.get_or_insert_with(|| {
                if first.message.is_empty() {
                    first.code.clone()
                } else {
                    first.message.clone()
                }
            });
        }
        for not_read in read
            .not_read
            .iter()
            .filter(|not_read| !not_read.is_unresolved)
        {
            let failure_key = format!(
                "{}|{}|{}",
                not_read.metric.name.to_lowercase(),
                not_read.kind.as_str(),
                not_read.code
            );
            match metric_failures
                .iter_mut()
                .find(|(existing, _, _)| *existing == failure_key)
            {
                Some((_, _, count)) => *count += 1,
                None => metric_failures.push((failure_key, not_read.clone(), 1)),
            }
        }
        if !read.capped.is_empty() {
            capped.push(resource.name.clone());
        }
        for (series, grain) in &read.series {
            file_series(
                &mut metric_groups,
                resource,
                &item.selected,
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
    if let Some(failure) = &first_failure {
        warnings.push(format!(
            "Could not read the metrics of {failed_resources} {} this time: {}",
            if failed_resources == 1 {
                "resource"
            } else {
                "resources"
            },
            describe_read_failure(failure)
        ));
    }
    if let Some(said) = &unresolved_said {
        warnings.push(describe_unresolved_resources(&unresolved, said, ask.now));
    }
    for (_, not_read, count) in &metric_failures {
        warnings.push(describe_not_read(not_read, *count, ask.now));
    }
    warnings.extend(remember_batch_refusals(
        batches_off,
        &first_read.batch_refusals,
        first_read.batch_sign_in_failure.as_ref(),
        ask.now,
    ));
    // Shown under the connection's status on Cloud > Connect, as the queue's Broker metrics
    // card tells its reader to look there: which namespaces, and the way to read the rest.
    if !capped.is_empty() {
        let max = format_thousands(max_split_series_per_metric());
        let names = name_a_few(&capped);
        warnings.push(if capped.len() == 1 {
            format!("{names} has {max} or more queues, topics or event hubs: a read takes the metrics of {max} of them. The collector's azure_monitor receiver can read the rest.")
        } else {
            format!("{names} have {max} or more queues, topics or event hubs each: a read takes the metrics of {max} of each. The collector's azure_monitor receiver can read the rest.")
        });
    }
    metric_groups.into_iter().map(|(_, group)| group).collect()
}

/// The key metrics of `resources` since the last read (`AzureCloudConnector.read`'s metric
/// half): each type's selection kept in `state.azureMetricDefinitions`, each grain's window in
/// `state.cursors`, what Azure would not read of each resource in `state.azureMetricStatus`,
/// the batches it refused in `state.azureMetricBatchesOff`, the series filed by subscription.
/// A refused credential fails the read.
async fn read_metrics(
    ask: &MetricsAsk<'_>,
    resources: &[ResourceToRead],
    without_metrics: &HashSet<String>,
    state: &mut Map<String, Value>,
    warnings: &mut Vec<String>,
) -> Result<Vec<CloudMetricGroup>, CloudError> {
    let selected_by_type = read_type_metric_selections(ask, resources, state, warnings).await?;

    let mut cursors: Map<String, Value> = state
        .get("cursors")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let groups = read_groups(&cursors, ask.now);
    // What earlier reads could not read of each resource, and the batches Azure refused. What
    // they kept of a resource now left out says nothing more.
    let mut statuses = read_statuses(state.get("azureMetricStatus"));
    statuses.retain(|id, _| !without_metrics.contains(id));
    let mut batches_off = read_batches_off(state.get("azureMetricBatchesOff"), ask.now);

    // Each resource's selection: its own when an earlier read found it publishes fewer metrics
    // than its type's (kept a day), else the type's - with its own additions, which its
    // definitions listed when they were added - and each addition's split as it is now.
    let mut own_cache: Map<String, Value> = state
        .get("azureResourceMetricDefinitions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let selections: Vec<(Vec<SelectedMetric>, bool)> = resources
        .iter()
        .map(|resource| {
            let added =
                additions_of_resource(ask.added_metrics, &resource.arm_id, &resource.resource_type);
            let own = key_metrics(&resource.resource_type).and_then(|entry| {
                read_cached_selection(
                    own_cache.get(&resource.arm_id.to_lowercase()),
                    &fingerprint(entry, &added),
                    ask.now,
                    false,
                )
            });
            match own {
                Some(own) => (apply_splits(own, &added), true),
                None => (
                    apply_splits(
                        with_resource_additions(
                            selected_by_type
                                .get(&resource.resource_type.to_lowercase())
                                .cloned()
                                .unwrap_or_default(),
                            &resource_additions(
                                ask.added_metrics,
                                &resource.arm_id,
                                &resource.resource_type,
                            ),
                        ),
                        &added,
                    ),
                    false,
                ),
            }
        })
        .collect();
    let request_of = |resource: &ResourceToRead, selected: &[SelectedMetric]| {
        build_request(
            resource,
            selected,
            &groups,
            statuses.get(&resource.arm_id.to_lowercase()),
            ask.now,
        )
    };
    let api = ArmMetrics { ask };
    let batches_off_now = batches_off.clone();
    let can_batch = move |place: &MetricPlace| !is_batch_off(&batches_off_now, place);
    let reader = MetricReader::new(&api, ask.budget, &can_batch);
    let requests: Vec<MetricRequest> = resources
        .iter()
        .zip(&selections)
        .map(|(resource, (selected, _))| request_of(resource, selected))
        .collect();
    let first_read = reader.read(&requests, true).await?;
    let mut groups_read: HashSet<String> = first_read.groups_read.clone();
    let mut reads: Vec<ReadOf> = first_read
        .reads
        .iter()
        .cloned()
        .zip(&selections)
        .map(|(read, (selected, _))| ReadOf {
            read,
            selected: selected.clone(),
        })
        .collect();

    // A resource Azure refused its type's selection for publishes fewer metrics: it is read
    // again, a resource at a time, with its own definitions - kept a day. What the first read
    // brought of it is dropped: the second reads all of it.
    let refused: Vec<usize> = reads
        .iter()
        .enumerate()
        .filter(|(index, item)| {
            item.read.refusal.is_some() && selections.get(*index).is_some_and(|(_, own)| !*own)
        })
        .map(|(index, _)| index)
        .collect();
    let reselected: Vec<(usize, Result<Vec<SelectedMetric>, CloudError>)> = stream::iter(
        refused
            .iter()
            .filter_map(|index| resources.get(*index).map(|resource| (*index, resource)))
            .map(|(index, resource)| async move {
                let added = additions_of_resource(
                    ask.added_metrics,
                    &resource.arm_id,
                    &resource.resource_type,
                );
                (index, resource_selection(ask, resource, &added).await)
            })
            .collect::<Vec<_>>(),
    )
    .buffered(DEFINITION_CONCURRENCY)
    .collect()
    .await;
    let mut again: Vec<(usize, Vec<SelectedMetric>)> = Vec::new();
    for (index, outcome) in reselected {
        let Some(resource) = resources.get(index) else {
            continue;
        };
        match outcome {
            Ok(own) => {
                let added = additions_of_resource(
                    ask.added_metrics,
                    &resource.arm_id,
                    &resource.resource_type,
                );
                keep_resource_selection(&mut own_cache, resource, &own, &added, ask.now);
                again.push((index, apply_splits(own, &added)));
            }
            Err(error) if error.kind == FailureKind::Authentication => return Err(error),
            // Its own definitions could not be read: it is not read this time.
            Err(error) => {
                if let Some(item) = reads.get_mut(index) {
                    let is_cut_short = is_budget_spent(&error);
                    item.read = ResourceRead {
                        is_cut_short,
                        failure: (!is_cut_short).then_some(error),
                        ..ResourceRead::of(item.read.place.clone())
                    };
                }
            }
        }
    }
    if !again.is_empty() {
        let requests: Vec<MetricRequest> = again
            .iter()
            .filter_map(|(index, own)| {
                resources
                    .get(*index)
                    .map(|resource| request_of(resource, own))
            })
            .collect();
        let second_read = reader.read(&requests, false).await?;
        for ((index, own), read) in again.into_iter().zip(second_read.reads) {
            if let Some(item) = reads.get_mut(index) {
                *item = ReadOf {
                    read,
                    selected: own,
                };
            }
        }
        groups_read.extend(second_read.groups_read);
    }
    state.insert(
        "azureResourceMetricDefinitions".to_string(),
        Value::Object(own_cache),
    );

    let metric_groups = collect_metric_read_outcomes(
        ask,
        resources,
        &reads,
        &mut statuses,
        &mut batches_off,
        &first_read,
        warnings,
    );
    state.insert(
        "azureMetricStatus".to_string(),
        statuses_json(&prune_statuses(statuses, ask.now)),
    );
    state.insert(
        "azureMetricBatchesOff".to_string(),
        batches_off_json(&batches_off),
    );
    // A grain's window moves on once a call of it was answered: a resource that failed misses
    // that stretch rather than every other one being written twice.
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
    Ok(metric_groups)
}

/// A count as `toLocaleString("en-US")` writes it: "1,000".
fn format_thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut grouped = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use crate::cloud_savings::whole_answers_tests::cloud_that;
    use axum::extract::{OriginalUri, Path};
    use axum::http::StatusCode;
    use axum::routing::{any, post as axum_post};
    use axum::Router;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    #[tokio::test]
    async fn azure_read_helpers_paging_expiry_warning_and_error_paths_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(format_thousands(1234567), "1,234,567");
        assert_eq!(format_thousands(99), "99");
        assert!(is_budget_spent(&budget_spent()));
        assert!(!is_budget_spent(&CloudError::settings("other")));

        let now = DateTime::parse_from_rfc3339("2026-12-18T10:00:00Z")?.with_timezone(&Utc);
        let expiring = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "azure".to_string(),
            config: Map::from_iter([
                ("tenantId".into(), json!("contoso.onmicrosoft.com")),
                (
                    "clientId".into(),
                    json!("22222222-3333-4444-5555-666666666666"),
                ),
                (
                    AZURE_SECRET_EXPIRES_AT_KEY.into(),
                    json!("2026-12-25T10:00:00Z"),
                ),
            ]),
            secrets: Map::from_iter([("clientSecret".into(), json!("az-secret-xyz"))]),
        };
        assert!(secret_expiry_warning(&expiring, now).is_some());
        let far_future = ConnectionSettings {
            config: Map::from_iter([(
                AZURE_SECRET_EXPIRES_AT_KEY.into(),
                json!("2029-12-25T10:00:00Z"),
            )]),
            ..expiring.clone()
        };
        assert!(secret_expiry_warning(&far_future, now).is_none());

        // Local Axum stub for Azure token + subscriptions + resources (including off-host nextLink guard + 403 error)
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        let p2_url = format!("{base}/subscriptions_p2");
        let app = Router::new()
            .route(
                "/{*rest}",
                axum_post(|| async {
                    (StatusCode::OK, json!({"access_token": "az-tok", "expires_in": 3600}).to_string())
                })
                .get(move |Path(rest): Path<String>| {
                    let p2 = p2_url.clone();
                    async move {
                        if rest == "subscriptions" {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [
                                        { "subscriptionId": "sub-1", "state": "Enabled" },
                                        { "subscriptionId": "sub-off", "state": "Disabled" }
                                    ],
                                    "nextLink": p2
                                })
                                .to_string(),
                            );
                        }
                        if rest == "subscriptions_p2" {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [{ "subscriptionId": "sub-2", "state": "Enabled" }],
                                    "nextLink": "https://evil.example/steal"
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("subscriptions/sub-1/resources") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [{
                                        "id": "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1",
                                        "name": "vm1",
                                        "type": "Microsoft.Compute/virtualMachines",
                                        "location": "eastus"
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("subscriptions/sub-2/resources") {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"error": {"message": "denied for az-secret-xyz"}}).to_string(),
                            );
                        }
                        (StatusCode::OK, json!({"value": []}).to_string())
                    }
                }),
            );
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
        let budget = ReadBudget::new(20, std::time::Duration::from_secs(10));

        let subs = subscriptions(&clouds, &expiring, &base, "az-tok", &budget)
            .await
            .map_err(|e| e.message)?;
        let ids: Vec<&str> = subs.iter().map(|sub| sub.id.as_str()).collect();
        assert_eq!(ids, ["sub-1", "sub-2"]);

        let list = |subscription: &'static str| {
            list_resources(
                &clouds,
                &base,
                "az-tok",
                "az-secret-xyz",
                subscription,
                MAX_LIST_PAGES,
                &budget,
            )
        };
        let (res, has_more) = list("sub-1").await.map_err(|e| e.message)?;
        assert_eq!((res.len(), has_more), (1, false));

        let err = list("sub-2").await;
        assert!(err.is_err());
        assert!(!err
            .err()
            .map(|e| e.message)
            .unwrap_or_default()
            .contains("az-secret-xyz"));

        // Budget spent path in get()
        let empty_budget = ReadBudget::new(0, std::time::Duration::from_secs(10));
        let spent_err = get(
            &clouds,
            "az-tok",
            "az-secret-xyz",
            &format!("{base}/subscriptions"),
            "sub",
            &empty_budget,
        )
        .await;
        assert!(spent_err.err().is_some_and(|e| is_budget_spent(&e)));
        Ok(())
    }

    #[tokio::test]
    async fn azure_read_coverage_push_full_read_metrics_batches_and_fallbacks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: is_dimension_name, split_order, split_top, keep_resource_selection eviction (>500), refusal_message truncation
        assert!(is_dimension_name("EntityName"));
        assert!(!is_dimension_name("1bad"));
        assert!(!is_dimension_name("bad-name"));
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:00:00Z")?.with_timezone(&Utc);
        let group_ok = CallGroup {
            group_key: "PT1M".into(),
            grain: "PT1M".into(),
            window: super::super::windows::MetricWindow {
                start: now - chrono::Duration::minutes(5),
                end: now,
                period_seconds: 60,
            },
            metrics: Vec::new(),
            split_by: Some("EntityName".into()),
            top: Some(5),
            order_by: Some("total desc".into()),
            batches_split: false,
            reports_capped: false,
        };
        assert_eq!(split_top(&group_ok), 5);
        assert_eq!(split_order(&group_ok), Some("total desc"));
        let long_msg = refusal_message("step", 500, &"x".repeat(2000), &["secret"]);
        assert!(long_msg.ends_with(TRUNCATION_MARKER));

        let mut own_cache = Map::new();
        for i in 0..501 {
            own_cache.insert(
                format!("/subscriptions/sub-1/rg/vm-{i}"),
                json!({"at": format!("2026-12-18T00:{:02}:{:02}Z", i / 60, i % 60)}),
            );
        }
        let sample_res = ResourceToRead {
            arm_id: "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm-new".into(),
            name: "vm-new".into(),
            resource_type: "Microsoft.Compute/virtualMachines".into(),
            resource_group: "rg".into(),
            location: "eastus".into(),
            subscription_id: "11111111-2222-3333-4444-555555555555".into(),
            kind: String::new(),
        };
        keep_resource_selection(&mut own_cache, &sample_res, &[], &[], now);
        assert_eq!(own_cache.len(), AZURE_MAX_RESOURCE_DEFINITIONS);

        // Local mock exercising full read_azure:
        // - subscriptions > 50 warning, empty subscriptions error, partial sub list error
        // - type_selection + ArmMetrics::get_metrics_batch + batch refusal -> fallback to per-resource get_metrics
        // - resource_selection fallback on 400 refusal + second_read
        // - unresolved resource warning, metric failure warning, capped split warning
        // - between-listings path (from_known) and forget_metric_reads when all resources without_metrics
        let sub_id = "11111111-2222-3333-4444-555555555555";
        let vm1 = format!("/subscriptions/{sub_id}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1");
        let vm2 = format!("/subscriptions/{sub_id}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm2");
        let vm1_srv = vm1.clone();
        let vm2_srv = vm2.clone();
        let mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let mode_srv = std::sync::Arc::clone(&mode);

        let app = Router::new()
            .route(
                "/azure-login/{*rest}",
                axum_post(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-tok-full", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure-metrics/{*rest}",
                axum_post(move || {
                    let vm1_s = vm1_srv.clone();
                    let vm2_s = vm2_srv.clone();
                    async move {
                        (
                            StatusCode::OK,
                            json!({
                                "values": [
                                    {
                                        "resourceid": vm1_s,
                                        "value": [{
                                            "name": { "value": "Percentage CPU" },
                                            "timeseries": [{
                                                "data": [{
                                                    "timeStamp": "2026-12-18T09:58:00Z",
                                                    "average": 42.5
                                                }]
                                            }]
                                        }]
                                    },
                                    {
                                        "resourceid": vm2_s,
                                        "value": [{
                                            "name": { "value": "Percentage CPU" },
                                            "errorCode": "ResourceNotFound",
                                            "errorMessage": "Resource missing",
                                            "timeseries": []
                                        }]
                                    }
                                ]
                            })
                            .to_string(),
                        )
                    }
                }),
            )
            .route(
                "/azure/{*rest}",
                axum::routing::get(move |Path(rest): Path<String>| {
                    let m = mode_srv.load(std::sync::atomic::Ordering::SeqCst);
                    async move {
                        if rest == "subscriptions" {
                            if m == 1 {
                                return (StatusCode::OK, json!({"value": []}).to_string());
                            }
                            if m == 2 {
                                let many: Vec<Value> = (0..55)
                                    .map(|i| {
                                        json!({
                                            "subscriptionId": format!("00000000-0000-0000-0000-{i:012}"),
                                            "state": "Enabled"
                                        })
                                    })
                                    .collect();
                                return (StatusCode::OK, json!({"value": many}).to_string());
                            }
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [
                                        {"subscriptionId": sub_id, "state": "Enabled"},
                                        {"subscriptionId": "22222222-2222-2222-2222-222222222222", "state": "Enabled"}
                                    ]
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("22222222-2222-2222-2222-222222222222/resources") {
                            return (
                                StatusCode::FORBIDDEN,
                                json!({"error": {"message": "forbidden sub"}}).to_string(),
                            );
                        }
                        if rest.contains("/resources") {
                            if m == 2 {
                                return (StatusCode::OK, json!({"value": []}).to_string());
                            }
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [
                                        {
                                            "id": format!("/subscriptions/{sub_id}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1"),
                                            "name": "vm1",
                                            "type": "Microsoft.Compute/virtualMachines",
                                            "location": "eastus"
                                        },
                                        {
                                            "id": format!("/subscriptions/{sub_id}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm2"),
                                            "name": "vm2",
                                            "type": "Microsoft.Compute/virtualMachines",
                                            "location": "eastus"
                                        }
                                    ]
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("metricDefinitions") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [{
                                        "name": { "value": "Percentage CPU" },
                                        "primaryAggregationType": "Average",
                                        "unit": "Percent",
                                        "metricAvailabilities": [{ "timeGrain": "PT1M" }]
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("/providers/Microsoft.Insights/metrics") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "value": [{
                                        "name": { "value": "Percentage CPU" },
                                        "timeseries": [{
                                            "data": [{
                                                "timeStamp": "2026-12-18T09:58:00Z",
                                                "average": 55.0
                                            }]
                                        }]
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        (StatusCode::OK, json!({"value": []}).to_string())
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "azure".into(),
            config: Map::from_iter([
                ("tenantId".into(), json!("contoso.onmicrosoft.com")),
                (
                    "clientId".into(),
                    json!("22222222-3333-4444-5555-666666666666"),
                ),
            ]),
            secrets: Map::from_iter([("clientSecret".into(), json!("az-secret-full"))]),
        };

        // 1. Full listing + metrics batch read + partial sub warning + unresolved warning
        let budget = ReadBudget::new(200, std::time::Duration::from_secs(10));
        let res = read_subscriptions(AzureReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &Map::new(),
            known: &[],
            service_name: "azure-prod",
            connection_id: "conn-az",
            now,
            budget: &budget,
            added_metrics: &[],
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res.resources.len(), 2);
        assert!(res.points_written >= 1);
        assert!(!res.warnings.is_empty());

        // 2. Between listings (`inventoryAt` recent) with `known` resources + `without_metrics` triggering `forget_metric_reads`
        let known = vec![KnownResource {
            resource_type: "Microsoft.Compute/virtualMachines".into(),
            resource_group: "rg".into(),
            account_id: sub_id.into(),
            region: "eastus".into(),
            provider_resource_id: vm1.clone(),
            name: "vm1".into(),
        }];
        let mut state_without = res.next_state.clone();
        state_without.insert(
            "azureResourcesWithoutMetrics".into(),
            json!([vm1.to_lowercase()]),
        );
        let res_known = read_subscriptions(AzureReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &state_without,
            known: &known,
            service_name: "azure-prod",
            connection_id: "conn-az",
            now: now + chrono::Duration::minutes(5),
            budget: &budget,
            added_metrics: &[],
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res_known.points_written, 0);

        // 3. ArmMetrics validation error paths (bad resource_id, bad split_by, bad GUID, global region, empty/too many resources, budget spent)
        let metrics_ask = MetricsAsk {
            clouds: &clouds,
            settings: &settings,
            us_government: false,
            management: &format!("{base}/azure"),
            token: "az-tok-full",
            secret: "az-secret-full",
            budget: &budget,
            now,
            service_name: "azure-prod",
            connection_id: "conn-az",
            tenant_id: "contoso.onmicrosoft.com",
            is_listing: true,
            added_metrics: &[],
        };
        let api = ArmMetrics { ask: &metrics_ask };
        assert!(!api.can_batch_metrics("global"));
        assert!(api.can_batch_metrics("eastus"));
        assert!(api
            .get_metrics("not-an-arm-id", &group_ok, &[])
            .await
            .is_err());
        let bad_split = CallGroup {
            split_by: Some("1bad-dim".into()),
            ..group_ok.clone()
        };
        assert!(api.get_metrics(&vm1, &bad_split, &[]).await.is_err());
        let place_bad_guid = MetricPlace {
            arm_id: vm1.clone(),
            subscription_id: "not-a-guid".into(),
            region: "eastus".into(),
            resource_type: "Microsoft.Compute/virtualMachines".into(),
        };
        assert!(api
            .get_metrics_batch(&place_bad_guid, std::slice::from_ref(&vm1), &group_ok, &[])
            .await
            .is_err());
        let place_ok = MetricPlace {
            arm_id: vm1.clone(),
            subscription_id: sub_id.into(),
            region: "eastus".into(),
            resource_type: "Microsoft.Compute/virtualMachines".into(),
        };
        assert!(api
            .get_metrics_batch(&place_ok, std::slice::from_ref(&vm1), &bad_split, &[])
            .await
            .is_err());
        let place_global = MetricPlace {
            region: "global".into(),
            ..place_ok.clone()
        };
        assert!(api
            .get_metrics_batch(&place_global, std::slice::from_ref(&vm1), &group_ok, &[])
            .await
            .is_err());
        assert!(api
            .get_metrics_batch(&place_ok, &[], &group_ok, &[])
            .await
            .is_err());
        assert!(api
            .get_metrics_batch(&place_ok, &["bad-id".into()], &group_ok, &[])
            .await
            .is_err());
        // Valid get_metrics with split_by + order_by
        let sel = vec![SelectedMetric {
            name: "Percentage CPU".into(),
            aggregation: "Average".into(),
            grain: "PT1M".into(),
            unit: "Percent".into(),
            supported_aggregations: vec!["Average".into()],
            is_added: false,
            split_by: Some("EntityName".into()),
        }];
        assert!(api.get_metrics(&vm1, &group_ok, &sel).await.is_ok());

        // 4. Empty subscriptions returns Permission error
        mode.store(1, std::sync::atomic::Ordering::SeqCst);
        let empty_err = read_subscriptions(AzureReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &Map::new(),
            known: &[],
            service_name: "azure-prod",
            connection_id: "conn-az",
            now,
            budget: &budget,
            added_metrics: &[],
        })
        .await;
        assert!(empty_err
            .err()
            .is_some_and(|e| e.kind == FailureKind::Permission));

        // 5. >50 subscriptions emits truncation warning
        mode.store(2, std::sync::atomic::Ordering::SeqCst);
        let res_many = read_subscriptions(AzureReadAsk {
            clouds: &clouds,
            settings: &settings,
            state: &Map::new(),
            known: &[],
            service_name: "azure-prod",
            connection_id: "conn-az",
            now,
            budget: &budget,
            added_metrics: &[],
        })
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res_many.accounts.len(), AZURE_MAX_SUBSCRIPTIONS);
        assert!(res_many
            .warnings
            .iter()
            .any(|w| w.contains("55 subscriptions")));

        srv.abort();
        Ok(())
    }

    /// REGRESSION (#21771): Azure SQL databases with spaces ("dw 1") and Application Insights
    /// components with spaces are read by both single and batch metric APIs, and one invalid ID
    /// in a batch is omitted rather than failing the whole batch.
    #[tokio::test]
    async fn metrics_reads_allow_spaces_in_arm_ids_and_skip_invalid_ids_in_batches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let seen_uris: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_batch_ids: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let uris_srv = Arc::clone(&seen_uris);
        let batch_srv = Arc::clone(&seen_batch_ids);

        let app = Router::new().route(
            "/{*rest}",
            any(move |OriginalUri(uri): OriginalUri, body: axum::body::Bytes| {
                let uris = Arc::clone(&uris_srv);
                let batches = Arc::clone(&batch_srv);
                async move {
                    let path_and_query = uri.to_string();
                    uris.lock().push(path_and_query.clone());
                    if path_and_query.contains("/oauth2/v2.0/token") {
                        return (
                            StatusCode::OK,
                            json!({"access_token": "tok-batch", "expires_in": 3600}).to_string(),
                        );
                    }
                    if path_and_query.contains("/metrics:getBatch") {
                        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let ids: Vec<String> = parsed
                            .get("resourceids")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        batches.lock().push(ids.clone());
                        let values: Vec<Value> = ids
                            .iter()
                            .map(|id| {
                                json!({
                                    "resourceid": id,
                                    "value": [{
                                        "name": {"value": "cpu_percent"},
                                        "unit": "Percent",
                                        "timeseries": [{
                                            "data": [{"timeStamp": "2026-12-18T10:00:00Z", "average": 42.0}]
                                        }]
                                    }]
                                })
                            })
                            .collect();
                        return (StatusCode::OK, json!({"values": values}).to_string());
                    }
                    (
                        StatusCode::OK,
                        json!({
                            "value": [{
                                "name": {"value": "cpu_percent"},
                                "unit": "Percent",
                                "timeseries": [{
                                    "data": [{"timeStamp": "2026-12-18T10:00:00Z", "average": 19.5}]
                                }]
                            }]
                        })
                        .to_string(),
                    )
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            crate::cloud_savings::aws::AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "SEC".into(),
                session_token: None,
            },
        )?;
        let sub = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
        let settings = ConnectionSettings {
            project_id: uuid::Uuid::nil(),
            connection_id: uuid::Uuid::nil(),
            provider: "azure".into(),
            config: Map::from_iter([
                (
                    "tenantId".into(),
                    json!("11111111-1111-1111-1111-111111111111"),
                ),
                (
                    "clientId".into(),
                    json!("22222222-2222-2222-2222-222222222222"),
                ),
            ]),
            secrets: Map::from_iter([("clientSecret".into(), json!("sec-val"))]),
        };
        let budget = ReadBudget::new(20, std::time::Duration::from_secs(10));
        let start =
            chrono::DateTime::parse_from_rfc3339("2026-12-18T09:55:00Z")?.with_timezone(&Utc);
        let end = chrono::DateTime::parse_from_rfc3339("2026-12-18T10:05:00Z")?.with_timezone(&Utc);
        let ask = MetricsAsk {
            clouds: &clouds,
            settings: &settings,
            us_government: false,
            management: &base,
            token: "tok-mgmt",
            secret: "sec-val",
            budget: &budget,
            now: end,
            service_name: "azure-test",
            connection_id: "conn-test",
            tenant_id: "11111111-1111-1111-1111-111111111111",
            is_listing: false,
            added_metrics: &[],
        };
        let api = ArmMetrics { ask: &ask };
        let metric = SelectedMetric {
            name: "cpu_percent".into(),
            aggregation: "Average".into(),
            grain: "PT1M".into(),
            unit: "Percent".into(),
            supported_aggregations: vec!["Average".into()],
            is_added: false,
            split_by: None,
        };
        let group = CallGroup {
            group_key: "PT1M".into(),
            grain: "PT1M".into(),
            window: crate::cloud_reads::windows::MetricWindow {
                start,
                end,
                period_seconds: 60,
            },
            metrics: vec![metric.clone()],
            split_by: None,
            top: None,
            order_by: None,
            batches_split: false,
            reports_capped: false,
        };

        let dw_id = format!(
            "/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Sql/servers/srv/databases/dw 1"
        );
        let app_insights_id = format!(
            "/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Insights/components/My App Insights"
        );
        let bad_id = format!(
            "/subscriptions/{sub}/resourceGroups/rg/providers/Microsoft.Sql/servers/srv/databases/bad?x=1"
        );

        // Single metric read accepts spaces and URL-encodes them as %20.
        let single = api
            .get_metrics(&dw_id, &group, std::slice::from_ref(&metric))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(single.series.len(), 1);
        assert!(
            seen_uris
                .lock()
                .iter()
                .any(|u| u.contains("/databases/dw%201/providers/Microsoft.Insights/metrics")),
            "space in ARM ID should be percent-encoded in request URI: {:?}",
            *seen_uris.lock()
        );

        // Batch read keeps both space-named resources and omits only the invalid ID.
        let place = MetricPlace {
            subscription_id: sub.into(),
            region: "eastus".into(),
            resource_type: "Microsoft.Sql/servers/databases".into(),
            arm_id: dw_id.clone(),
        };
        let batch = api
            .get_metrics_batch(
                &place,
                &[dw_id.clone(), app_insights_id.clone(), bad_id.clone()],
                &group,
                std::slice::from_ref(&metric),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(batch.contains_key(&dw_id.to_lowercase()));
        assert!(batch.contains_key(&app_insights_id.to_lowercase()));
        assert!(!batch.contains_key(&bad_id.to_lowercase()));
        assert_eq!(
            seen_batch_ids.lock().as_slice(),
            &[vec![dw_id, app_insights_id]]
        );

        // Batch with ONLY invalid IDs still fails with settings error.
        let all_bad = api
            .get_metrics_batch(&place, &[bad_id], &group, std::slice::from_ref(&metric))
            .await;
        assert!(all_bad.is_err());

        srv.abort();
        Ok(())
    }

    /// Resources that are missing from a whole listing are gone from their subscription.
    #[tokio::test]
    async fn a_listing_whose_next_page_breaks_off_is_not_taken_for_a_whole_one(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (base, clouds) = cloud_that(|base| {
            let first = json!({"value": [{"id": "vm-1"}], "nextLink": format!("{base}/next")});
            let next = || (200, r#"{"value": [{"id": "vm-2"}, {"id"#.to_string(), 40);
            vec![(200, first.to_string(), 0), next(), next(), next()]
        })
        .await?;
        let budget = ReadBudget::new(10, std::time::Duration::from_secs(60));
        let step = "resources request";
        let listed = list_paged(&clouds, "token", "secret", &base, step, 5, &budget).await;
        let why = listed.err().ok_or("it was taken for a whole one")?.message;
        assert!(why.ends_with("the connection broke off"), "{why}");
        Ok(())
    }
}
