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
//! same rows. The resources' key metrics are not read yet: the register says so.

use super::aws_read::{CloudReadResult, DiscoveredResource};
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
pub fn from_arm(resource: &ArmResource, subscription_id: &str) -> Option<MonitoredResource> {
    if !is_read_type(&resource.resource_type) {
        return None;
    }
    monitored_of(
        &resource.id,
        &resource.name,
        &canonical_cloud_resource_type("azure", &resource.resource_type),
        &resource_group_of(&resource.id),
        &resource.location,
        subscription_id,
    )
}

/// A held resource as read between listings (`fromKnown`).
fn from_known(known: &KnownResource) -> Option<MonitoredResource> {
    monitored_of(
        &known.provider_resource_id,
        &known.name,
        &known.resource_type,
        &known.resource_group,
        &known.region,
        &known.account_id,
    )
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
        now,
        budget,
    } = ask;
    let mut next_state = state.clone();
    let mut warnings = Vec::new();
    let mut found: HashMap<String, MonitoredResource> = HashMap::new();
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
        let us_government = settings.config_text("cloud").eq_ignore_ascii_case("usgov");
        let token = sign_in(clouds, settings, us_government).await?;
        let management = clouds.endpoints.azure_management(us_government);
        let secret = settings.secret_text("clientSecret");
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
                        if let Some(monitored) = from_arm(resource, subscription_id) {
                            found.insert(monitored.identifier(), monitored);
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
            if let Some(monitored) = from_known(resource) {
                found.insert(monitored.identifier(), monitored);
            }
        }
    }
    next_state.insert(
        "accounts".to_string(),
        Value::Array(accounts.iter().cloned().map(Value::from).collect()),
    );
    let spent = budget.is_spent();
    if spent {
        warnings.push("This read stopped at its limit and carries on within a minute.".to_string());
    }
    let reported: HashSet<String> = HashSet::new();
    Ok(CloudReadResult {
        accounts,
        resources: found
            .into_values()
            .map(|resource| DiscoveredResource {
                resource,
                display_name: None,
            })
            .collect(),
        completely_listed_accounts: if spent {
            Vec::new()
        } else {
            completely_listed_accounts
        },
        payloads: Vec::new(),
        points_written: 0,
        reported,
        request_count: budget.used(),
        warnings,
        complete: !spent,
        next_state,
    })
}
