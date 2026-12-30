//! The ways to spend less Google Cloud recommends (`GcpCloudConnector.readSavings`): each
//! project's active cost recommendations from the Recommender - machine types, idle machines,
//! disks, addresses and images - asked in the zones and Regions the project's machines are in
//! (`GcpCosts.ts`: `listRecommendations`, `GCP_COST_RECOMMENDERS`, `readGcpRecommendation`).
//!
//! A project whose recommendations could not all be read keeps what it has, and says why. Then
//! what committed use discounts cover, from the billing export ([`super::commitments`]). A
//! refused service account fails the read.

use super::commitment_inventory::read_gcp_commitment_inventory_live;
use super::commitments::{
    build_gcp_commitment_query, commitment_window, each_project, summarize_gcp_commitment_rows,
    summary, GcpCommitmentRow, AWS_COMMITMENTS_BUDGET_SPENT,
};
use super::gcp::{
    describe_cost_failure, encode, is_valid_billing_export_table, read_key, request,
    resolve_projects, run_query, sign_in, Key, BILLING_EXPORT_TABLE_FIELD_KEY,
};
use super::records::{
    AccountOutcome, CostState, ReadBudget, ReadError, Window, CLOUD_COST_DEFAULT_CURRENCY,
};
use super::savings::{
    array, object, text, SavingKind, SavingRecord, SavingsRead, SAVINGS_SOURCE_GCP,
};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Utc};
use ou_model_hooks::js;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// Where a recommender answers (`GcpRecommenderPlace.level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// A zone of the project's machines.
    Zone,
    /// Their Region.
    Region,
    /// The whole project.
    Global,
}

/// The recommenders read, and where each answers (`GCP_COST_RECOMMENDERS`).
pub const GCP_COST_RECOMMENDERS: [(&str, Level); 5] = [
    (
        "google.compute.instance.MachineTypeRecommender",
        Level::Zone,
    ),
    (
        "google.compute.instance.IdleResourceRecommender",
        Level::Zone,
    ),
    ("google.compute.disk.IdleResourceRecommender", Level::Zone),
    (
        "google.compute.address.IdleResourceRecommender",
        Level::Region,
    ),
    (
        "google.compute.image.IdleResourceRecommender",
        Level::Global,
    ),
];

/// Pages of one recommender's answer one read takes at most.
const RECOMMENDATION_MAX_PAGES: usize = 5;
/// A month, in seconds: what a cost projection's saving is scaled to.
const MONTH_SECONDS: f64 = 30.0 * 24.0 * 60.0 * 60.0;
/// A read that ran out of its budget before every recommendation.
pub const BUDGET_SPENT_BEFORE_RECOMMENDATIONS: &str =
    "The read reached its limit before every recommendation: they are read again tomorrow.";
/// `CloudReadBudgetSpent`'s own words.
const BUDGET_SPENT: &str = "The read reached its limit for this run.";

/// The zone a full resource name is in (`/\/zones\/([a-z0-9-]{1,63})\//`, its first match).
fn zone_in_name(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    let marker = b"/zones/";
    for start in 0..bytes.len() {
        if !bytes[start..].starts_with(marker) {
            continue;
        }
        let from = start + marker.len();
        let run = bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || **b == b'-')
            .count();
        if (1..=63).contains(&run) && bytes.get(from + run) == Some(&b'/') {
            return name.get(from..from + run);
        }
    }
    None
}

/// `getGcpPlaces`: the zones a project's machines are in, from their full resource names
/// (`//compute.googleapis.com/projects/p/zones/us-central1-a/instances/1`), and the Regions
/// those zones are in.
pub fn places<'a>(resource_ids: impl IntoIterator<Item = &'a str>) -> (Vec<String>, Vec<String>) {
    let zones: BTreeSet<String> = resource_ids
        .into_iter()
        .filter_map(zone_in_name)
        .map(str::to_string)
        .collect();
    let regions: BTreeSet<String> = zones
        .iter()
        .filter_map(|zone| match zone.rfind('-') {
            Some(cut) if cut > 0 => Some(zone[..cut].to_string()),
            _ => None,
        })
        .collect();
    (zones.into_iter().collect(), regions.into_iter().collect())
}

/// `getGcpSavingKind`: what a recommendation's subtype asks.
pub fn saving_kind(subtype: &str) -> SavingKind {
    let value = js::trim(subtype).to_uppercase();
    if value == "CHANGE_MACHINE_TYPE" || value.starts_with("DOWNSIZE") {
        return SavingKind::Rightsize;
    }
    if value.starts_with("STOP")
        || value.starts_with("DELETE")
        || value.starts_with("SNAPSHOT_AND_DELETE")
    {
        return SavingKind::Idle;
    }
    SavingKind::Other
}

/// `describeGcpSavingAction`: "STOP_VM" -> "Stop VM", "SNAPSHOT_AND_DELETE_DISK" -> "Snapshot
/// and delete disk".
pub fn describe_action(subtype: &str) -> String {
    js::trim(subtype)
        .to_lowercase()
        .split('_')
        .filter(|word| !word.is_empty())
        .enumerate()
        .map(|(index, word)| {
            if word == "vm" {
                "VM".to_string()
            } else if index == 0 {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            } else {
                word.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `readGcpMonthlySavings`: the saving a cost projection says, per 30 days (its cost is
/// negative), and its currency.
pub fn monthly_savings(primary_impact: &Map<String, Value>) -> (f64, String) {
    let projection = object(primary_impact.get("costProjection"));
    let cost = object(projection.get("cost"));
    // A Money's units are an int64, which JSON writes as text ("-25").
    let units = match cost.get("units") {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        other => {
            let units = text(other);
            if units.is_empty() {
                0.0
            } else {
                js::string_to_number(&units)
            }
        }
    };
    let nanos = cost
        .get("nanos")
        .filter(|nanos| !js::is_falsy(Some(nanos)))
        .map_or(0.0, js::to_number);
    let finite = |number: f64| if number.is_finite() { number } else { 0.0 };
    let total = finite(units) + finite(nanos) / 1e9;
    let duration = text(projection.get("duration"));
    // A protobuf Duration: seconds with an "s" after them, "2592000s".
    let seconds = js::string_to_number(duration.strip_suffix('s').unwrap_or(&duration));
    let scale = if seconds.is_finite() && seconds > 0.0 {
        MONTH_SECONDS / seconds
    } else {
        1.0
    };
    let currency = text(cost.get("currencyCode"));
    (
        if total < 0.0 { -total * scale } else { 0.0 },
        if currency.is_empty() {
            CLOUD_COST_DEFAULT_CURRENCY.to_string()
        } else {
            currency
        },
    )
}

/// `readGcpRecommendation`: a recommendation as OneUptime keeps it - what to do, about which
/// resource, and what it saves a month. `None` for one not about cost, or that saves nothing.
pub fn read_recommendation(item: &Value, project: &str, location: &str) -> Option<SavingRecord> {
    let item = object(Some(item));
    let name = text(item.get("name"));
    let impact = object(item.get("primaryImpact"));
    if name.is_empty() || text(impact.get("category")) != "COST" {
        return None;
    }
    let (savings, currency) = monthly_savings(impact);
    if savings <= 0.0 {
        return None;
    }
    let subtype = text(item.get("recommenderSubtype"));
    let overview = object(object(item.get("content")).get("overview"));
    let resource_name = text(overview.get("resourceName"));
    let region = if location == "global" {
        String::new()
    } else if location.split('-').count() > 2 {
        location
            .rfind('-')
            .map_or(location, |cut| &location[..cut])
            .to_string()
    } else {
        location.to_string()
    };
    let resource_type = if resource_name.contains("/instances/") {
        "Compute Engine instance"
    } else if resource_name.contains("/disks/") {
        "Persistent disk"
    } else if resource_name.contains("/addresses/") {
        "IP address"
    } else if resource_name.contains("/images/") {
        "Image"
    } else {
        ""
    };
    let short_name = resource_name
        .rfind('/')
        .map_or(resource_name.as_str(), |cut| &resource_name[cut + 1..])
        .to_string();
    let action = {
        let described = describe_action(&subtype);
        let description = text(item.get("description"));
        if !described.is_empty() {
            described
        } else if !description.is_empty() {
            description
        } else {
            "Review".to_string()
        }
    };
    Some(SavingRecord {
        recommendation_id: name,
        account_id: project.to_string(),
        region,
        resource_id: resource_name.clone(),
        resource_type: resource_type.to_string(),
        resource_name: short_name,
        kind: saving_kind(&subtype),
        action,
        current_configuration: text(object(overview.get("currentMachineType")).get("name")),
        recommended_configuration: text(object(overview.get("recommendedMachineType")).get("name")),
        monthly_savings: savings,
        monthly_cost: None,
        currency,
        effort: text(item.get("priority")),
        source: SAVINGS_SOURCE_GCP,
        commitment_details: None,
    })
}

/// `describeGcpCostFailure` of the savings: a setting to change is said as it is, a refusal is
/// fixed by running the setup command again, anything else is tried again.
pub fn describe_savings_failure(error: &CloudError) -> (CostState, String) {
    if error.kind == FailureKind::Settings {
        return (CostState::NotSetUp, error.message.clone());
    }
    if error.kind == FailureKind::Permission {
        return (
            CostState::NotAllowed,
            "The service account may not read the Recommender's recommendations (roles/recommender.computeViewer). Run the setup command again to allow it.".to_string(),
        );
    }
    (
        CostState::Failed,
        js::slice(&error.message, 500).to_string(),
    )
}

/// `buildQueryString`: the parameters that say something, each as `encodeURIComponent` writes
/// it.
fn query_string(parameters: &[(&str, &str)]) -> String {
    parameters
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `listRecommendations`: one recommender's active recommendations in one place of a project,
/// every page (five at most).
async fn list_recommendations(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &Key,
    project: &str,
    location: &str,
    recommender: &str,
    budget: &ReadBudget,
) -> Result<Vec<Value>, ReadError> {
    let token = sign_in(clouds, settings, key).await?;
    let mut items = Vec::new();
    let mut page_token = String::new();
    for _ in 0..RECOMMENDATION_MAX_PAGES {
        let url = format!(
            "{}/projects/{}/locations/{}/recommenders/{}/recommendations?{}",
            clouds.endpoints.gcp_recommender(),
            encode(project),
            encode(location),
            encode(recommender),
            query_string(&[
                ("pageSize", "500"),
                ("filter", "stateInfo.state=ACTIVE"),
                ("pageToken", &page_token),
            ]),
        );
        let answer = request(
            clouds,
            &token,
            &url,
            None,
            "recommendations request",
            "recommender.googleapis.com",
            budget,
        )
        .await?;
        items.extend(array(answer.get("recommendations")).iter().cloned());
        page_token = text(answer.get("nextPageToken"));
        if page_token.is_empty() {
            break;
        }
    }
    Ok(items)
}

/// Without a billing export, the commitments are not read.
pub const NO_BILLING_EXPORT_COMMITMENTS: &str = "Committed use discounts are read from your billing export to BigQuery. Name its table under the connection's More fields.";
/// A commitments query that did not finish within the read.
pub const COMMITMENTS_QUERY_TOO_SLOW: &str =
    "The commitments query took longer than one read waits: it is run again tomorrow.";

/// The Google Cloud connector's `readCommitments`: what committed use discounts covered of each
/// project's spend, from the billing export the connection names - one query, run in the
/// service account's own project - or why it could not be read, the same for each project. A
/// refused service account is the error.
async fn read_commitments(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &Key,
    projects: &[String],
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<Vec<(String, Map<String, Value>)>, CloudError> {
    let table = settings.config_text(BILLING_EXPORT_TABLE_FIELD_KEY);
    if table.is_empty() || !is_valid_billing_export_table(&table) {
        return Ok(each_project(
            projects,
            CostState::NotSetUp,
            NO_BILLING_EXPORT_COMMITMENTS,
            now,
        ));
    }
    let query_project = if key.project_id().is_empty() {
        projects.first().cloned().unwrap_or_default()
    } else {
        key.project_id().to_string()
    };
    let (start, end) = commitment_window(now);
    let read = async {
        let token = sign_in(clouds, settings, key).await?;
        run_query(
            clouds,
            &token,
            &query_project,
            &build_gcp_commitment_query(&table),
            Window { start, end },
            budget,
        )
        .await
    };
    match read.await {
        Ok((_, false)) => Ok(each_project(
            projects,
            CostState::Failed,
            COMMITMENTS_QUERY_TOO_SLOW,
            now,
        )),
        Ok((cells, true)) => {
            let rows: Vec<GcpCommitmentRow> = cells
                .iter()
                .map(|cells| GcpCommitmentRow::from_cells(cells))
                .collect();
            Ok(projects
                .iter()
                .map(|project| {
                    let own: Vec<&GcpCommitmentRow> = rows
                        .iter()
                        .filter(|row| row.project_id == *project)
                        .collect();
                    let (currency, figures) = summarize_gcp_commitment_rows(&own);
                    (
                        project.clone(),
                        summary(CostState::Reading, None, &currency, false, &[figures], now),
                    )
                })
                .collect())
        }
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => Err(error),
        Err(ReadError::BudgetSpent) => Ok(each_project(
            projects,
            CostState::Failed,
            AWS_COMMITMENTS_BUDGET_SPENT,
            now,
        )),
        Err(error) => {
            let (state, message) = describe_cost_failure(&error, &table, &query_project);
            Ok(each_project(projects, state, &message, now))
        }
    }
}

/// A read's own failure, as the lane sees it.
fn as_cloud_error(error: ReadError) -> CloudError {
    match error {
        ReadError::Cloud(error) => error,
        ReadError::BudgetSpent => CloudError {
            message: BUDGET_SPENT.to_string(),
            kind: FailureKind::Other,
            status: None,
            body: String::new(),
        },
    }
}

/// The Google Cloud connector's `readSavings`: each project's cost recommendations, or why
/// they could not be read. `known` is the connection's resources, by their full names and
/// projects: where the zonal and regional recommenders are asked. A refused service account is
/// the error that fails the read.
pub async fn read_savings(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    known: &[(String, String)],
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<SavingsRead, CloudError> {
    let key = read_key(settings)?;
    let projects = resolve_projects(clouds, settings, &key, state, now, budget)
        .await
        .map_err(as_cloud_error)?;
    let mut result = SavingsRead {
        complete: true,
        ..SavingsRead::default()
    };
    for project in &projects {
        let (zones, regions) = places(
            known
                .iter()
                .filter(|(_, account)| account == project)
                .map(|(id, _)| id.as_str()),
        );
        let global = vec!["global".to_string()];
        let mut found: Vec<SavingRecord> = Vec::new();
        let mut failure: Option<(CostState, String)> = None;
        'calls: for (recommender, level) in GCP_COST_RECOMMENDERS {
            let locations = match level {
                Level::Zone => &zones,
                Level::Region => &regions,
                Level::Global => &global,
            };
            for location in locations {
                match list_recommendations(
                    clouds,
                    settings,
                    &key,
                    project,
                    location,
                    recommender,
                    budget,
                )
                .await
                {
                    Ok(items) => found.extend(
                        items
                            .iter()
                            .filter_map(|item| read_recommendation(item, project, location)),
                    ),
                    Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                        return Err(error);
                    }
                    Err(ReadError::BudgetSpent) => {
                        failure = Some((
                            CostState::Failed,
                            BUDGET_SPENT_BEFORE_RECOMMENDATIONS.to_string(),
                        ));
                        break 'calls;
                    }
                    Err(ReadError::Cloud(error)) => {
                        failure = Some(describe_savings_failure(&error));
                        break 'calls;
                    }
                }
            }
        }
        match failure {
            Some((state, message)) => {
                result
                    .accounts
                    .push(AccountOutcome::new(project, state, Some(&message)));
                result.warnings.push(message);
                result.complete = false;
            }
            None => {
                result.recommendations.extend(found);
                result
                    .accounts
                    .push(AccountOutcome::new(project, CostState::Reading, None));
            }
        }
    }
    result.commitments = read_commitments(clouds, settings, &key, &projects, now, budget).await?;
    if let Some((_, first)) = result.commitments.first() {
        if first.get("state").and_then(Value::as_str) != Some(CostState::Reading.as_str()) {
            result.warnings.push(
                first
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            );
        }
    }
    // Each project's Compute Engine commitments (`GcpCommitmentInventory`), from Cloud Asset Inventory.
    let inventory =
        read_gcp_commitment_inventory_live(clouds, settings, &key, &projects, budget).await?;
    if let Some(message) = inventory.message.as_ref().filter(|m| !m.is_empty()) {
        result.warnings.push(message.clone());
    }
    result.commitment_inventory = Some(inventory);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::savings::json;
    use super::super::savings::tests_fixture;
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::{Path, Query};
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use base64::Engine;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn cases<'a>(
        fixture: &'a Value,
        key: &str,
    ) -> Result<&'a Vec<Value>, Box<dyn std::error::Error>> {
        fixture[key]
            .as_array()
            .ok_or_else(|| format!("the fixture has no {key}").into())
    }

    #[test]
    fn recommenders_are_asked_where_the_projects_machines_are() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "places")? {
            let ids: Vec<&str> = case[0]
                .as_array()
                .ok_or("no ids")?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let (zones, regions) = places(ids.iter().copied());
            assert_eq!(
                json!({ "zones": zones, "regions": regions }),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[test]
    fn recommendations_are_read_as_node_read_them() -> TestResult {
        let fixture = tests_fixture()?;
        for case in cases(&fixture, "gcpSubtypes")? {
            let subtype = case[0].as_str().unwrap_or_default();
            assert_eq!(saving_kind(subtype).as_str(), case[1], "{subtype}");
            assert_eq!(describe_action(subtype), case[2], "{subtype}");
        }
        for case in cases(&fixture, "impacts")? {
            let (amount, currency) = monthly_savings(case[0].as_object().ok_or("no impact")?);
            assert_eq!(
                json!({ "amount": js::number_value(amount), "currency": currency }),
                case[1],
                "{}",
                case[0]
            );
        }
        for case in cases(&fixture, "gcpItems")? {
            assert_eq!(
                json::or_null(read_recommendation(
                    &case[0],
                    "p",
                    case[1].as_str().unwrap_or_default()
                )),
                case[2],
                "{}",
                case[0]
            );
        }
        for case in cases(&fixture, "gcpFailures")? {
            assert_eq!(
                json::failure(describe_savings_failure(&json::error(&case[0]))),
                case[1],
                "{}",
                case[0]
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn gcp_read_savings_covers_recommenders_commitments_inventory_and_errors() -> TestResult {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'static> = key.as_der()?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        let sa = json!({
            "client_email": "savings@shop-prod.iam.gserviceaccount.com",
            "private_key": pem,
            "project_id": "shop-prod"
        })
        .to_string();

        let paged_rec = Arc::new(AtomicBool::new(false));
        let paged_rec_srv = Arc::clone(&paged_rec);
        let slow_bq = Arc::new(AtomicBool::new(false));
        let slow_bq_srv = Arc::clone(&slow_bq);
        let fail_rec = Arc::new(AtomicBool::new(false));
        let fail_rec_srv = Arc::clone(&fail_rec);

        let app = Router::new().route(
            "/{*rest}",
            post({
                let slow_bq_srv = Arc::clone(&slow_bq_srv);
                move |Path(rest): Path<String>| {
                    let slow_bq_srv = Arc::clone(&slow_bq_srv);
                    async move {
                        if rest.contains("/queries") {
                            if slow_bq_srv.load(Ordering::SeqCst) {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "jobComplete": false,
                                        "jobReference": { "jobId": "slow-job" }
                                    })
                                    .to_string(),
                                );
                            }
                            return (
                                StatusCode::OK,
                                json!({
                                    "jobComplete": true,
                                    "rows": [{
                                        "f": [
                                            {"v": "shop-prod"},
                                            {"v": "USD"},
                                            {"v": "100.0"},
                                            {"v": "-25.0"}
                                        ]
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        (
                            StatusCode::OK,
                            json!({ "access_token": "gcp-sav-tok", "expires_in": 3600 }).to_string(),
                        )
                    }
                }
            })
            .get(
                move |Path(rest): Path<String>, Query(q): Query<HashMap<String, String>>| {
                    let paged_rec_srv = Arc::clone(&paged_rec_srv);
                    let fail_rec_srv = Arc::clone(&fail_rec_srv);
                    async move {
                        if rest.contains("recommendations") {
                            if fail_rec_srv.load(Ordering::SeqCst) {
                                return (
                                    StatusCode::FORBIDDEN,
                                    json!({"error": {"message": "Permission denied"}}).to_string(),
                                );
                            }
                            if !q.contains_key("pageToken")
                                && !paged_rec_srv.swap(true, Ordering::SeqCst)
                            {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "recommendations": [{
                                            "name": "projects/shop-prod/locations/us-central1-a/recommenders/google.compute.instance.MachineTypeRecommender/recommendations/r1",
                                            "recommenderSubtype": "CHANGE_MACHINE_TYPE",
                                            "description": "Change machine type to e2-medium",
                                            "primaryImpact": {
                                                "category": "COST",
                                                "costProjection": {
                                                    "cost": { "currencyCode": "USD", "units": "-30", "nanos": 0 }
                                                }
                                            },
                                            "content": {
                                                "overview": {
                                                    "resourceName": "//compute.googleapis.com/projects/shop-prod/zones/us-central1-a/instances/vm-1"
                                                }
                                            }
                                        }],
                                        "nextPageToken": "p2"
                                    })
                                    .to_string(),
                                );
                            }
                            return (StatusCode::OK, json!({ "recommendations": [] }).to_string());
                        }
                        if rest.contains("/queries/") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "jobComplete": false,
                                    "jobReference": { "jobId": "slow-job" }
                                })
                                .to_string(),
                            );
                        }
                        if rest.contains("/assets") {
                            return (StatusCode::OK, json!({ "assets": [] }).to_string());
                        }
                        (StatusCode::OK, json!({}).to_string())
                    }
                },
            ),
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
        let now = Utc::now();
        let known = vec![(
            "//compute.googleapis.com/projects/shop-prod/zones/us-central1-a/instances/vm-1".into(),
            "shop-prod".into(),
        )];

        // 1. No billing export table -> NotSetUp commitments + recommendations read
        let settings_no_bq = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".into(),
            config: Map::from_iter([("projectId".into(), json!("shop-prod"))]),
            secrets: Map::from_iter([("serviceAccountJson".into(), json!(sa))]),
        };
        let mut state = Map::new();
        let budget = ReadBudget::new(100, Duration::from_secs(10));
        let res1 = read_savings(&clouds, &settings_no_bq, &mut state, &known, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(res1.complete);
        assert!(!res1.recommendations.is_empty());
        assert!(res1
            .warnings
            .iter()
            .any(|w| w == NO_BILLING_EXPORT_COMMITMENTS));

        // 2. With valid billing export table -> BigQuery commitments complete
        let settings_bq = ConnectionSettings {
            config: Map::from_iter([
                ("projectId".into(), json!("shop-prod")),
                (
                    BILLING_EXPORT_TABLE_FIELD_KEY.into(),
                    json!("shop-prod.billing.gcp_billing_export_v1_012345"),
                ),
            ]),
            ..settings_no_bq.clone()
        };
        let res2 = read_savings(&clouds, &settings_bq, &mut state, &known, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(res2.complete);
        assert_eq!(res2.commitments.len(), 1);

        // 3. Slow BigQuery query -> COMMITMENTS_QUERY_TOO_SLOW + failed recommendations (403)
        slow_bq.store(true, Ordering::SeqCst);
        fail_rec.store(true, Ordering::SeqCst);
        let res3 = read_savings(&clouds, &settings_bq, &mut state, &known, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!res3.complete);
        assert!(res3
            .warnings
            .iter()
            .any(|w| w == COMMITMENTS_QUERY_TOO_SLOW));

        // 4. Budget spent error conversion & zero-budget path
        assert_eq!(as_cloud_error(ReadError::BudgetSpent).message, BUDGET_SPENT);
        let tiny = ReadBudget::new(0, Duration::from_secs(10));
        let res4 = read_savings(&clouds, &settings_bq, &mut state, &known, now, &tiny)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!res4.complete);

        srv.abort();
        Ok(())
    }
}
