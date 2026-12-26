//! One AWS account's inventory (Node's `Aws/AwsInventory.ts`, `AwsCloudControl.ts` and
//! `AwsCloudConnector.readInventory`): every resource of the catalog's types
//! ([`super::aws_inventory_catalog`]) in the Regions the account uses, listed through Cloud
//! Control.
//!
//! - Regional types are listed in each Region; global ones (CloudFront) once, in the partition's
//!   home Region, where their metrics are too.
//! - A type listed inside another (an ECS service inside its cluster) is listed in each parent
//!   the Region has, up to [`MAX_PARENTS_PER_REGION`].
//! - Load balancers learn what they send to from the Region's target groups, and what they pass
//!   on for Security Events: their target groups' client IP preservation, the interfaces they
//!   reach their targets from and their subnets' ranges.
//! - A type its service lists itself ([`super::aws_service_listings`]) is listed by it: classic
//!   load balancers, EKS clusters, WAF web ACLs and the rest.
//! - A Region the account has not opted in to answers as an unknown credential: it is skipped
//!   with a warning, as the metrics skip it - only the home Region speaks for the credential.
//!
//! A type is "listed in full" in a Region only when that Region (and every parent in it)
//! answered to its last page: only then may a resource of that type and Region the connection
//! holds, and the listing lacks, be taken for gone. A type the role may not list is reported
//! once, with what to do, and the rest of the inventory goes on.

use super::aws_inventory_catalog::{
    add_load_balancer_edges, add_load_balancer_interface_facts, add_nat_gateway_addresses,
    add_pass_on_load_balancer_facts, build_item, is_plumbing, partition_of, AwsContext, AwsType,
    ListedResource, AWS_INVENTORY_TYPES, CLASSIC_LOAD_BALANCER, ELASTIC_IP, ELBV2_LOAD_BALANCER,
    NAT_GATEWAY, SUBNET, TARGET_GROUP,
};
use super::aws_read::{configured_regions, settings_for_account};
use super::aws_service_listings::{
    add_target_group_attributes, list_load_balancer_interfaces, list_nat_gateway_public_ips,
    list_with, InterfaceListing,
};
use super::inventory::{CompleteListing, InventoryAccount, InventoryItem, InventoryResult};
use crate::cloud_costs::aws::{
    is_organization, organization_accounts, send_json, sts_region, JsonCall,
};
use crate::cloud_costs::records::{order_least_recently_read, ReadBudget, ReadError};
use crate::cloud_savings::aws::{caller_identity, read_query, sign_in, AwsKeys};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use ou_telemetry::pipelines::trim_js;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};

/// Regions listed at once (`REGION_CONCURRENCY`); each lists its types one after another.
const REGION_CONCURRENCY: usize = 4;
/// Parents a child type is listed in, per Region, at most (`AWS_INVENTORY_MAX_PARENTS_PER_REGION`).
pub const MAX_PARENTS_PER_REGION: usize = 30;
/// Resources of one Cloud Control page (`PAGE_SIZE`), and pages of one type in one Region at
/// most (`AWS_CLOUD_CONTROL_MAX_PAGES`): 2,000 resources.
const CLOUD_CONTROL_PAGE_SIZE: u64 = 100;
pub const CLOUD_CONTROL_MAX_PAGES: usize = 20;
/// The most warnings an organization's inventory keeps.
const ORGANIZATION_MAX_WARNINGS: usize = 50;
/// Answers that mean "this type has nothing to list here", not a failure.
const NOTHING_TO_LIST_CODES: [&str; 2] = ["UnsupportedActionException", "TypeNotFoundException"];

/// What one Region's listing found (`RegionOutcome`).
#[derive(Debug, Default)]
struct RegionOutcome {
    items: Vec<InventoryItem>,
    /// Types this Region listed to their last page.
    listed_types: Vec<String>,
    refused_types: Vec<String>,
    failed_types: Vec<(String, String)>,
    /// Types it got no answer for, those it says nothing of included.
    types_not_listed: Vec<String>,
    budget_spent: bool,
}

/// One Cloud Control listing (`AwsCloudControlListing`).
#[derive(Debug, Default)]
struct Listing {
    resources: Vec<ListedResource>,
    complete: bool,
}

/// A JSON document in a string, as Cloud Control writes Properties: `{}` when it is not one
/// (`parseCloudControlProperties`).
pub fn parse_properties(value: Option<&Value>) -> Value {
    value
        .and_then(Value::as_str)
        .filter(|text| trim_js(text).starts_with('{'))
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// The code an AWS error answer names (`awsErrorCodeOf`).
fn error_code(body: &str) -> String {
    let text = body.trim();
    if text.starts_with('{') {
        let code = serde_json::from_str::<Value>(text).ok().and_then(|parsed| {
            parsed
                .get("__type")
                .or_else(|| parsed.get("code"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        return code
            .map(|code| code.rsplit('#').next().unwrap_or_default().to_string())
            .unwrap_or_default();
    }
    text.split("<Code>")
        .nth(1)
        .and_then(|rest| rest.split("</Code>").next())
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Every resource of a type in a Region, page by page (`listCloudControlResources`).
async fn list_cloud_control(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    type_name: &str,
    model: Option<&Value>,
    budget: &ReadBudget,
) -> Result<Listing, ReadError> {
    let step = format!("{type_name} listing in {region}");
    let mut listing = Listing::default();
    let mut token = String::new();
    for _ in 0..CLOUD_CONTROL_MAX_PAGES {
        let mut payload = json!({ "TypeName": type_name, "MaxResults": CLOUD_CONTROL_PAGE_SIZE });
        if let Some(model) = model {
            payload["ResourceModel"] = Value::from(model.to_string());
        }
        if !token.is_empty() {
            payload["NextToken"] = Value::from(token.as_str());
        }
        let call = JsonCall {
            service: "cloudcontrolapi",
            region,
            target: "CloudApiService.ListResources",
            step: &step,
            json_version: "1.0",
            provider_title: "AWS Cloud Control",
        };
        let answer = send_json(clouds, keys, call, &payload, budget).await?;
        for description in answer
            .get("ResourceDescriptions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let identifier = description
                .get("Identifier")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if !identifier.is_empty() {
                listing.resources.push(ListedResource {
                    identifier,
                    properties: parse_properties(description.get("Properties")),
                });
            }
        }
        let next = answer
            .get("NextToken")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if next.is_empty() || next == token {
            listing.complete = true;
            return Ok(listing);
        }
        token = next;
    }
    Ok(listing)
}

/// A refusal to list: one AWS calls a missing permission, or one Cloud Control passes on in the
/// service's own words (`isRefused`).
fn is_refused(error: &CloudError) -> bool {
    if error.kind == FailureKind::Permission {
        return true;
    }
    let body = error.body.to_lowercase();
    body.contains("not authorized")
        || body.contains("accessdenied")
        || body.contains("unauthorizedoperation")
}

fn is_nothing_to_list(error: &CloudError) -> bool {
    NOTHING_TO_LIST_CODES.contains(&error_code(&error.body).as_str())
}

/// The types listed in a Region (`typesFor`): a type bound to a Region of another partition is
/// none; a global one is the home Region's.
fn types_for(region: &str, home_region: &str) -> Vec<&'static AwsType> {
    AWS_INVENTORY_TYPES
        .iter()
        .filter(|candidate| {
            if candidate.metrics_region.is_some_and(|metrics_region| {
                partition_of(metrics_region) != partition_of(home_region)
            }) {
                return false;
            }
            !candidate.is_global || region == home_region
        })
        .collect()
}

/// What one Region lists (`listRegion`). Only a refused credential is the error.
async fn list_region(
    clouds: &Clouds,
    keys: &AwsKeys,
    account_id: &str,
    region: &str,
    home_region: &str,
    budget: &ReadBudget,
) -> Result<RegionOutcome, CloudError> {
    let context = AwsContext {
        account_id: account_id.to_string(),
        region: region.to_string(),
    };
    let mut outcome = RegionOutcome::default();
    let mut listed_by_type: HashMap<&'static str, Vec<ListedResource>> = HashMap::new();
    let mut item_sources: Vec<(&'static str, usize)> = Vec::new();
    for candidate in types_for(region, home_region) {
        if outcome.budget_spent {
            break;
        }
        let listed: Result<(Vec<ListedResource>, bool), ReadError> = match candidate.parent {
            Some((parent_type, model_of)) => {
                let parents = listed_by_type.get(parent_type).cloned().unwrap_or_default();
                // A parent type not listed in full leaves its children unknown.
                let mut complete = outcome
                    .listed_types
                    .iter()
                    .any(|listed| listed == parent_type)
                    && parents.len() <= MAX_PARENTS_PER_REGION;
                let mut resources = Vec::new();
                let mut failure = None;
                for parent in parents.iter().take(MAX_PARENTS_PER_REGION) {
                    let Some(model) = model_of(parent) else {
                        complete = false;
                        continue;
                    };
                    match list_cloud_control(
                        clouds,
                        keys,
                        region,
                        candidate.type_name,
                        Some(&model),
                        budget,
                    )
                    .await
                    {
                        Ok(listing) => {
                            resources.extend(listing.resources);
                            complete = complete && listing.complete;
                        }
                        Err(error) => {
                            failure = Some(error);
                            break;
                        }
                    }
                }
                match failure {
                    Some(error) => Err(error),
                    None => Ok((resources, complete)),
                }
            }
            // A type its service lists itself, else Cloud Control.
            None => match candidate.lister {
                Some(lister) => list_with(lister, clouds, keys, region, budget)
                    .await
                    .map(|listing| (listing.resources, listing.complete)),
                None => list_cloud_control(clouds, keys, region, candidate.type_name, None, budget)
                    .await
                    .map(|listing| (listing.resources, listing.complete)),
            },
        };
        match listed {
            Ok((resources, complete)) => {
                if complete {
                    outcome.listed_types.push(candidate.type_name.to_string());
                } else if candidate.parent.is_some_and(|(parent_type, _)| {
                    let not_listed = &outcome.types_not_listed;
                    not_listed.iter().any(|name| name == parent_type)
                }) {
                    // Nobody said which parents there are.
                    let child = candidate.type_name.to_string();
                    outcome.types_not_listed.push(child);
                }
                let item_context = match candidate.metrics_region {
                    Some(metrics_region) => AwsContext {
                        region: metrics_region.to_string(),
                        ..context.clone()
                    },
                    None => context.clone(),
                };
                for (index, resource) in resources.iter().enumerate() {
                    if let Some(item) = build_item(candidate, resource, &item_context) {
                        outcome.items.push(item);
                        item_sources.push((candidate.type_name, index));
                    }
                }
                listed_by_type.insert(candidate.type_name, resources);
            }
            Err(ReadError::BudgetSpent) => {
                outcome.budget_spent = true;
                break;
            }
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                return Err(error)
            }
            Err(ReadError::Cloud(error)) if is_nothing_to_list(&error) => {
                listed_by_type.insert(candidate.type_name, Vec::new());
                outcome.listed_types.push(candidate.type_name.to_string());
            }
            Err(ReadError::Cloud(error)) if is_refused(&error) => {
                // A role set up before the type was listed: no warning, nothing archived.
                if !candidate.quiet_when_refused {
                    outcome.refused_types.push(candidate.type_name.to_string());
                }
                let refused = candidate.type_name.to_string();
                outcome.types_not_listed.push(refused);
            }
            Err(ReadError::Cloud(error)) => {
                let failed = candidate.type_name.to_string();
                outcome.failed_types.push((failed.clone(), error.message));
                outcome.types_not_listed.push(failed);
            }
        }
    }

    // Whether each Network Load Balancer's target groups keep the client's address: Cloud
    // Control lists none of their attributes. A read the budget stops leaves the rest without.
    if !outcome.budget_spent {
        if let Some(groups) = listed_by_type
            .get_mut(TARGET_GROUP)
            .filter(|groups| !groups.is_empty())
        {
            add_target_group_attributes(clouds, keys, region, groups, budget).await?;
        }
    }
    let has = |types: &[&str]| {
        outcome
            .items
            .iter()
            .any(|item| types.contains(&item.resource.resource_type.as_str()))
    };
    // The interfaces the Region's load balancers reach their targets from: one listing for the
    // Region, only where it has a load balancer.
    let interfaces = if has(&[ELBV2_LOAD_BALANCER, CLASSIC_LOAD_BALANCER]) && !outcome.budget_spent
    {
        list_load_balancer_interfaces(clouds, keys, region, budget).await?
    } else {
        InterfaceListing::default()
    };
    // A NAT gateway's public addresses from DescribeNatGateways, when Elastic IPs could not be
    // listed (a role set up before they were).
    let public_ips = if has(&[NAT_GATEWAY])
        && !outcome
            .listed_types
            .iter()
            .any(|listed| listed == ELASTIC_IP)
        && !outcome.budget_spent
    {
        Some(list_nat_gateway_public_ips(clouds, keys, region, budget).await?)
    } else {
        None
    };

    // What the load balancers send to and pass on, and the NAT gateways' addresses, read across
    // the types.
    let sources: Vec<Option<&ListedResource>> = item_sources
        .iter()
        .map(|(type_name, index)| {
            listed_by_type
                .get(type_name)
                .and_then(|listed| listed.get(*index))
        })
        .collect();
    let empty = Vec::new();
    let target_groups = listed_by_type.get(TARGET_GROUP).unwrap_or(&empty);
    let elastic_ips = listed_by_type.get(ELASTIC_IP).unwrap_or(&empty);
    let subnets = listed_by_type.get(SUBNET).unwrap_or(&empty);
    let mut items = std::mem::take(&mut outcome.items);
    add_load_balancer_interface_facts(&mut items, &sources, &interfaces);
    add_load_balancer_edges(&mut items, &sources, target_groups, &context);
    add_nat_gateway_addresses(&mut items, &sources, elastic_ips, public_ips.as_ref());
    add_pass_on_load_balancer_facts(
        &mut items,
        &sources,
        target_groups,
        outcome
            .listed_types
            .iter()
            .any(|listed| listed == TARGET_GROUP),
        subnets,
    );
    outcome.items = items;
    Ok(outcome)
}

/// What an account's listing found (`AwsInventoryOutcome`).
#[derive(Debug, Default)]
pub struct AwsInventoryOutcome {
    pub items: Vec<InventoryItem>,
    /// Per Region read, the types it listed to their last page (no plumbing).
    pub completely_listed: Vec<(String, Vec<String>)>,
    /// The types a Region gave no answer for.
    pub types_not_listed: BTreeSet<String>,
    pub warnings: Vec<String>,
    pub complete: bool,
}

/// Every resource of the account in the Regions given and the partition's home Region
/// (`readAwsInventory`). A refused credential in the home Region is the error.
pub async fn read_account_regions(
    clouds: &Clouds,
    keys: &AwsKeys,
    account_id: &str,
    regions: &[String],
    home_region: &str,
    budget: &ReadBudget,
) -> Result<AwsInventoryOutcome, CloudError> {
    let home_region = trim_js(home_region).to_lowercase();
    let mut unique: Vec<String> = Vec::new();
    for region in regions.iter().chain(std::iter::once(&home_region)) {
        let region = trim_js(region).to_lowercase();
        if !region.is_empty() && !unique.contains(&region) {
            unique.push(region);
        }
    }
    let settled: Vec<Result<RegionOutcome, CloudError>> = stream::iter(
        unique
            .iter()
            .map(|region| list_region(clouds, keys, account_id, region, &home_region, budget))
            .collect::<Vec<_>>(),
    )
    .buffered(REGION_CONCURRENCY)
    .collect()
    .await;

    let mut outcome = AwsInventoryOutcome {
        complete: true,
        ..AwsInventoryOutcome::default()
    };
    let mut refused: BTreeSet<String> = BTreeSet::new();
    let mut not_enabled: Vec<String> = Vec::new();
    for (region, result) in unique.iter().zip(settled) {
        let region_outcome = match result {
            Ok(region_outcome) => region_outcome,
            Err(error) if error.kind == FailureKind::Authentication => {
                // The home Region is open to every account: refused there is refused.
                if *region == home_region {
                    return Err(error);
                }
                not_enabled.push(region.clone());
                continue;
            }
            Err(error) => {
                outcome.warnings.push(format!(
                    "Could not list the resources in {region}: {}",
                    error.message
                ));
                outcome.complete = false;
                continue;
            }
        };
        outcome.items.extend(region_outcome.items);
        refused.extend(region_outcome.refused_types);
        outcome
            .types_not_listed
            .extend(region_outcome.types_not_listed);
        for (type_name, message) in region_outcome.failed_types {
            outcome
                .warnings
                .push(format!("Could not list {type_name} in {region}: {message}"));
        }
        if region_outcome.budget_spent {
            outcome.complete = false;
        }
        let listed_here: Vec<String> = region_outcome
            .listed_types
            .into_iter()
            .filter(|type_name| !is_plumbing(type_name))
            .collect();
        if !listed_here.is_empty() {
            outcome
                .completely_listed
                .push((region.clone(), listed_here));
        }
    }
    if !not_enabled.is_empty() {
        outcome.warnings.push(format!(
            "Could not list the resources in {}: the Region is not enabled for the account.",
            not_enabled.join(", ")
        ));
    }
    if !refused.is_empty() {
        outcome.warnings.push(format!(
            "The role may not list {}. Run the setup command again to allow it.",
            refused.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(outcome)
}

/// IAM's one global endpoint per partition, and the Region it is signed for (`getIamEndpoint`).
fn iam_region(partition: &str) -> &'static str {
    match partition {
        "aws-us-gov" => "us-gov-west-1",
        "aws-cn" => "cn-north-1",
        _ => "us-east-1",
    }
}

/// The account's alias, or "" when it has none or the role may not read it
/// (`getAwsAccountAlias`, `iam:ListAccountAliases`).
async fn account_alias(
    clouds: &Clouds,
    keys: &AwsKeys,
    home_region: &str,
    budget: &ReadBudget,
) -> Result<String, ReadError> {
    let region = iam_region(partition_of(home_region));
    match read_query(
        clouds,
        keys,
        &clouds.endpoints.aws_iam(region),
        "iam",
        region,
        "account alias request",
        &[
            ("Action", "ListAccountAliases".to_string()),
            ("Version", "2010-05-08".to_string()),
        ],
        budget,
    )
    .await
    {
        Ok(text) => Ok(text
            .split("<member>")
            .nth(1)
            .and_then(|rest| rest.split("</member>").next())
            .unwrap_or_default()
            .trim()
            .to_string()),
        Err(ReadError::BudgetSpent) => Err(ReadError::BudgetSpent),
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
            Err(ReadError::Cloud(error))
        }
        Err(_) => Ok(String::new()),
    }
}

/// Where an account's read state keeps the Regions its connection holds resources in.
pub(super) const HELD_REGIONS: &str = "heldRegions";

/// The Regions the account uses, from its read state: the ones its metrics were found in, then
/// the others its connection holds resources in. Where machines are stopped nothing reports, and
/// they are there all the same.
pub(super) fn active_regions(state: &Map<String, Value>) -> Vec<String> {
    let texts = |key: &str| {
        let list = state.get(key).and_then(Value::as_array);
        list.into_iter().flatten().filter_map(Value::as_str)
    };
    let reporting = texts("activePairs").filter_map(|pair| pair.split_once('|'));
    let mut regions: Vec<String> = Vec::new();
    for region in reporting
        .map(|(region, _)| region)
        .chain(texts(HELD_REGIONS))
    {
        if !region.is_empty() && !regions.iter().any(|known| known == region) {
            regions.push(region.to_string());
        }
    }
    regions
}

/// One account's inventory (`readAccountInventory`): the Regions the connection names - or the
/// ones the account uses ([`active_regions`]) - and the account's alias as its name.
async fn read_account_inventory(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    budget: &ReadBudget,
) -> Result<InventoryResult, CloudError> {
    let home_region = sts_region(settings);
    let call = sign_in(clouds, settings, home_region, "").await?;
    let keys = call.keys();
    let mut account_id = state
        .get("accounts")
        .and_then(Value::as_array)
        .and_then(|accounts| accounts.first())
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if account_id.is_empty() {
        account_id = caller_identity(clouds, keys, home_region).await?.account;
    }
    let configured = configured_regions(settings);
    let regions = if configured.is_empty() {
        active_regions(state)
    } else {
        configured
    };
    let outcome =
        read_account_regions(clouds, keys, &account_id, &regions, home_region, budget).await?;
    let alias = if budget.is_spent() {
        String::new()
    } else {
        match account_alias(clouds, keys, home_region, budget).await {
            Ok(alias) => alias,
            Err(ReadError::BudgetSpent) => String::new(),
            Err(ReadError::Cloud(error)) => return Err(error),
        }
    };
    let complete = outcome.complete && !budget.is_spent();
    Ok(InventoryResult {
        accounts: vec![InventoryAccount {
            account_id: account_id.clone(),
            name: (!alias.is_empty()).then_some(alias),
            complete,
            types_not_listed: outcome.types_not_listed.into_iter().collect(),
        }],
        items: outcome.items,
        // Per Region: a Region the listing did not read keeps what it holds.
        completely_listed: outcome
            .completely_listed
            .into_iter()
            .map(|(region, resource_types)| CompleteListing {
                account_id: account_id.clone(),
                resource_types,
                regions: Some(vec![region]),
            })
            .collect(),
        warnings: outcome.warnings,
        complete,
    })
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn inventory_read_at(state: &Map<String, Value>, account_id: &str) -> Option<DateTime<Utc>> {
    state
        .get("accountStates")
        .and_then(|states| states.get(account_id))
        .and_then(|account| account.get("inventoryReadAt"))
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// The account's inventory (`AwsCloudConnector.readInventory`); for an organization, each account
/// the last read reached, with the name Organizations gives it, through its own role - the
/// account listed least recently first, so a listing that stops at its limit lists the others
/// next time.
pub async fn read_inventory(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<InventoryResult, CloudError> {
    if !is_organization(settings) {
        let own = state.clone();
        return read_account_inventory(clouds, settings, &own, budget).await;
    }
    let mut result = InventoryResult {
        complete: true,
        ..InventoryResult::default()
    };
    let accounts = order_least_recently_read(organization_accounts(state), |(id, _)| {
        inventory_read_at(state, id)
    });
    for (id, name) in accounts {
        if budget.is_spent() {
            result.complete = false;
            break;
        }
        let account_state: Map<String, Value> = state
            .get("accountStates")
            .and_then(|states| states.get(&id))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| {
                let mut fresh = Map::new();
                fresh.insert("accounts".to_string(), json!([id]));
                fresh
            });
        // Tried, whatever comes of it: the others go first next time.
        let mut tried = account_state.clone();
        tried.insert("inventoryReadAt".to_string(), Value::from(iso(now)));
        set_account_state(state, &id, tried);
        let shown = if name.is_empty() {
            id.clone()
        } else {
            name.clone()
        };
        let member = settings_for_account(settings, &id);
        match read_account_inventory(clouds, &member, &account_state, budget).await {
            Ok(listed) => {
                result
                    .accounts
                    .extend(listed.accounts.into_iter().map(|account| {
                        InventoryAccount {
                            name: Some(name.clone())
                                .filter(|name| !name.is_empty())
                                .or(account.name),
                            ..account
                        }
                    }));
                result.items.extend(listed.items);
                result.completely_listed.extend(listed.completely_listed);
                result.warnings.extend(
                    listed
                        .warnings
                        .iter()
                        .map(|warning| format!("{shown}: {warning}")),
                );
                result.complete = result.complete && listed.complete;
            }
            Err(_) if budget.is_spent() => {
                // Not listed after all: it stays first in line.
                set_account_state(state, &id, account_state);
                result.complete = false;
                break;
            }
            Err(error) => {
                result.accounts.push(InventoryAccount {
                    account_id: id.clone(),
                    name: Some(name.clone()).filter(|name| !name.is_empty()),
                    ..InventoryAccount::default()
                });
                if !matches!(
                    error.kind,
                    FailureKind::Authentication | FailureKind::Permission
                ) {
                    result.warnings.push(format!(
                        "Could not list the resources of {shown}: {}",
                        error.message
                    ));
                }
            }
        }
    }
    result.warnings.truncate(ORGANIZATION_MAX_WARNINGS);
    Ok(result)
}

fn set_account_state(
    state: &mut Map<String, Value>,
    account_id: &str,
    account_state: Map<String, Value>,
) {
    let states = state.entry("accountStates").or_insert_with(|| json!({}));
    if !states.is_object() {
        *states = json!({});
    }
    if let Some(states) = states.as_object_mut() {
        states.insert(account_id.to_string(), Value::Object(account_state));
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn coverage_push_aws_inventory_pure_helpers() {
        assert_eq!(parse_properties(None), json!({}));
        assert_eq!(parse_properties(Some(&json!("[1,2]"))), json!({}));
        assert_eq!(parse_properties(Some(&json!("{\"k\":1}"))), json!({"k": 1}));

        assert_eq!(
            error_code(r#"{"__type":"com.amazon#TypeNotFoundException"}"#),
            "TypeNotFoundException"
        );
        assert_eq!(
            error_code(r#"{"code":"UnsupportedActionException"}"#),
            "UnsupportedActionException"
        );
        assert_eq!(
            error_code("<Error><Code>AccessDenied</Code></Error>"),
            "AccessDenied"
        );
        assert_eq!(error_code("plain text"), "");

        assert!(is_refused(&CloudError::from_status(
            "m",
            403,
            String::new()
        )));
        assert!(is_refused(&CloudError::from_status(
            "m",
            400,
            "User is not authorized".into()
        )));
        assert!(!is_refused(&CloudError::from_status(
            "m",
            500,
            "oops".into()
        )));
        assert!(is_nothing_to_list(&CloudError::from_status(
            "m",
            400,
            r#"{"__type":"UnsupportedActionException"}"#.into()
        )));

        assert_eq!(iam_region("aws-us-gov"), "us-gov-west-1");
        assert_eq!(iam_region("aws-cn"), "cn-north-1");
        assert_eq!(iam_region("aws"), "us-east-1");

        assert!(!types_for("us-gov-west-1", "us-gov-west-1").is_empty());

        let mut st = Map::new();
        st.insert(
            "activePairs".to_string(),
            json!(["us-east-1|EC2", "us-east-1|RDS", "eu-west-1|EC2", "|bad"]),
        );
        assert_eq!(active_regions(&st), vec!["us-east-1", "eu-west-1"]);
        // And where the connection holds resources that report nothing.
        st.insert(
            HELD_REGIONS.to_string(),
            json!(["ap-south-1", "eu-west-1", ""]),
        );
        assert_eq!(
            active_regions(&st),
            vec!["us-east-1", "eu-west-1", "ap-south-1"]
        );

        // set_account_state repairs non-object accountStates
        st.insert("accountStates".to_string(), json!("corrupt"));
        set_account_state(&mut st, "123", Map::new());
        assert!(st["accountStates"].is_object());
    }

    #[tokio::test]
    async fn coverage_push_aws_inventory_local_server() -> TestResult {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);

        let app = Router::new().fallback(any(
            move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
                let calls = Arc::clone(&calls_ref);
                async move {
                    let _ = calls.fetch_add(1, Ordering::Relaxed);
                    let path = uri.path().to_string();
                    let body_str = String::from_utf8_lossy(&body).to_string();
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();

                    // STS AssumeRole & GetCallerIdentity
                    if path.contains("/aws/sts/") {
                        if body_str.contains("Action=AssumeRole") {
                            let expected_ext = crate::cloud_savings::aws::external_id_for_project(
                                &uuid::Uuid::nil().to_string(),
                            );
                            if !body_str.contains(&expected_ext) {
                                return (
                                    StatusCode::FORBIDDEN,
                                    "<Error><Code>AccessDenied</Code><Message>ExternalId required</Message></Error>".to_string(),
                                );
                            }
                            if body_str.contains("999999999999") {
                                return (StatusCode::SERVICE_UNAVAILABLE, "transient".to_string());
                            }
                            return (
                                StatusCode::OK,
                                "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIA1</AccessKeyId><SecretAccessKey>SEC1</SecretAccessKey><SessionToken>TOK1</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
                            );
                        }
                        return (
                            StatusCode::OK,
                            "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws:iam::123456789012:root</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
                        );
                    }
                    // IAM ListAccountAliases
                    if path.contains("/aws/iam/") {
                        return (
                            StatusCode::OK,
                            "<ListAccountAliasesResponse><ListAccountAliasesResult><AccountAliases><member>prod-alias</member></AccountAliases></ListAccountAliasesResult></ListAccountAliasesResponse>".to_string(),
                        );
                    }
                    // CloudControl ListResources
                    if path.contains("/aws/cloudcontrolapi/") && target == "CloudApiService.ListResources" {
                        if path.contains("/eu-south-2/") {
                            return (StatusCode::UNAUTHORIZED, r#"{"__type":"UnrecognizedClientException"}"#.to_string());
                        }
                        let parsed: Value = serde_json::from_str(&body_str).unwrap_or_default();
                        let tname = parsed["TypeName"].as_str().unwrap_or_default();
                        if tname == "AWS::ECS::Cluster" {
                            return (
                                StatusCode::OK,
                                json!({
                                    "ResourceDescriptions": [
                                        {"Identifier": "arn:aws:ecs:us-east-1:123456789012:cluster/c1", "Properties": "{\"ClusterName\":\"c1\",\"ClusterArn\":\"arn:aws:ecs:us-east-1:123456789012:cluster/c1\"}"}
                                    ]
                                }).to_string(),
                            );
                        }
                        if tname == "AWS::ECS::Service" {
                            return (StatusCode::OK, json!({"ResourceDescriptions": []}).to_string());
                        }
                        if tname == "AWS::EC2::NatGateway" {
                            return (
                                StatusCode::OK,
                                json!({
                                    "ResourceDescriptions": [
                                        {"Identifier": "nat-1", "Properties": "{\"NatGatewayId\":\"nat-1\"}"}
                                    ]
                                }).to_string(),
                            );
                        }
                        if tname == "AWS::EC2::EIP" {
                            return (StatusCode::FORBIDDEN, r#"{"__type":"AccessDeniedException"}"#.to_string());
                        }
                        if tname == "AWS::RDS::DBCluster" {
                            return (StatusCode::BAD_REQUEST, r#"{"__type":"UnsupportedActionException"}"#.to_string());
                        }
                        if tname == "AWS::Lambda::Function" {
                            return (StatusCode::INTERNAL_SERVER_ERROR, r#"{"message":"boom"}"#.to_string());
                        }
                        return (StatusCode::OK, json!({"ResourceDescriptions": []}).to_string());
                    }
                    // Other service listings (ELB, EC2, EKS, etc.) -> empty XML/JSON
                    if path.contains("/aws/ec2/") && body_str.contains("DescribeNatGateways") {
                        return (
                            StatusCode::OK,
                            "<DescribeNatGatewaysResponse><natGatewaySet><item><natGatewayId>nat-1</natGatewayId><natGatewayAddressSet><item><publicIp>1.2.3.4</publicIp></item></natGatewayAddressSet></item></natGatewaySet></DescribeNatGatewaysResponse>".to_string(),
                        );
                    }
                    (StatusCode::OK, "{}".to_string())
                }
            },
        ));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://{addr}");
        let keys = AwsKeys {
            access_key_id: "AKIA1".to_string(),
            secret_access_key: "SECRET1".to_string(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys)?;

        // 1. Single account read_inventory with home region + non-opted-in region + caller_identity fallback
        let make_settings = |cfg: Value| ConnectionSettings {
            project_id: uuid::Uuid::nil(),
            connection_id: uuid::Uuid::new_v4(),
            provider: "aws".to_string(),
            config: cfg.as_object().cloned().unwrap_or_default(),
            secrets: Map::new(),
        };
        let settings_single = make_settings(json!({
            "regions": "us-east-1, eu-south-2",
            "roleArn": "arn:aws:iam::123456789012:role/ou"
        }));
        let mut state_single = Map::new();
        let budget = ReadBudget::new(2000, std::time::Duration::from_secs(60));
        let res_single = read_inventory(
            &clouds,
            &settings_single,
            &mut state_single,
            Utc::now(),
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res_single.accounts.len(), 1);
        assert_eq!(res_single.accounts[0].name.as_deref(), Some("prod-alias"));
        assert!(!res_single.warnings.is_empty());

        // 2. Organization read_inventory with two accounts (one succeeds, one fails transient)
        let settings_org = make_settings(json!({
            "readScope": "organization",
            "memberRoleName": "ou-member",
            "regions": "us-east-1",
            "roleArn": "arn:aws:iam::123456789012:role/ou"
        }));
        let mut state_org = Map::new();
        state_org.insert(
            "organizationAccounts".to_string(),
            json!([
                {"id": "123456789012", "name": "Prod"},
                {"id": "999999999999", "name": "Broken"}
            ]),
        );
        let budget_org = ReadBudget::new(2000, std::time::Duration::from_secs(60));
        let res_org = read_inventory(
            &clouds,
            &settings_org,
            &mut state_org,
            Utc::now(),
            &budget_org,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(res_org.accounts.len(), 2);
        assert!(!res_org.warnings.is_empty());

        // 3. Budget exhausted early stops organization loop cleanly
        let zero_budget = ReadBudget::new(0, std::time::Duration::from_secs(60));
        let res_spent = read_inventory(
            &clouds,
            &settings_org,
            &mut state_org,
            Utc::now(),
            &zero_budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!res_spent.complete);

        server.abort();
        Ok(())
    }
}
