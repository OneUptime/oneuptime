//! What a connection's accounts cost, read on its own slower beat within the connection's
//! read (Node's `CloudConnectionLanes.runCosts`): read from the cloud's billing, kept exactly
//! (`writer`), each account's summary written, and the project's budgets checked against it.
//!
//! A first read goes back further than the ones after it (`cost_window`). An account whose
//! costs could not be read keeps the figures it had, and its summary says why. A refused
//! credential fails the read; any other failure is a warning, tried again within the hour.
//!
//! The clouds read here are AWS (Cost Explorer), Azure (Cost Management, a subscription at a
//! time at the pace its tenant allows) and Google Cloud (the billing export to BigQuery).

use super::accounts::{keep_accounts, load_account_rows, load_tagged_resources, Finder};
use super::accounts::{AccountRow, TaggedResource};
use super::days_to_read::{self, DaysToRead};
use super::records::{
    cost_window, AccountOutcome, CostRecord, CostState, CostsRead, ReadBudget, ReadError, Window,
    CLOUD_COST_DEFAULT_CURRENCY,
};
use super::summary::{iso, summarize};
use super::writer::{self, WriteTarget};
use super::{aws, azure, gcp};
use crate::cloud_budgets::costs::{is_usd, CostBasis};
use crate::cloud_savings::bill;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Every account's costs are read this long after the last whole read (`CLOUD_COSTS_INTERVAL_MS`).
pub const CLOUD_COSTS_INTERVAL_HOURS: i64 = 12;
/// A read of costs that failed as a whole is tried again this soon (`CLOUD_COSTS_RETRY_MS`).
pub const CLOUD_COSTS_RETRY_MINUTES: i64 = 60;
/// How long an account's last read of costs is remembered (`CLOUD_COST_ACCOUNT_MEMORY_MS`).
pub const CLOUD_COST_ACCOUNT_MEMORY_DAYS: i64 = 45;
/// Which reading of the costs this is (`CLOUD_COSTS_READ_VERSION`): 4 keeps each cost in US
/// dollars too, and with 5 a first read that finds no costs leaves the next one the first.
pub const CLOUD_COSTS_READ_VERSION: i64 = 5;
/// The reading before costs were kept in US dollars too.
pub const CLOUD_COSTS_READ_VERSION_BEFORE_USD: i64 = 3;

/// What a read without ClickHouse says: there is nowhere to keep the costs.
pub const NO_CLICKHOUSE: &str =
    "The accounts' costs were not read: this OneUptime server has no ClickHouse to keep them in.";

pub(super) fn parse_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    value
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text.trim()).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// `isOlderThan`: no time, one that does not read as a time, or one at least `age` ago.
fn is_older_than(value: Option<&Value>, age: ChronoDuration, now: DateTime<Utc>) -> bool {
    parse_time(value).is_none_or(|at| now - at >= age)
}

/// JavaScript's truthiness of a state's field.
fn is_set(state: &Map<String, Value>, key: &str) -> bool {
    !ou_model_hooks::js::is_falsy(state.get(key))
}

/// `isWholeCostsReadDue`: every account's costs, twelve hours after the last whole read.
pub fn is_whole_costs_read_due(state: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    is_older_than(
        state.get("costsReadAt"),
        ChronoDuration::hours(CLOUD_COSTS_INTERVAL_HOURS),
        now,
    )
}

/// The accounts the last read put off (`costsPending.accounts`).
fn pending_accounts(state: &Map<String, Value>) -> Vec<String> {
    state
        .get("costsPending")
        .and_then(|pending| pending.get("accounts"))
        .and_then(Value::as_array)
        .map(|accounts| {
            accounts
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `isPendingCostsDue`: the accounts the last read put off, from the time they may be read.
pub fn is_pending_costs_due(state: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    if pending_accounts(state).is_empty() {
        return false;
    }
    let at = state
        .get("costsPending")
        .and_then(|pending| pending.get("at"));
    parse_time(at).is_none_or(|at| at <= now)
}

/// `isCostsDue`: whether the costs are read on this read.
pub fn is_costs_due(state: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    is_whole_costs_read_due(state, now)
        || is_pending_costs_due(state, now)
        || DaysToRead::of(state).is_due(now)
}

/// The state's reading of the costs (`costsVersion || 1`).
fn costs_version(state: &Map<String, Value>) -> f64 {
    let version = state
        .get("costsVersion")
        .map_or(f64::NAN, ou_model_hooks::js::to_number);
    if version.is_nan() || version == 0.0 {
        1.0
    } else {
        version
    }
}

/// `isFirstCostsRead`: never read, or read by an older reading of the costs.
pub fn is_first_costs_read(state: &Map<String, Value>) -> bool {
    !is_set(state, "costsReadAt") || costs_version(state) < CLOUD_COSTS_READ_VERSION as f64
}

/// A stored summary with a state a summary has (`readCloudAccountCostSummary` is not null).
fn valid_summary(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object).filter(|summary| {
        summary
            .get("state")
            .and_then(Value::as_str)
            .and_then(CostState::read)
            .is_some()
    })
}

/// `prepareCostsInUsd`: an Azure connection read by an older reading of the costs moves to this
/// one with no read, as each of its subscriptions has a first read of its own. One read before
/// costs were kept in US dollars too, with an account billed in another currency, reads its
/// costs again as far back as a first read, once.
async fn prepare_azure_costs(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    state: &mut Map<String, Value>,
) {
    let version = costs_version(state);
    let before_usd = CLOUD_COSTS_READ_VERSION_BEFORE_USD as f64;
    if !is_set(state, "costsReadAt") || version < before_usd || !is_first_costs_read(state) {
        return;
    }
    let mut is_needed = version == before_usd;
    if is_needed {
        match load_account_rows(pool, project_id, "azure").await {
            Ok(rows) => {
                is_needed = rows.values().any(|row| {
                    valid_summary(row.cost_summary.as_ref()).is_some_and(|summary| {
                        let currency = summary
                            .get("currency")
                            .and_then(Value::as_str)
                            .filter(|currency| !currency.is_empty())
                            .unwrap_or(CLOUD_COST_DEFAULT_CURRENCY);
                        !is_usd(currency)
                    })
                });
            }
            Err(error) => tracing::error!(
                "Could not tell whether a cloud connection's costs are billed in another currency than US dollars: {error}"
            ),
        }
    }
    if !is_needed {
        state.insert("costsVersion".to_string(), json!(CLOUD_COSTS_READ_VERSION));
        return;
    }
    state.remove("azureActualCostsReadAt");
    state.remove("azureCostReads");
}

/// `retrySoon`: a read of costs that failed as a whole is due again within the hour. A
/// connection's very first read that failed stays one: it goes back as far when tried again.
fn retry_soon(state: &mut Map<String, Value>, now: DateTime<Utc>) {
    if !is_set(state, "costsReadAt") {
        return;
    }
    let at = now - ChronoDuration::hours(CLOUD_COSTS_INTERVAL_HOURS)
        + ChronoDuration::minutes(CLOUD_COSTS_RETRY_MINUTES);
    state.insert("costsReadAt".to_string(), json!(iso(at)));
}

/// `retryPendingSoon`: the accounts put off stay pending, tried again within the hour.
fn retry_pending_soon(state: &mut Map<String, Value>, now: DateTime<Utc>) {
    if let Some(Value::Object(pending)) = state.get_mut("costsPending") {
        pending.insert(
            "at".to_string(),
            json!(iso(now + ChronoDuration::minutes(CLOUD_COSTS_RETRY_MINUTES))),
        );
    }
}

fn retry(state: &mut Map<String, Value>, is_whole_read: bool, now: DateTime<Utc>) {
    days_to_read::put_off(state, now);
    if is_whole_read {
        retry_soon(state, now);
    } else {
        retry_pending_soon(state, now);
    }
}

/// `getCloudCostResourceKey`: an Azure id in lower case, any other as its cloud writes it.
pub fn resource_key(provider: &str, provider_resource_id: &str) -> String {
    let id = provider_resource_id.trim();
    if provider.eq_ignore_ascii_case("azure") {
        id.to_lowercase()
    } else {
        id.to_string()
    }
}

/// `tagCloudCostRecords`: the costs given the tags OneUptime holds for the resources they are
/// billed to, where the cloud's billing gave them none of its own.
pub fn tag_records(
    records: &[CostRecord],
    provider: &str,
    resources: &[TaggedResource],
) -> Vec<CostRecord> {
    let mut tags_by_key: HashMap<String, &BTreeMap<String, String>> = HashMap::new();
    for resource in resources {
        let key = resource_key(provider, &resource.provider_resource_id);
        if !key.is_empty() && !resource.tags.is_empty() {
            tags_by_key.insert(key, &resource.tags);
        }
    }
    records
        .iter()
        .map(|record| {
            if record.resource_id.is_empty() || !record.tags.is_empty() {
                return record.clone();
            }
            match tags_by_key.get(&record.resource_id) {
                Some(tags) => CostRecord {
                    tags: (*tags).clone(),
                    ..record.clone()
                },
                None => record.clone(),
            }
        })
        .collect()
}

/// Accounts a read of costs brought in line together: over the same days, on the same bases.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountGroup {
    /// The days.
    pub window: Window,
    /// The accounts, by their id in their cloud (lower case).
    pub accounts: HashSet<String>,
    /// The bases; every basis when `None`.
    pub bases: Option<Vec<CostBasis>>,
}

/// `groupCostAccountsByWindow`: the accounts a read wrote, by the days each was read over and
/// the bases it brought. An account read in parts is written part by part.
pub fn group_accounts_by_window(outcomes: &[AccountOutcome], window: Window) -> Vec<AccountGroup> {
    let mut groups: Vec<AccountGroup> = Vec::new();
    let mut add = |account_id: &str, window: Window, bases: Option<&Vec<CostBasis>>| {
        let bases = bases.filter(|bases| !bases.is_empty()).cloned();
        let account = account_id.trim().to_lowercase();
        match groups
            .iter_mut()
            .find(|group| group.window == window && group.bases == bases)
        {
            Some(group) => {
                group.accounts.insert(account);
            }
            None => groups.push(AccountGroup {
                window,
                accounts: HashSet::from([account]),
                bases,
            }),
        }
    };
    for outcome in outcomes {
        if let Some(writes) = &outcome.writes {
            for write in writes {
                add(&outcome.account_id, write.window, write.bases.as_ref());
            }
            continue;
        }
        if outcome.state != CostState::Reading {
            continue;
        }
        add(
            &outcome.account_id,
            outcome.window.unwrap_or(window),
            outcome.bases.as_ref(),
        );
    }
    groups
}

/// `keepCostProgress`: when each account the read read was read, and the accounts it put off
/// with the earliest time one may be read - none left, none pending. An account not read for
/// `CLOUD_COST_ACCOUNT_MEMORY_DAYS` is forgotten.
pub fn keep_cost_progress(
    state: &mut Map<String, Value>,
    outcomes: &[AccountOutcome],
    now: DateTime<Utc>,
) {
    let memory = ChronoDuration::days(CLOUD_COST_ACCOUNT_MEMORY_DAYS);
    let mut read_at = Map::new();
    if let Some(Value::Object(kept)) = state.get("costAccountsReadAt") {
        for (account, at) in kept {
            if !is_older_than(Some(at), memory, now) {
                read_at.insert(account.clone(), at.clone());
            }
        }
    }
    for outcome in outcomes
        .iter()
        .filter(|outcome| outcome.state == CostState::Reading)
    {
        read_at.insert(outcome.account_id.trim().to_lowercase(), json!(iso(now)));
    }
    if read_at.is_empty() {
        state.remove("costAccountsReadAt");
    } else {
        state.insert("costAccountsReadAt".to_string(), Value::Object(read_at));
    }
    let queued: Vec<&AccountOutcome> = outcomes
        .iter()
        .filter(|outcome| outcome.state == CostState::Queued)
        .collect();
    if queued.is_empty() {
        state.remove("costsPending");
        return;
    }
    let at = queued
        .iter()
        .filter_map(|outcome| parse_time(outcome.retry_at.as_ref().map(|at| json!(at)).as_ref()))
        .min()
        .unwrap_or(now);
    state.insert(
        "costsPending".to_string(),
        json!({
            "accounts": queued
                .iter()
                .map(|outcome| outcome.account_id.trim().to_lowercase())
                .collect::<Vec<_>>(),
            "at": iso(at),
        }),
    );
}

/// What a connector hands back of where its read of costs got to.
const CONNECTOR_COST_PROGRESS_KEYS: [&str; 3] = [
    "azureCostReads",
    "azureCostQueryDays",
    "azureActualCostsReadAt",
];

/// `keepConnectorCostProgress`: where the connector's own read got to, kept once what it read
/// is written. A field it names empty is taken away; one it does not name stays as it is.
pub fn keep_connector_cost_progress(
    state: &mut Map<String, Value>,
    progress: Option<&Map<String, Value>>,
) {
    let Some(progress) = progress else {
        return;
    };
    for key in CONNECTOR_COST_PROGRESS_KEYS {
        let Some(value) = progress.get(key) else {
            continue;
        };
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                state.insert(key.to_string(), value.clone());
            }
            _ => {
                state.remove(key);
            }
        }
    }
}

/// `getQueuedCostsReadAt`: when a queued account's costs are read - at the connection's first
/// read from the time it may be read.
pub fn queued_costs_read_at(
    retry_at: Option<&str>,
    now: DateTime<Utc>,
    read_interval: ChronoDuration,
) -> String {
    let from = parse_time(retry_at.map(|at| json!(at)).as_ref()).map_or(now, |at| at.max(now));
    if read_interval <= ChronoDuration::zero() {
        return iso(from);
    }
    let wait = (from - now).num_milliseconds();
    let interval = read_interval.num_milliseconds().max(1);
    let reads = ((wait + interval - 1) / interval).max(1);
    iso(now + ChronoDuration::milliseconds(reads * interval))
}

/// An account's summary when its costs could not be read: the figures it had - or none - with
/// why.
fn unread_summary(
    previous: Option<&Map<String, Value>>,
    outcome: &AccountOutcome,
    now: DateTime<Utc>,
    read_interval: ChronoDuration,
) -> Map<String, Value> {
    let mut summary = previous.cloned().unwrap_or_else(|| {
        let mut defaults = Map::new();
        defaults.insert("currency".to_string(), json!(CLOUD_COST_DEFAULT_CURRENCY));
        for key in [
            "monthToDate",
            "lastMonth",
            "monthFullDays",
            "lastMonthToDate",
            "projectedMonth",
            "last30Days",
        ] {
            defaults.insert(key.to_string(), json!(0));
        }
        defaults.insert("topServices".to_string(), json!([]));
        defaults.insert("readAt".to_string(), json!(iso(now)));
        defaults
    });
    summary.insert("state".to_string(), json!(outcome.state.as_str()));
    match outcome
        .message
        .as_deref()
        .filter(|message| !message.is_empty())
    {
        Some(message) => summary.insert("message".to_string(), json!(message)),
        None => summary.remove("message"),
    };
    if outcome.state == CostState::Queued {
        summary.insert(
            "nextReadAt".to_string(),
            json!(queued_costs_read_at(
                outcome.retry_at.as_deref(),
                now,
                read_interval
            )),
        );
    } else {
        summary.remove("nextReadAt");
    }
    summary
}

/// A summary's word on its costs per resource, as the last read left it.
fn previous_resources(summary: Option<&Map<String, Value>>) -> Option<Value> {
    summary
        .and_then(|summary| summary.get("resources"))
        .filter(|resources| {
            resources
                .get("state")
                .and_then(Value::as_str)
                .and_then(CostState::read)
                .is_some()
        })
        .cloned()
}

/// What the lane did (`CloudCostsLaneOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaneOutcome {
    /// Whether the costs were due, and read.
    pub ran: bool,
    /// What the read could not do, for the connection's list.
    pub warnings: Vec<String>,
    /// Cost rows written: only series whose figure changed.
    pub rows_written: usize,
    /// Accounts whose costs were read.
    pub accounts_read: usize,
}

/// What the lane reads with.
#[derive(Debug)]
pub struct CostLane<'a> {
    /// The stores, and the budgets checked after the costs are kept.
    pub deps: &'a ExecutorDeps,
    /// The clouds' clients.
    pub clouds: &'a Clouds,
    /// The connection.
    pub settings: &'a ConnectionSettings,
    /// What the connection is called, for a new account's timeline.
    pub connection_name: &'a str,
    /// The dashboard's address, for a new account's link.
    pub base_url: &'a str,
    /// The accounts the connection's read reached.
    pub accounts: &'a [String],
    /// How often the connection is read: when a queued account is read next.
    pub read_interval: ChronoDuration,
    /// Whether the project's budgets are checked once the costs are kept.
    pub evaluate_budgets: bool,
}

impl CostLane<'_> {
    fn finder(&self) -> Finder<'_> {
        Finder {
            project_id: self.settings.project_id,
            connection_id: self.settings.connection_id,
            connection_name: self.connection_name,
            provider: &self.settings.provider,
            base_url: self.base_url,
        }
    }
}

/// The organization's accounts the read state keeps, by id (lower case) with their names: an
/// AWS Organization's accounts and a Google Cloud organization's projects are kept alike.
pub fn organization_names(state: &Map<String, Value>) -> BTreeMap<String, String> {
    aws::organization_accounts(state)
        .into_iter()
        .filter(|(_, name)| !name.is_empty())
        .map(|(id, name)| (id.to_lowercase(), name))
        .collect()
}

/// The accounts a read reached: the ones it signed in to, and an organization's accounts.
pub fn reached_accounts(
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
    signed_in: &[String],
) -> Vec<String> {
    let mut accounts: Vec<String> = Vec::new();
    let organization = match settings.provider.as_str() {
        "aws" => aws::is_organization(settings),
        "gcp" => gcp::is_organization(settings),
        _ => false,
    };
    let listed: Vec<String> = if organization {
        aws::organization_accounts(state)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    } else {
        Vec::new()
    };
    for account in signed_in.iter().chain(listed.iter()) {
        let account = account.trim();
        if !account.is_empty() && !accounts.iter().any(|kept| kept == account) {
            accounts.push(account.to_string());
        }
    }
    accounts
}

async fn write_summary(
    pool: &sqlx::PgPool,
    cloud_account_id: Uuid,
    summary: Map<String, Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "CloudAccount" SET "costSummary" = $2 WHERE "_id" = $1"#)
        .bind(cloud_account_id)
        .bind(Value::Object(summary))
        .execute(pool)
        .await?;
    Ok(())
}

/// What one read of costs asks its connector for.
#[derive(Debug, Clone, Copy)]
struct Asked<'a> {
    /// The days asked for.
    window: Window,
    /// The accounts the last read put off, when only they are read.
    pending: Option<&'a [String]>,
    /// The resources OneUptime holds, with their tags and Regions.
    linked: &'a [TaggedResource],
}

/// The connector of the connection's cloud: its read of costs.
async fn read_with_connector(
    lane: &CostLane<'_>,
    state: &mut Map<String, Value>,
    asked: Asked<'_>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<CostsRead, ReadError> {
    match lane.settings.provider.as_str() {
        "aws" => aws::read_costs(
            lane.clouds,
            lane.settings,
            state,
            asked.window,
            asked.linked,
            now,
            budget,
        )
        .await
        .map_err(ReadError::Cloud),
        "azure" => {
            let ask = azure::CostAsk {
                window: asked.window,
                first_read_window: cost_window(now.date_naive(), true),
                pending: asked.pending,
                known: asked.linked,
            };
            azure::read_costs(lane.clouds, lane.settings, state, ask, now, budget)
                .await
                .map_err(ReadError::Cloud)
        }
        _ => gcp::read_costs(lane.clouds, lane.settings, state, asked.window, now, budget).await,
    }
}

/// The costs read, written; each account's summary its figures, or why they could not be
/// read. The rows and accounts counted so far are kept when it fails.
async fn keep_costs(
    lane: &CostLane<'_>,
    clickhouse: &ou_db_ch::ClickHouseClient,
    read: &CostsRead,
    linked: &[TaggedResource],
    window: Window,
    now: DateTime<Utc>,
    outcome: &mut LaneOutcome,
) -> Result<(), String> {
    let provider = lane.settings.provider.as_str();
    let project_id = lane.settings.project_id;
    let rows: HashMap<String, AccountRow> =
        load_account_rows(&lane.deps.pool, project_id, provider)
            .await
            .map_err(|error| error.to_string())?;
    let read_accounts: Vec<String> = read
        .accounts
        .iter()
        .filter(|outcome| outcome.state == CostState::Reading)
        .map(|outcome| outcome.account_id.trim().to_lowercase())
        .collect();
    let records = tag_records(&read.records, provider, linked);
    let target = WriteTarget {
        project_id,
        connection_id: lane.settings.connection_id,
        provider: provider.to_string(),
        account_rows: rows
            .iter()
            .map(|(key, row)| (key.clone(), row.id))
            .collect(),
    };
    for group in group_accounts_by_window(&read.accounts, window) {
        let written = writer::write(
            clickhouse,
            &target,
            group.window,
            &records,
            &group.accounts,
            group.bases.as_deref(),
            now,
        )
        .await?;
        outcome.rows_written += written.rows_written;
    }
    let mut ids: Vec<String> = Vec::new();
    for account in &read_accounts {
        if let Some(row) = rows.get(account) {
            let id = row.id.to_string();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    let summaries = summarize(clickhouse, project_id, &ids, now).await?;
    let resource_costs_on = provider == "aws" && aws::is_resource_costs_on(lane.settings);
    let resource_statuses: HashMap<String, Value> = read
        .resource_costs
        .iter()
        .flatten()
        .map(|status| {
            let mut word = Map::new();
            word.insert("state".to_string(), json!(status.state.as_str()));
            if let Some(message) = &status.message {
                word.insert("message".to_string(), json!(message));
            }
            (status.account_id.trim().to_lowercase(), Value::Object(word))
        })
        .collect();
    for account in &read.accounts {
        let key = account.account_id.trim().to_lowercase();
        let Some(row) = rows.get(&key) else {
            continue;
        };
        let previous = valid_summary(row.cost_summary.as_ref());
        let summary = match account.state {
            CostState::Reading => {
                outcome.accounts_read += 1;
                summaries.get(&row.id.to_string()).cloned()
            }
            CostState::Queued
                if previous.and_then(|summary| summary.get("state"))
                    == Some(&json!(CostState::Reading.as_str())) =>
            {
                // Its figures still hold, and still count, while its next read waits.
                continue;
            }
            _ => Some(unread_summary(previous, account, now, lane.read_interval)),
        };
        let Some(mut summary) = summary else {
            continue;
        };
        let resources = resource_statuses.get(&key).cloned().or_else(|| {
            if resource_costs_on {
                previous_resources(valid_summary(row.cost_summary.as_ref()))
            } else {
                None
            }
        });
        match resources {
            Some(resources) => summary.insert("resources".to_string(), resources),
            None => summary.remove("resources"),
        };
        write_summary(&lane.deps.pool, row.id, summary)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// `runCosts`: what the connection's accounts cost, when it is due - read from the cloud's
/// billing, kept exactly, each account's summary written, and the project's budgets checked
/// against it. The error is a refused credential, which fails the connection's read. `budget` is
/// what the read leaves the lane; `None` when too little is left to start it: the costs stay due.
pub async fn run_costs(
    lane: &CostLane<'_>,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: Option<ReadBudget>,
) -> Result<LaneOutcome, CloudError> {
    let provider = lane.settings.provider.clone();
    days_to_read::begin_anew(lane.settings, state);
    if !matches!(provider.as_str(), "aws" | "azure" | "gcp") || !is_costs_due(state, now) {
        return Ok(LaneOutcome::default());
    }
    let Some(budget) = budget else {
        return Ok(LaneOutcome::default());
    };
    let Some(clickhouse) = lane.deps.clickhouse.as_ref() else {
        return Ok(LaneOutcome {
            ran: false,
            warnings: vec![NO_CLICKHOUSE.to_string()],
            ..LaneOutcome::default()
        });
    };
    let project_id = lane.settings.project_id;
    let is_whole_read = is_whole_costs_read_due(state, now);
    let is_first_read = is_whole_read && is_first_costs_read(state);
    let today = now.date_naive();
    let (asked_window, left) = if provider == "azure" {
        if is_whole_read {
            prepare_azure_costs(&lane.deps.pool, project_id, state).await;
        }
        (cost_window(today, is_first_costs_read(state)), None)
    } else {
        let mut left = DaysToRead::of(state);
        if is_whole_read {
            left.add(days_to_read::days_due(state, today));
        }
        let Some(next) = left.next() else {
            return Ok(LaneOutcome::default());
        };
        (next, Some(left))
    };

    let could_not_read = |state: &mut Map<String, Value>, message: String| {
        retry(state, is_whole_read, now);
        LaneOutcome {
            ran: true,
            warnings: vec![format!("Could not read the accounts' costs: {message}")],
            ..LaneOutcome::default()
        }
    };
    // A cost of a resource takes its resource's tags - and of one archived since, its tags.
    let linked =
        match load_tagged_resources(&lane.deps.pool, project_id, lane.settings.connection_id).await
        {
            Ok(linked) => linked,
            Err(error) => return Ok(could_not_read(state, error.to_string())),
        };
    // Every account's, or only the ones the last read put off.
    let pending = (!is_whole_read).then(|| pending_accounts(state));
    let asked = Asked {
        window: asked_window,
        pending: pending.as_deref(),
        linked: &linked,
    };
    let mut read = match read_with_connector(lane, state, asked, now, &budget).await {
        Ok(read) => read,
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
            return Err(error)
        }
        Err(error) => return Ok(could_not_read(state, error.to_string())),
    };

    let mut late = BTreeSet::new();
    if let Some(left) = &left {
        left.keep_wanted(&mut read);
        late = days_to_read::late_accounts(lane.settings, state, &read, asked_window);
    }

    // An organization's accounts the read listed have their rows before their costs are kept.
    let reached = reached_accounts(lane.settings, state, lane.accounts);
    keep_accounts(
        &lane.deps.pool,
        &lane.finder(),
        &reached,
        &organization_names(state),
        now,
    )
    .await;

    let mut outcome = LaneOutcome {
        ran: true,
        warnings: read.warnings.clone(),
        ..LaneOutcome::default()
    };
    // A connector that read further back than asked covers more days.
    let mut window = asked_window;
    if let Some(read_window) = read.window {
        if read_window.start < window.start && read_window.end == window.end {
            window = read_window;
        }
    }
    let kept = keep_costs(lane, clickhouse, &read, &linked, window, now, &mut outcome).await;
    if let Err(message) = kept {
        outcome
            .warnings
            .push(format!("Could not keep the accounts' costs: {message}"));
        retry(state, is_whole_read, now);
        return Ok(outcome);
    }

    keep_cost_progress(state, &read.accounts, now);
    keep_connector_cost_progress(state, read.progress.as_ref());
    if is_whole_read {
        state.insert("costsReadAt".to_string(), json!(iso(now)));
    }
    if is_first_read {
        days_to_read::note_organization(lane.settings, state);
    }
    if let Some(left) = left {
        let said = days_to_read::after_read(state, left, &read, late, asked_window, now);
        outcome.warnings.extend(said);
    } else if is_whole_read {
        state.insert("costsVersion".to_string(), json!(CLOUD_COSTS_READ_VERSION));
    }
    if let Some(at) = &read.resource_costs_read_at {
        state.insert("resourceCostsReadAt".to_string(), json!(at));
    }

    // The project's budgets, against what its accounts cost now.
    if lane.evaluate_budgets {
        if let Err(error) =
            crate::cloud_budgets::evaluator::evaluate_project(lane.deps, project_id).await
        {
            tracing::error!(
                "Cloud connection {}: the project's budgets could not be checked: {error}",
                lane.settings.connection_id
            );
        }
    }
    // The changes made for savings, read against the bill now read.
    bill::measure_project(&lane.deps.pool, clickhouse, project_id, now).await;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::super::records::{CLOUD_COSTS_MAX_DURATION, CLOUD_COSTS_MAX_REQUESTS};
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, 9, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn state(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn costs_are_due_twelve_hours_after_the_last_whole_read_or_when_put_off() {
        assert!(is_costs_due(&Map::new(), now()));
        assert!(!is_costs_due(
            &state(json!({"costsReadAt": "2026-12-16T00:00:00.000Z"})),
            now()
        ));
        assert!(is_costs_due(
            &state(json!({"costsReadAt": "2026-12-15T21:00:00.000Z"})),
            now()
        ));
        assert!(is_costs_due(&state(json!({"costsReadAt": "never"})), now()));
        let pending = state(json!({
            "costsReadAt": "2026-12-16T08:00:00.000Z",
            "costsPending": {"accounts": ["sub-1"], "at": "2026-12-16T08:30:00.000Z"},
        }));
        assert!(!is_whole_costs_read_due(&pending, now()));
        assert!(is_pending_costs_due(&pending, now()));
        let later = state(json!({
            "costsReadAt": "2026-12-16T08:00:00.000Z",
            "costsPending": {"accounts": ["sub-1"], "at": "2026-12-16T10:00:00.000Z"},
        }));
        assert!(!is_costs_due(&later, now()));
        let in_parts = state(json!({
            "costsReadAt": "2026-12-16T08:00:00.000Z",
            "costsToRead": {"days": [{"start": "2026-10-01", "end": "2026-11-20"}]},
        }));
        assert!(!is_whole_costs_read_due(&in_parts, now()));
        assert!(is_costs_due(&in_parts, now()));
    }

    #[test]
    fn a_first_read_is_one_never_read_or_read_by_an_older_reading() {
        assert!(is_first_costs_read(&Map::new()));
        assert!(is_first_costs_read(&state(
            json!({"costsReadAt": "2026-12-16T00:00:00.000Z", "costsVersion": 4})
        )));
        assert!(is_first_costs_read(&state(
            json!({"costsReadAt": "2026-12-16T00:00:00.000Z"})
        )));
        assert!(!is_first_costs_read(&state(
            json!({"costsReadAt": "2026-12-16T00:00:00.000Z", "costsVersion": 5})
        )));
    }

    #[test]
    fn a_failed_read_is_tried_again_within_the_hour_unless_it_was_the_first() {
        let mut first = Map::new();
        retry(&mut first, true, now());
        assert!(!first.contains_key("costsReadAt"));
        let mut later = state(json!({"costsReadAt": "2026-12-15T09:00:00.000Z"}));
        retry(&mut later, true, now());
        assert_eq!(later["costsReadAt"], json!("2026-12-15T22:00:00.000Z"));
        let mut pending = state(json!({"costsPending": {"accounts": ["a"], "at": "x"}}));
        retry(&mut pending, false, now());
        assert_eq!(
            pending["costsPending"]["at"],
            json!("2026-12-16T10:00:00.000Z")
        );
    }

    #[test]
    fn a_cost_of_a_resource_takes_its_resources_tags_where_its_billing_gave_none() {
        let tagged = TaggedResource {
            provider_resource_id: "/Subscriptions/S/VM".to_string(),
            tags: BTreeMap::from([("team".to_string(), "web".to_string())]),
            region: String::new(),
            account_id: String::new(),
            is_live: true,
        };
        let records = vec![
            CostRecord {
                resource_id: "/subscriptions/s/vm".to_string(),
                ..CostRecord::default()
            },
            CostRecord {
                resource_id: "/subscriptions/s/vm".to_string(),
                tags: BTreeMap::from([("own".to_string(), "1".to_string())]),
                ..CostRecord::default()
            },
            CostRecord::default(),
        ];
        let tagged_records = tag_records(&records, "azure", std::slice::from_ref(&tagged));
        assert_eq!(
            tagged_records[0].tags.get("team").map(String::as_str),
            Some("web")
        );
        assert!(tagged_records[1].tags.contains_key("own"));
        assert!(tagged_records[2].tags.is_empty());
        // Not Azure: ids are kept as written, so the case must match.
        assert!(tag_records(&records, "aws", &[tagged])[0].tags.is_empty());
    }

    #[test]
    fn accounts_are_grouped_by_their_days_and_bases() {
        let window = cost_window(now().date_naive(), false);
        let first = cost_window(now().date_naive(), true);
        let mut own = AccountOutcome::new("B", CostState::Reading, None);
        own.window = Some(first);
        let mut parts = AccountOutcome::new("C", CostState::Queued, None);
        parts.writes = Some(vec![super::super::records::CostWrite {
            window,
            bases: Some(vec![CostBasis::Billed]),
        }]);
        let outcomes = vec![
            AccountOutcome::new("A", CostState::Reading, None),
            own,
            AccountOutcome::new("D", CostState::Failed, Some("no")),
            parts,
            AccountOutcome::new("E", CostState::Reading, None),
        ];
        let groups = group_accounts_by_window(&outcomes, window);
        assert_eq!(groups.len(), 3);
        assert_eq!(
            groups[0].accounts,
            HashSet::from(["a".to_string(), "e".to_string()])
        );
        assert_eq!(groups[1].window, first);
        assert_eq!(groups[2].bases, Some(vec![CostBasis::Billed]));
    }

    #[test]
    fn the_progress_remembers_each_account_read_and_the_ones_put_off() {
        let mut kept = state(json!({
            "costAccountsReadAt": {"old": "2026-10-01T00:00:00.000Z", "recent": "2026-12-01T00:00:00.000Z"},
            "costsPending": {"accounts": ["x"], "at": "2026-12-16T00:00:00.000Z"},
        }));
        let mut queued = AccountOutcome::new("Q", CostState::Queued, None);
        queued.retry_at = Some("2026-12-16T12:00:00.000Z".to_string());
        keep_cost_progress(
            &mut kept,
            &[AccountOutcome::new("A", CostState::Reading, None), queued],
            now(),
        );
        assert_eq!(
            kept["costAccountsReadAt"],
            json!({"recent": "2026-12-01T00:00:00.000Z", "a": "2026-12-16T09:00:00.000Z"})
        );
        assert_eq!(
            kept["costsPending"],
            json!({"accounts": ["q"], "at": "2026-12-16T12:00:00.000Z"})
        );
        keep_cost_progress(&mut kept, &[], now() + ChronoDuration::days(60));
        assert!(!kept.contains_key("costAccountsReadAt"));
        assert!(!kept.contains_key("costsPending"));
        let mut progress =
            state(json!({"azureCostReads": {"a": 1}, "azureActualCostsReadAt": {"b": 2}}));
        keep_connector_cost_progress(
            &mut progress,
            Some(&state(
                json!({"azureCostReads": {}, "azureCostQueryDays": {"c": 3}}),
            )),
        );
        assert_eq!(
            progress,
            state(json!({"azureActualCostsReadAt": {"b": 2}, "azureCostQueryDays": {"c": 3}}))
        );
        keep_connector_cost_progress(&mut progress, None);
        assert_eq!(progress.len(), 2);
    }

    #[test]
    fn a_queued_account_is_read_at_the_first_read_from_when_it_may_be() {
        let interval = ChronoDuration::minutes(10);
        assert_eq!(
            queued_costs_read_at(Some("2026-12-16T09:25:00.000Z"), now(), interval),
            "2026-12-16T09:30:00.000Z"
        );
        assert_eq!(
            queued_costs_read_at(None, now(), interval),
            "2026-12-16T09:10:00.000Z"
        );
        assert_eq!(
            queued_costs_read_at(
                Some("2026-12-16T09:25:00.000Z"),
                now(),
                ChronoDuration::zero()
            ),
            "2026-12-16T09:25:00.000Z"
        );
    }

    #[test]
    fn an_unread_account_keeps_its_figures_and_says_why() {
        let previous = state(json!({
            "state": "reading", "currency": "EUR", "monthToDate": 12, "message": "old",
            "nextReadAt": "2026-12-16T10:00:00.000Z", "resources": {"state": "reading"},
        }));
        let outcome = AccountOutcome::new("a", CostState::NotAllowed, Some("may not"));
        let summary = unread_summary(Some(&previous), &outcome, now(), ChronoDuration::zero());
        assert_eq!(summary["state"], json!("not-allowed"));
        assert_eq!(summary["message"], json!("may not"));
        assert_eq!(summary["monthToDate"], json!(12));
        assert!(!summary.contains_key("nextReadAt"));
        assert_eq!(
            previous_resources(Some(&previous)),
            Some(json!({"state": "reading"}))
        );
        let fresh = unread_summary(
            None,
            &AccountOutcome::new("a", CostState::Failed, None),
            now(),
            ChronoDuration::zero(),
        );
        assert_eq!(fresh["currency"], json!("USD"));
        assert_eq!(fresh["topServices"], json!([]));
        assert!(!fresh.contains_key("message"));
        assert!(valid_summary(Some(&json!({"state": "other"}))).is_none());
        assert_eq!(resource_key("azure", " /A/B "), "/a/b");
        assert_eq!(resource_key("gcp", " //X "), "//X");
    }

    #[tokio::test]
    async fn cloud_costs_lane_coverage_push_usd_prep_and_retry_helpers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. retry / retry_soon / retry_pending_soon
        let mut s_empty = Map::new();
        retry(&mut s_empty, true, now());
        assert!(!s_empty.contains_key("costsReadAt"));
        let mut s_read = state(json!({"costsReadAt": "2026-12-15T00:00:00.000Z"}));
        retry(&mut s_read, true, now());
        assert!(s_read.contains_key("costsReadAt"));
        let mut s_pend =
            state(json!({"costsPending": {"accounts": ["a"], "at": "2026-12-16T08:00:00.000Z"}}));
        retry(&mut s_pend, false, now());
        assert!(s_pend["costsPending"]["at"].as_str().is_some());

        // 2. prepare_azure_costs with costs kept in USD already, real PG USD-only, real PG non-USD, and closed pool error
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;

        let mut s_in_usd = state(json!({
            "costsReadAt": "2026-12-15T00:00:00.000Z",
            "costsVersion": CLOUD_COSTS_READ_VERSION_BEFORE_USD + 1,
            "azureActualCostsReadAt": {"s1": "2026-12-15T00:00:00.000Z"}
        }));
        prepare_azure_costs(&closed, Uuid::new_v4(), &mut s_in_usd).await;
        assert_eq!(s_in_usd["costsVersion"], json!(CLOUD_COSTS_READ_VERSION));
        assert!(s_in_usd.contains_key("azureActualCostsReadAt"));

        let mut s_err = state(json!({
            "costsReadAt": "2026-12-15T00:00:00.000Z",
            "costsVersion": CLOUD_COSTS_READ_VERSION_BEFORE_USD,
            "azureActualCostsReadAt": {"s1": "2026-12-15T00:00:00.000Z"},
            "azureCostReads": {"s1": {}}
        }));
        prepare_azure_costs(&closed, Uuid::new_v4(), &mut s_err).await;
        assert!(!s_err.contains_key("azureActualCostsReadAt"));

        if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
            let pid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
                   VALUES ($1, 'LaneUsd', $2, 1, NOW(), NOW())"#,
            )
            .bind(pid)
            .bind(format!("lane-usd-{pid}"))
            .execute(&pool)
            .await?;

            // No non-USD accounts -> advances costsVersion without wiping azure state
            let mut s_usd_only = state(json!({
                "costsReadAt": "2026-12-15T00:00:00.000Z",
                "costsVersion": CLOUD_COSTS_READ_VERSION_BEFORE_USD
            }));
            prepare_azure_costs(&pool, pid, &mut s_usd_only).await;
            assert_eq!(s_usd_only["costsVersion"], json!(CLOUD_COSTS_READ_VERSION));

            // Insert EUR CloudAccount -> keeps old version and removes azureCostReads
            sqlx::query(
                r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "costSummary", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'eu-sub', 'azure', 'sub-eu', '{"state":"reading","currency":"EUR"}'::jsonb, 1, NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .execute(&pool)
            .await?;
            let mut s_eur = state(json!({
                "costsReadAt": "2026-12-15T00:00:00.000Z",
                "costsVersion": CLOUD_COSTS_READ_VERSION_BEFORE_USD,
                "azureActualCostsReadAt": {"sub-eu": "2026-12-15T00:00:00.000Z"},
                "azureCostReads": {"sub-eu": {}}
            }));
            prepare_azure_costs(&pool, pid, &mut s_eur).await;
            assert!(!s_eur.contains_key("azureCostReads"));

            // run_costs early exits: unsupported provider, missing ClickHouse, and closed pool load_tagged_resources failure
            let service = std::sync::Arc::new(ou_db_pg::PgService::new(
                std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
                ou_db_pg::PgServiceConfig::default(),
            ));
            let cache: std::sync::Arc<dyn ou_cache::CacheBackend> =
                std::sync::Arc::new(ou_cache::LocalCacheBackend::new(32));
            let deps_no_ch = ou_workers::ExecutorDeps::new(
                pool.clone(),
                std::sync::Arc::clone(&service),
                std::sync::Arc::clone(&cache),
            );
            let clouds = crate::cloud_savings::clouds::Clouds::local(
                "http://127.0.0.1:1",
                crate::cloud_savings::aws::AwsKeys {
                    access_key_id: "k".into(),
                    secret_access_key: "s".into(),
                    session_token: None,
                },
            )?;
            let now = DateTime::parse_from_rfc3339("2026-12-18T12:00:00Z")?.with_timezone(&Utc);
            let bad_prov = crate::cloud_savings::cloud::ConnectionSettings {
                project_id: pid,
                connection_id: Uuid::new_v4(),
                provider: "digitalocean".into(),
                config: Map::new(),
                secrets: Map::new(),
            };
            let lane_other = CostLane {
                deps: &deps_no_ch,
                clouds: &clouds,
                settings: &bad_prov,
                connection_name: "DO",
                accounts: &[],
                read_interval: chrono::Duration::minutes(15),
                base_url: "",
                evaluate_budgets: false,
            };
            let mut st_other = Map::new();
            let budget = || {
                Some(ReadBudget::new(
                    CLOUD_COSTS_MAX_REQUESTS,
                    CLOUD_COSTS_MAX_DURATION,
                ))
            };
            assert!(
                !run_costs(&lane_other, &mut st_other, now, budget())
                    .await
                    .map_err(|e| e.message)?
                    .ran
            );

            let aws_set = crate::cloud_savings::cloud::ConnectionSettings {
                provider: "aws".into(),
                ..bad_prov.clone()
            };
            let lane_no_ch = CostLane {
                settings: &aws_set,
                ..lane_other
            };
            let mut st_no_ch = Map::new();
            let out_no_ch = run_costs(&lane_no_ch, &mut st_no_ch, now, budget())
                .await
                .map_err(|e| e.message)?;
            assert!(!out_no_ch.ran);
            assert!(out_no_ch.warnings.iter().any(|w| w == NO_CLICKHOUSE));

            let mut closed_deps = ou_workers::ExecutorDeps::new(closed, service, cache);
            closed_deps.clickhouse = Some(ou_db_ch::ClickHouseClient::new(
                ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1"),
            )?);
            let lane_closed = CostLane {
                deps: &closed_deps,
                settings: &aws_set,
                ..lane_other
            };
            // The read has no time left for them: they stay due.
            let mut st_late = Map::new();
            let out_late = run_costs(&lane_closed, &mut st_late, now, None)
                .await
                .map_err(|e| e.message)?;
            assert!(!out_late.ran && out_late.warnings.is_empty());
            assert!(st_late.is_empty());

            let mut st_closed = Map::new();
            let out_closed = run_costs(&lane_closed, &mut st_closed, now, budget())
                .await
                .map_err(|e| e.message)?;
            assert!(out_closed.ran);
            assert!(!out_closed.warnings.is_empty());
        }
        Ok(())
    }
}
