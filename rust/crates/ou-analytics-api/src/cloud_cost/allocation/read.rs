//! One read of a cost view (`CloudCostAllocation.read` and `readGroup`), for a window of whole
//! UTC days, both ends included:
//!
//! 1. The view and its groups, in their order, as the person asking may read them, and the
//!    facts their rules need from PostgreSQL: owners, labels, App Platforms.
//! 2. The costs, as they may read them, sorted into the groups by one ClickHouse statement per
//!    question: what each group took by the day or the month, the same for the window before,
//!    and what makes up the unallocated spend.
//! 3. Custom line items, day by day: a group's go to it, an account's go through the rules as
//!    its costs do.
//! 4. The shared groups split across the others, bucket by bucket.

use super::kubernetes::{namespace_weights, read_namespace_shares};
use super::place::{groups_that_never_match, place_cost, CostFacts};
use super::query::{
    platform_resources, read_settings, CostSql, CostSqlPart, TopDimension, SOURCE_COLUMNS,
};
use super::split::{
    add_to, read_shared_percentages, split_shared_groups, BucketAmounts, Interval, LineItem,
    MonthWeights, SharedPercentages, SharedSplit, Split, SplitGroup, MAX_GROUPS_PER_VIEW,
};
use crate::cloud_cost::accounts::{id_text, refused_by_store};
use crate::cloud_cost::days::{
    add_months, day_start, day_text, month_start, previous_window, CostWindow,
};
use crate::cloud_cost::numbers::{locale_compare, round_cost, sum_of};
use crate::cloud_cost::reader::{
    caller_reading_as, json_number, json_text, project_cost_basis, Basis, CloudCostReader,
};
use crate::cloud_cost::rules::{
    apps_need_platform_rows, load_facts, read_apps, read_rules, rule_fields, rule_ids,
    to_app_facts, Facts, Field, PlatformResourceRow, Rule,
};
use crate::cloud_cost::summary::{is_usd, read_summary_currency, totals_currency};
use crate::AnalyticsApiError;
use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, Utc};
use futures::future::try_join_all;
use ou_db_ch::{ClickHouseClient, Statement};
use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::js;
use ou_schema_ir::find_pg_table;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// Inputs for assembling per-group allocation rows.
struct GroupAllocationInputs<'a> {
    groups: &'a [LoadedGroup],
    asked: Option<usize>,
    buckets: &'a [NaiveDate],
    now_figures: &'a Figures,
    previous_figures: Option<&'a Figures>,
    would_match: Option<&'a [f64]>,
    group_services: Option<Vec<AllocationShare>>,
    group_resources: Option<Vec<AllocationShare>>,
    group_accounts: Option<Vec<AllocationShare>>,
}

/// How many of each kind the unallocated spend lists, and a group's page (`CLOUD_COST_TOP_COUNT`).
pub const TOP_COUNT: usize = 10;

/// The most custom line items a read adds.
const MAX_LINE_ITEMS: u32 = 5000;

/// The most groups a read works out what each would match of, were no group above it.
const MAX_GROUPS_OVERLAPPED: usize = 64;

/// What a view the caller cannot find is answered.
pub const VIEW_NOT_FOUND: &str =
    "This cost view was not found. It may have been deleted, or you may not have access to it.";

/// What a group the caller cannot find is answered.
pub const GROUP_NOT_FOUND: &str =
    "This cost group was not found. It may have been deleted, or you may not have access to it.";

/// What a group that its view does not show the caller is answered.
pub const GROUP_NOT_IN_VIEW: &str = "This cost group was not found in its view. It may have been deleted, or you may not have access to it.";

/// A group's tops a read can work out: its services, resources and accounts
/// (`CloudCostGroupTopDimension`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupTop {
    /// Its services.
    Service,
    /// Its resources.
    Resource,
    /// Its accounts.
    Account,
}

/// What a read works out besides every group's figures and the unallocated spend's, which it
/// always reads (`CloudCostAllocationExtras`). Each is one more statement, so a caller that
/// shows none of it leaves it out: a budget compares a group's figures with its amount,
/// nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extras {
    /// The unallocated spend's top services, accounts, tag values and owner teams.
    pub unallocated_tops: bool,
    /// What each group's rules would match were no group above it.
    pub would_match: bool,
    /// The asked group's tops, by these.
    pub group_tops: &'static [GroupTop],
}

impl Extras {
    /// All of it: what a view's page shows.
    pub const ALL: Self = Self {
        unallocated_tops: true,
        would_match: true,
        group_tops: &[GroupTop::Service, GroupTop::Resource, GroupTop::Account],
    };
    /// None of it: the groups' figures alone.
    pub const NONE: Self = Self {
        unallocated_tops: false,
        would_match: false,
        group_tops: &[],
    };
    /// What a group's own page shows: never the unallocated spend's tops.
    pub const GROUP_PAGE: Self = Self {
        unallocated_tops: false,
        ..Self::ALL
    };
    /// A group's figures and its top services: what an alert and a report name.
    pub const GROUP_SERVICES: Self = Self {
        group_tops: &[GroupTop::Service],
        ..Self::NONE
    };
}

/// What is asked of a view (`CloudCostAllocationRequest`).
#[derive(Debug, Clone)]
pub struct AllocationRequest {
    /// The first and last day read.
    pub window: CostWindow,
    /// By the day or the month; by the window's length when not asked.
    pub interval: Option<Interval>,
    /// The currency read; the project's when none is asked.
    pub currency: Option<String>,
    /// The basis read; the project's when none is asked.
    pub basis: Option<Basis>,
    /// Only these accounts' costs; every account's when none is named.
    pub cloud_account_ids: Vec<String>,
    /// The group whose tops are read too.
    pub group_id: Option<String>,
    /// Whether the window before is read too.
    pub compare_with_previous: bool,
    /// What else is worked out.
    pub extras: Extras,
    /// When it is read: the months it weighs end with today.
    pub now: DateTime<Utc>,
}

impl AllocationRequest {
    /// A read of `window`'s figures against the window before, in the project's currency and
    /// on its basis.
    pub fn of(window: CostWindow, now: DateTime<Utc>) -> Self {
        Self {
            window,
            interval: None,
            currency: None,
            basis: None,
            cloud_account_ids: Vec::new(),
            group_id: None,
            compare_with_previous: true,
            extras: Extras::ALL,
            now,
        }
    }
}

/// A service, an account's ID, a resource or a group's ID, with what it came to
/// (`CloudCostAllocationShare`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AllocationShare {
    /// What it is.
    pub key: String,
    /// What it came to.
    pub amount: f64,
}

/// A tag's value, with what carries it came to (`CloudCostAllocationTagShare`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TagShare {
    /// The tag's key.
    pub key: String,
    /// Its value.
    pub value: String,
    /// What carries it came to.
    pub amount: f64,
}

/// What a group is charged (`CloudCostAllocationGroupResult`): what the cloud billed that its
/// rules matched, its line items, and its share of the shared groups, less what it gave away.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupAllocation {
    /// Its ID.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its place among the view's groups.
    pub order: i64,
    /// Whether its costs are split across the others.
    pub is_shared: bool,
    /// How, for a shared group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<SharedSplit>,
    /// The team it is of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// What the cloud billed that its rules matched.
    pub cloud: f64,
    /// Custom line items on it, or on an account whose costs it takes.
    pub line_items: f64,
    /// The shared groups' costs split onto it.
    pub shared_in: f64,
    /// A shared group's own costs, split across the others.
    pub shared_out: f64,
    /// What it is charged: cloud + lineItems + sharedIn - sharedOut.
    pub total: f64,
    /// The window before's total.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_total: Option<f64>,
    /// Its total, bucket by bucket.
    pub series: Vec<f64>,
    /// What its rules match of the cloud spend before earlier groups take their part.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub would_match: Option<f64>,
    /// An earlier group that takes everything its rules could.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub covered_by_group_id: Option<String>,
    /// Where a shared group's costs went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_to: Option<Vec<AllocationShare>>,
    /// Where its shared costs came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_from: Option<Vec<AllocationShare>>,
    /// The services it is charged for most.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_services: Option<Vec<AllocationShare>>,
    /// The resources.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_resources: Option<Vec<AllocationShare>>,
    /// The accounts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_accounts: Option<Vec<AllocationShare>>,
}

/// What no group takes (`CloudCostAllocationUnallocated`), with what it is made of, to start
/// a rule from.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnallocatedSpend {
    /// What the cloud billed.
    pub cloud: f64,
    /// Line items no group takes.
    pub line_items: f64,
    /// Both.
    pub total: f64,
    /// The window before's total.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_total: Option<f64>,
    /// The total, bucket by bucket.
    pub series: Vec<f64>,
    /// Its services, the costliest first.
    pub top_services: Vec<AllocationShare>,
    /// Its accounts.
    pub top_accounts: Vec<AllocationShare>,
    /// Its tag values.
    pub top_tag_values: Vec<TagShare>,
    /// The teams that own its resources.
    pub top_owner_teams: Vec<AllocationShare>,
}

/// What a view allocates in a window (`CloudCostAllocationResult`): the groups' totals and
/// the unallocated total add up to the window's spend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Allocation {
    /// The view.
    pub view_id: String,
    /// Its name.
    pub view_name: String,
    /// The currency every figure is in.
    pub currency: String,
    /// The basis every cloud figure is on: a line item is the same on every basis.
    pub basis: String,
    /// By the day or by the month.
    pub interval: Interval,
    /// The first day read, "2026-11-01".
    pub start: String,
    /// The last day read.
    pub last_day: String,
    /// The window before's first day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_start: Option<String>,
    /// Its last day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_last_day: Option<String>,
    /// Each bucket's first day, in order: what every series is by.
    pub buckets: Vec<String>,
    /// What the cloud billed in the window.
    pub cloud: f64,
    /// The line items.
    pub line_items: f64,
    /// Both.
    pub total: f64,
    /// The window before's total.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_total: Option<f64>,
    /// Each group, in the view's order.
    pub groups: Vec<GroupAllocation>,
    /// What none takes.
    pub unallocated: UnallocatedSpend,
    /// When it was read.
    pub read_at: String,
}

/// A view's group, as a read uses it (`CloudCostLoadedGroup`).
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedGroup {
    /// Its ID, in lower case.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its place among the view's groups, as a person set it.
    pub order: i64,
    /// Whether its costs are split across the others.
    pub is_shared: bool,
    /// How.
    pub split: SharedSplit,
    /// By which percentages.
    pub percentages: SharedPercentages,
    /// The team it is of.
    pub team_id: Option<String>,
    /// The cluster whose namespaces it is split by.
    pub kubernetes_cluster_id: Option<String>,
    /// Its rules: none for a group whose stored rules no longer read.
    pub rules: Vec<Rule>,
}

/// A JSON column as a row holds it: a value, or its text.
fn json_column(row: &PgRow, column: &str) -> Option<Value> {
    match row.get(column) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => serde_json::from_str(text).ok(),
        Some(value) => Some(value.clone()),
    }
}

fn number_column(row: &PgRow, column: &str) -> f64 {
    let number = row.get(column).map_or(0.0, js::to_number);
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

fn day_column(row: &PgRow, column: &str) -> Option<NaiveDate> {
    let text = json_text(row.get(column));
    DateTime::parse_from_rfc3339(&text)
        .map(|moment| moment.with_timezone(&Utc).date_naive())
        .ok()
        .or_else(|| NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok())
}

/// A view's groups in their order, the older first at one number (`toLoadedGroups`).
pub fn to_loaded_groups(mut rows: Vec<PgRow>) -> Vec<LoadedGroup> {
    rows.sort_by(|a, b| {
        number_column(a, "order")
            .total_cmp(&number_column(b, "order"))
            .then_with(|| json_text(a.get("createdAt")).cmp(&json_text(b.get("createdAt"))))
    });
    rows.iter()
        .filter_map(|row| {
            Some(LoadedGroup {
                id: id_text(row.get("_id"))?,
                name: json_text(row.get("name")),
                order: number_column(row, "order") as i64,
                is_shared: row.get("isShared").and_then(Value::as_bool) == Some(true),
                split: row
                    .get("sharedSplit")
                    .and_then(Value::as_str)
                    .and_then(SharedSplit::parse)
                    .unwrap_or_default(),
                percentages: read_shared_percentages(
                    json_column(row, "sharedPercentages").as_ref(),
                )
                .unwrap_or_default(),
                team_id: id_text(row.get("teamId")),
                kubernetes_cluster_id: id_text(row.get("kubernetesClusterId")),
                // A group whose stored rules no longer read takes nothing.
                rules: read_rules(json_column(row, "rules").as_ref()).unwrap_or_default(),
            })
        })
        .collect()
}

/// A custom line item, as a read places it.
#[derive(Debug, Clone)]
struct StoredLineItem {
    item: LineItem,
    cloud_account_id: Option<String>,
    cloud_cost_group_id: Option<String>,
}

fn to_line_item(row: &PgRow) -> StoredLineItem {
    let amount = number_column(row, "amount").abs();
    let is_credit = row.get("kind").and_then(Value::as_str) == Some("Credit");
    StoredLineItem {
        item: LineItem {
            signed_amount: if is_credit { -amount } else { amount },
            is_once: row.get("recurrence").and_then(Value::as_str) == Some("Once"),
            start: day_column(row, "startDate").unwrap_or_default(),
            end: day_column(row, "endDate"),
        },
        cloud_account_id: id_text(row.get("cloudAccountId")),
        cloud_cost_group_id: id_text(row.get("cloudCostGroupId")),
    }
}

/// Where custom line items go, bucket by bucket (`placeLineItems`): a group's to the group,
/// when it is one of this view's; an account's through the rules as its costs go, with its
/// account's cloud and labels and nothing else a cost carries. Group 0 is the unallocated.
fn place_line_items(
    items: &[StoredLineItem],
    groups: &[LoadedGroup],
    window: CostWindow,
    interval: Interval,
    account_providers: &HashMap<String, String>,
    account_labels: &BTreeMap<String, Vec<String>>,
) -> Vec<BucketAmounts> {
    let rules = rules_of(groups);
    let mut amounts = vec![BucketAmounts::new(); groups.len() + 1];
    for stored in items {
        let days = stored.item.days(window);
        if days.is_empty() {
            continue;
        }
        let placements: Vec<(usize, f64)> = if let Some(group_id) = &stored.cloud_cost_group_id {
            // A line item of another view's group is not this view's.
            match groups.iter().position(|group| group.id == *group_id) {
                Some(place) => vec![(place + 1, 1.0)],
                None => continue,
            }
        } else if let Some(account_id) = &stored.cloud_account_id {
            let facts = CostFacts {
                cloud_account_id: account_id.clone(),
                provider: account_providers
                    .get(account_id)
                    .cloned()
                    .unwrap_or_default(),
                label_ids: account_labels.get(account_id).cloned().unwrap_or_default(),
                ..CostFacts::default()
            };
            place_cost(&rules, &facts)
                .iter()
                .map(|part| (part.group.map_or(0, |place| place + 1), part.share))
                .collect()
        } else {
            vec![(0, 1.0)]
        };
        for (day, amount) in days {
            for (number, share) in &placements {
                if let Some(group) = amounts.get_mut(*number) {
                    add_to(group, interval.bucket(day), amount * share);
                }
            }
        }
    }
    amounts
}

fn rules_of(groups: &[LoadedGroup]) -> Vec<&[Rule]> {
    groups.iter().map(|group| group.rules.as_slice()).collect()
}

/// A list's top entries (`topCloudCostShares`): the largest first, none that rounds to nothing.
fn top_shares(
    amounts: impl IntoIterator<Item = (String, f64)>,
    count: usize,
) -> Vec<AllocationShare> {
    let mut shares: Vec<AllocationShare> = amounts
        .into_iter()
        .map(|(key, amount)| AllocationShare {
            key,
            amount: round_cost(amount),
        })
        .filter(|share| share.amount.abs() >= 0.005)
        .collect();
    shares.sort_by(|a, b| {
        b.amount
            .total_cmp(&a.amount)
            .then_with(|| a.key.cmp(&b.key))
    });
    shares.truncate(count);
    shares
}

fn total_of(amounts: Option<&BucketAmounts>) -> f64 {
    sum_of(amounts.into_iter().flat_map(BTreeMap::values).copied())
}

fn amount_in(amounts: Option<&BucketAmounts>, bucket: NaiveDate) -> f64 {
    amounts
        .and_then(|amounts| amounts.get(&bucket))
        .copied()
        .unwrap_or(0.0)
}

/// A window's figures: what the cloud billed and the line items, by group (0: the
/// unallocated), and how the shared groups were split, by each group's place.
#[derive(Debug, Clone)]
struct Figures {
    cloud: Vec<BucketAmounts>,
    items: Vec<BucketAmounts>,
    cloud_split: Split,
    item_split: Split,
}

impl Figures {
    /// The window's figures after the split (`settle`).
    fn settle(
        groups: &[SplitGroup<'_>],
        cloud: Vec<BucketAmounts>,
        items: Vec<BucketAmounts>,
        month_spend: &MonthWeights,
    ) -> Self {
        let split = |amounts: &[BucketAmounts]| {
            split_shared_groups(groups, amounts.get(1..).unwrap_or_default(), month_spend)
        };
        Self {
            cloud_split: split(&cloud),
            item_split: split(&items),
            cloud,
            items,
        }
    }

    fn shared_in(&self, place: usize) -> f64 {
        total_of(self.cloud_split.received.get(place))
            + total_of(self.item_split.received.get(place))
    }

    fn shared_out(&self, place: usize) -> f64 {
        total_of(self.cloud_split.given.get(place)) + total_of(self.item_split.given.get(place))
    }

    /// What a group is charged.
    fn charge(&self, place: usize) -> f64 {
        total_of(self.cloud.get(place + 1))
            + total_of(self.items.get(place + 1))
            + self.shared_in(place)
            - self.shared_out(place)
    }

    /// What a group is charged in one bucket.
    fn charge_in(&self, place: usize, bucket: NaiveDate) -> f64 {
        amount_in(self.cloud.get(place + 1), bucket)
            + amount_in(self.items.get(place + 1), bucket)
            + amount_in(self.cloud_split.received.get(place), bucket)
            + amount_in(self.item_split.received.get(place), bucket)
            - amount_in(self.cloud_split.given.get(place), bucket)
            - amount_in(self.item_split.given.get(place), bucket)
    }

    /// Every group's amounts and the unallocated's together.
    fn whole(amounts: &[BucketAmounts]) -> f64 {
        sum_of(amounts.iter().map(|group| total_of(Some(group))))
    }

    /// What the shared group at `from` gave each other group.
    fn shared_to(&self, from: usize) -> BTreeMap<usize, f64> {
        let mut to: BTreeMap<usize, f64> = BTreeMap::new();
        for split in [&self.cloud_split, &self.item_split] {
            for (target, amount) in split.shared_to.get(from).into_iter().flatten() {
                *to.entry(*target).or_insert(0.0) += amount;
            }
        }
        to
    }
}

/// Reads a project's cost views as one person - or, as root, the server - may read them.
#[derive(Clone)]
pub struct AllocationReader<'a> {
    client: &'a ClickHouseClient,
    pool: &'a PgPool,
    props: &'a InteractionProps,
    project_id: Uuid,
    store: Arc<PgService>,
}

impl std::fmt::Debug for AllocationReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AllocationReader")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl<'a> AllocationReader<'a> {
    /// Reads `project_id`'s views, groups, line items and costs as `props` may.
    pub fn new(
        client: &'a ClickHouseClient,
        pool: &'a PgPool,
        props: &'a InteractionProps,
        project_id: Uuid,
    ) -> Self {
        Self {
            client,
            pool,
            props,
            project_id,
            store: Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::without_key(),
            )),
        }
    }

    /// The rows of a table the caller may read, of the project.
    async fn rows_of(
        &self,
        table: &str,
        query: Value,
        select: &[&str],
        sort: Option<&str>,
        limit: u32,
        props: &InteractionProps,
    ) -> Result<Vec<PgRow>, AnalyticsApiError> {
        let descriptor = find_pg_table(table).ok_or_else(|| {
            AnalyticsApiError::Internal(format!("{table} missing from Schema-IR"))
        })?;
        let mut query = query.as_object().cloned().unwrap_or_default();
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        let select: Map<String, Value> = select
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let sort: Option<Map<String, Value>> =
            sort.map(|column| Map::from_iter([(column.to_string(), json!("ASC"))]));
        Ok(self
            .store
            .find_by(
                descriptor,
                query,
                Some(&select),
                sort.as_ref(),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(refused_by_store)?
            .rows)
    }

    /// A view's groups in their order, as the caller may read them.
    pub async fn groups_of(&self, view_id: &str) -> Result<Vec<LoadedGroup>, AnalyticsApiError> {
        let rows = self
            .rows_of(
                "CloudCostGroup",
                json!({ "cloudCostViewId": view_id }),
                &[
                    "_id",
                    "name",
                    "order",
                    "rules",
                    "isShared",
                    "sharedSplit",
                    "sharedPercentages",
                    "teamId",
                    "kubernetesClusterId",
                    "createdAt",
                ],
                Some("order"),
                MAX_GROUPS_PER_VIEW as u32,
                self.props,
            )
            .await?;
        Ok(to_loaded_groups(rows))
    }

    /// The view a group the caller may read is in.
    pub async fn view_of_group(&self, group_id: &str) -> Result<String, AnalyticsApiError> {
        self.rows_of(
            "CloudCostGroup",
            json!({ "_id": group_id }),
            &["_id", "cloudCostViewId"],
            None,
            1,
            self.props,
        )
        .await?
        .first()
        .and_then(|row| id_text(row.get("cloudCostViewId")))
        .ok_or_else(|| AnalyticsApiError::NotFound(GROUP_NOT_FOUND.to_string()))
    }

    /// The currency the project's costs are in (`getProjectCurrency`): the one most of its
    /// accounts are billed in, or US dollars where their clouds convert enough of them.
    pub async fn project_currency(&self) -> Result<String, AnalyticsApiError> {
        let summaries = self
            .rows_of(
                "CloudAccount",
                json!({}),
                &["_id", "costSummary"],
                None,
                1000,
                &InteractionProps::root(),
            )
            .await?;
        let currencies: Vec<_> = summaries
            .iter()
            .filter_map(|row| read_summary_currency(json_column(row, "costSummary").as_ref()))
            .collect();
        Ok(totals_currency(currencies.iter()).to_uppercase())
    }

    /// ` FROM CloudCostV1 WHERE ...`: the project's costs in a currency and of some accounts
    /// (every one when none is named), over a window, as the caller may read them.
    pub async fn costs_from(
        &self,
        window: CostWindow,
        currency: &str,
        cloud_account_ids: &[String],
        column: &str,
    ) -> Result<Statement, AnalyticsApiError> {
        let caller = caller_reading_as(self.props, self.pool).await?;
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        // In US dollars, every cost's dollars; in any other currency, the costs billed in it.
        if !is_usd(currency) {
            query.insert("currency".to_string(), json!(currency));
        }
        match cloud_account_ids {
            [] => {}
            [only] => {
                query.insert("cloudAccountId".to_string(), json!(only));
            }
            several => {
                query.insert(
                    "cloudAccountId".to_string(),
                    json!({ "_type": "Includes", "value": several }),
                );
            }
        }
        let mut columns: Vec<String> = SOURCE_COLUMNS.iter().map(ToString::to_string).collect();
        columns.push(column.to_string());
        CloudCostReader::new(self.client, &caller).scoped_statement(
            query,
            day_start(window.start),
            day_start(window.last_day),
            &columns,
        )
    }

    /// The rows of a read of costs.
    pub async fn cost_rows(&self, statement: &Statement) -> Result<Vec<Value>, AnalyticsApiError> {
        Ok(self
            .client
            .query_statement_json_values(statement, &read_settings())
            .await?)
    }

    /// Everything the groups' rules read that the costs do not carry
    /// (`CloudCostAllocationFacts.load`): owner teams, labels, App Platforms environments, and
    /// the resources each named app is billed under, found in the costs `from` reads.
    pub async fn facts_of(
        &self,
        rules: &[Rule],
        from: &Statement,
    ) -> Result<Facts, AnalyticsApiError> {
        let stored = |error: sqlx::Error| {
            AnalyticsApiError::Internal(format!("reading what a cost view's rules name: {error}"))
        };
        let mut facts = load_facts(self.pool, self.project_id, rules)
            .await
            .map_err(stored)?;
        if !rule_fields(rules).contains(&Field::App) {
            return Ok(facts);
        }
        let apps = read_apps(self.pool, self.project_id, &rule_ids(rules, Field::App))
            .await
            .map_err(stored)?;
        let rows = if apps_need_platform_rows(&apps, &facts.environments) {
            self.cost_rows(&platform_resources(from))
                .await?
                .iter()
                .map(|row| PlatformResourceRow {
                    account_id: json_text(row.get("accountId")),
                    region: json_text(row.get("region")),
                    service: json_text(row.get("service")),
                    resource_id: json_text(row.get("resourceId")),
                })
                .collect()
        } else {
            Vec::new()
        };
        facts.apps = to_app_facts(&apps, &facts.environments, &rows);
        Ok(facts)
    }

    /// The rows of every part of a read, one after the other.
    async fn rows_of_parts(
        &self,
        parts: &[CostSqlPart],
        statement: impl Fn(&CostSqlPart) -> Statement,
    ) -> Result<Vec<Value>, AnalyticsApiError> {
        let statements: Vec<Statement> = parts.iter().map(statement).collect();
        let rows =
            try_join_all(statements.iter().map(|statement| self.cost_rows(statement))).await?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// What each group took, bucket by bucket; group 0 is the unallocated spend (`readAmounts`).
    async fn amounts(
        &self,
        parts: &[CostSqlPart],
        group_count: usize,
        window: CostWindow,
        interval: Interval,
    ) -> Result<Vec<BucketAmounts>, AnalyticsApiError> {
        let mut amounts = vec![BucketAmounts::new(); group_count + 1];
        for row in self
            .rows_of_parts(parts, |part| part.amounts(window, interval))
            .await?
        {
            let number = json_number(row.get("groupNumber")) as usize;
            let bucket = NaiveDate::parse_from_str(&json_text(row.get("bucket")), "%Y-%m-%d").ok();
            if let (Some(group), Some(bucket)) = (amounts.get_mut(number), bucket) {
                add_to(group, bucket, json_number(row.get("amount")));
            }
        }
        Ok(amounts)
    }

    /// What each group's rules match before earlier groups take their part (`readWouldMatch`).
    async fn would_match(
        &self,
        parts: &[CostSqlPart],
        group_count: usize,
        window: CostWindow,
    ) -> Result<Vec<f64>, AnalyticsApiError> {
        let rows = self
            .rows_of_parts(parts, |part| part.would_match(window))
            .await?;
        Ok((1..=group_count)
            .map(|number| {
                let column = format!("wouldMatch{number}");
                sum_of(rows.iter().map(|row| json_number(row.get(&column))))
            })
            .collect())
    }

    /// The costliest of one kind in a group's costs (`readTop`); each part of a read in parts
    /// gives more of its own, so the merge stays right.
    async fn top(
        &self,
        parts: &[CostSqlPart],
        window: CostWindow,
        group_number: usize,
        dimension: TopDimension,
    ) -> Result<Vec<AllocationShare>, AnalyticsApiError> {
        let limit = if parts.len() > 1 {
            TOP_COUNT * 5
        } else {
            TOP_COUNT
        };
        let mut totals: BTreeMap<String, f64> = BTreeMap::new();
        for row in self
            .rows_of_parts(parts, |part| {
                part.top(window, group_number, dimension, limit)
            })
            .await?
        {
            *totals.entry(json_text(row.get("key"))).or_insert(0.0) +=
                json_number(row.get("amount"));
        }
        Ok(top_shares(totals, TOP_COUNT))
    }

    /// The tag values the unallocated spend carries, the costliest first (`readTopTagValues`).
    async fn top_tag_values(
        &self,
        parts: &[CostSqlPart],
        window: CostWindow,
    ) -> Result<Vec<TagShare>, AnalyticsApiError> {
        let limit = TOP_COUNT * if parts.len() > 1 { 5 } else { 2 };
        let mut totals: BTreeMap<(String, String), f64> = BTreeMap::new();
        for row in self
            .rows_of_parts(parts, |part| part.top_tag_values(window, 0, limit))
            .await?
        {
            let tag = (json_text(row.get("tagKey")), json_text(row.get("tagValue")));
            *totals.entry(tag).or_insert(0.0) += json_number(row.get("amount"));
        }
        let mut shares: Vec<TagShare> = totals
            .into_iter()
            .map(|((key, value), amount)| TagShare {
                key,
                value,
                amount: round_cost(amount),
            })
            .filter(|share| share.amount.abs() >= 0.005)
            .collect();
        shares.sort_by(|a, b| {
            b.amount
                .total_cmp(&a.amount)
                .then_with(|| locale_compare(&a.key, &b.key))
                .then_with(|| locale_compare(&a.value, &b.value))
        });
        shares.truncate(TOP_COUNT * 2);
        Ok(shares)
    }

    /// A Kubernetes split's weights, by the place of the shared group they are of.
    async fn kubernetes_weights(
        &self,
        groups: &[LoadedGroup],
        window: CostWindow,
    ) -> Result<BTreeMap<usize, MonthWeights>, AnalyticsApiError> {
        let rules = rules_of(groups);
        // The labels the view's rules read: a namespace's are read as a cost's tags.
        let mut label_keys: Vec<String> = Vec::new();
        for key in rules
            .iter()
            .flat_map(|rules| rules.iter())
            .flat_map(|rule| &rule.conditions)
            .filter(|condition| condition.field == Field::Tag)
            .filter_map(|condition| condition.key.as_ref())
        {
            if !label_keys.contains(key) {
                label_keys.push(key.clone());
            }
        }
        let mut weights = BTreeMap::new();
        for (place, group) in groups.iter().enumerate() {
            let Some(cluster_id) = group
                .kubernetes_cluster_id
                .as_ref()
                .filter(|_| group.is_shared && group.split == SharedSplit::Kubernetes)
            else {
                continue;
            };
            let shares = read_namespace_shares(
                self.client,
                self.pool,
                self.props,
                &self.project_id.to_string(),
                cluster_id,
                window,
                &label_keys,
            )
            .await?;
            weights.insert(
                place,
                namespace_weights(
                    &shares,
                    &rules,
                    |group| groups.get(group).is_some_and(|group| group.is_shared),
                    cluster_id,
                ),
            );
        }
        Ok(weights)
    }

    /// The custom line items of a read, in its currency, as the caller may read them: of some
    /// accounts, those accounts' and no group's.
    async fn line_items(
        &self,
        currency: &str,
        cloud_account_ids: &[String],
    ) -> Result<Vec<StoredLineItem>, AnalyticsApiError> {
        let rows = self
            .rows_of(
                "CloudCostLineItem",
                json!({ "currency": currency }),
                &[
                    "_id",
                    "kind",
                    "amount",
                    "recurrence",
                    "startDate",
                    "endDate",
                    "cloudAccountId",
                    "cloudCostGroupId",
                ],
                None,
                MAX_LINE_ITEMS,
                self.props,
            )
            .await?;
        Ok(rows
            .iter()
            .map(to_line_item)
            .filter(|stored| {
                cloud_account_ids.is_empty()
                    || stored.cloud_account_id.as_ref().is_some_and(|account| {
                        cloud_account_ids
                            .iter()
                            .any(|asked| asked.eq_ignore_ascii_case(account))
                    })
            })
            .collect())
    }

    /// Each account's cloud, by its ID, when a line item is on one.
    async fn account_providers(
        &self,
        items: &[StoredLineItem],
    ) -> Result<HashMap<String, String>, AnalyticsApiError> {
        if items.iter().all(|stored| stored.cloud_account_id.is_none()) {
            return Ok(HashMap::new());
        }
        Ok(self
            .rows_of(
                "CloudAccount",
                json!({}),
                &["_id", "provider"],
                None,
                1000,
                &InteractionProps::root(),
            )
            .await?
            .iter()
            .filter_map(|row| {
                Some((
                    id_text(row.get("_id"))?,
                    json_text(row.get("provider")).to_lowercase(),
                ))
            })
            .collect())
    }

    fn build_group_allocations(input: GroupAllocationInputs<'_>) -> Vec<GroupAllocation> {
        let GroupAllocationInputs {
            groups,
            asked,
            buckets,
            now_figures,
            previous_figures,
            would_match,
            mut group_services,
            mut group_resources,
            mut group_accounts,
        } = input;
        let count = groups.len();
        let covered_by = groups_that_never_match(&rules_of(groups));
        let id_of = |place: usize| groups.get(place).map(|group| group.id.clone());
        groups
            .iter()
            .enumerate()
            .map(|(place, group)| {
                let shared_to = group.is_shared.then(|| {
                    top_shares(
                        now_figures
                            .shared_to(place)
                            .into_iter()
                            .filter_map(|(target, amount)| Some((id_of(target)?, amount))),
                        MAX_GROUPS_PER_VIEW,
                    )
                });
                let shared_from = if group.is_shared {
                    None
                } else {
                    let from = top_shares(
                        (0..count).filter_map(|shared| {
                            let amount = now_figures.shared_to(shared).get(&place).copied()?;
                            Some((id_of(shared)?, amount))
                        }),
                        MAX_GROUPS_PER_VIEW,
                    );
                    (!from.is_empty()).then_some(from)
                };
                let is_asked = asked == Some(place);
                GroupAllocation {
                    id: group.id.clone(),
                    name: group.name.clone(),
                    order: group.order,
                    is_shared: group.is_shared,
                    split: group.is_shared.then_some(group.split),
                    team_id: group.team_id.clone(),
                    cloud: round_cost(total_of(now_figures.cloud.get(place + 1))),
                    line_items: round_cost(total_of(now_figures.items.get(place + 1))),
                    shared_in: round_cost(now_figures.shared_in(place)),
                    shared_out: round_cost(now_figures.shared_out(place)),
                    total: round_cost(now_figures.charge(place)),
                    previous_total: previous_figures
                        .map(|figures| round_cost(figures.charge(place))),
                    series: buckets
                        .iter()
                        .map(|bucket| round_cost(now_figures.charge_in(place, *bucket)))
                        .collect(),
                    would_match: would_match
                        .map(|sums| round_cost(sums.get(place).copied().unwrap_or(0.0))),
                    covered_by_group_id: covered_by.get(&place).and_then(|by| id_of(*by)),
                    shared_to,
                    shared_from,
                    top_services: is_asked.then(|| group_services.take()).flatten(),
                    top_resources: is_asked.then(|| group_resources.take()).flatten(),
                    top_accounts: is_asked.then(|| group_accounts.take()).flatten(),
                }
            })
            .collect()
    }

    /// What a view allocates in a window (`CloudCostAllocation.read`).
    pub async fn read(
        &self,
        view_id: &str,
        request: &AllocationRequest,
    ) -> Result<Allocation, AnalyticsApiError> {
        let view = self
            .rows_of(
                "CloudCostView",
                json!({ "_id": view_id }),
                &["_id", "name"],
                None,
                1,
                self.props,
            )
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| AnalyticsApiError::NotFound(VIEW_NOT_FOUND.to_string()))?;
        let groups = self.groups_of(view_id).await?;
        let asked = match &request.group_id {
            None => None,
            Some(asked) => Some(
                groups
                    .iter()
                    .position(|group| group.id.eq_ignore_ascii_case(asked))
                    .ok_or_else(|| AnalyticsApiError::NotFound(GROUP_NOT_IN_VIEW.to_string()))?,
            ),
        };

        let currency = match &request.currency {
            Some(currency) => currency.trim().to_uppercase(),
            None => self.project_currency().await?,
        };
        if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err(AnalyticsApiError::BadData(
                "The currency must be a three-letter code such as USD or EUR.".to_string(),
            ));
        }
        let basis = match request.basis {
            Some(basis) => basis,
            None => project_cost_basis(self.pool, &self.project_id.to_string()).await?,
        };

        let window = request.window;
        let interval = Interval::of(window, request.interval);
        let previous = request
            .compare_with_previous
            .then(|| previous_window(window));
        // What the read covers: both windows, and the whole of every month they touch up to
        // today - a proportional split weighs each bucket by its month's spend, so a day's
        // split never depends on the window asked.
        let month_end = add_months(month_start(window.last_day), 1) - Duration::days(1);
        let covered = CostWindow {
            start: month_start(
                previous.map_or(window.start, |previous| previous.start.min(window.start)),
            ),
            last_day: window.last_day.max(month_end.min(request.now.date_naive())),
        };

        let column = basis.column(&currency);
        let from = self
            .costs_from(covered, &currency, &request.cloud_account_ids, column)
            .await?;
        let rules: Vec<Rule> = groups
            .iter()
            .flat_map(|group| group.rules.iter().cloned())
            .collect();
        let facts = self.facts_of(&rules, &from).await?;
        let splits_by_owner = facts.splits_by_owner;
        let account_labels = facts.account_labels.clone();
        let parts = CostSql {
            from,
            groups: groups.iter().map(|group| group.rules.clone()).collect(),
            facts,
            column,
        }
        .parts();

        let count = groups.len();
        let extras = request.extras;
        let weighs_by_month = groups
            .iter()
            .any(|group| group.is_shared && group.split == SharedSplit::Proportional);
        let asks_would_match = extras.would_match && count > 0 && count <= MAX_GROUPS_OVERLAPPED;
        let none = || vec![BucketAmounts::new(); count + 1];
        let unallocated_top = |dimension: TopDimension, is_asked: bool| {
            let parts = &parts;
            async move {
                if extras.unallocated_tops && is_asked {
                    self.top(parts, window, 0, dimension).await
                } else {
                    Ok(Vec::new())
                }
            }
        };
        let group_top = |top: GroupTop, dimension: TopDimension| {
            let parts = &parts;
            async move {
                match asked.filter(|_| extras.group_tops.contains(&top)) {
                    Some(place) => self
                        .top(parts, window, place + 1, dimension)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            }
        };
        let (window_cloud, previous_cloud, month_cloud, would_match) = tokio::try_join!(
            self.amounts(&parts, count, window, interval),
            async {
                match previous {
                    Some(previous) => self.amounts(&parts, count, previous, Interval::Month).await,
                    None => Ok(none()),
                }
            },
            async {
                if weighs_by_month {
                    self.amounts(&parts, count, covered, Interval::Month).await
                } else {
                    Ok(none())
                }
            },
            async {
                if asks_would_match {
                    self.would_match(&parts, count, window).await.map(Some)
                } else {
                    Ok(None)
                }
            },
        )?;
        let (top_services, top_accounts, top_tag_values, top_owner_teams) = tokio::try_join!(
            unallocated_top(TopDimension::Service, true),
            unallocated_top(TopDimension::Account, true),
            async {
                if extras.unallocated_tops {
                    self.top_tag_values(&parts, window).await
                } else {
                    Ok(Vec::new())
                }
            },
            unallocated_top(TopDimension::OwnerTeam, splits_by_owner),
        )?;
        let (group_services, group_resources, group_accounts) = tokio::try_join!(
            group_top(GroupTop::Service, TopDimension::Service),
            group_top(GroupTop::Resource, TopDimension::Resource),
            group_top(GroupTop::Account, TopDimension::Account),
        )?;

        // The months' cloud spend of each group: what a proportional split weighs.
        let mut month_spend = MonthWeights::new();
        for (place, by_month) in month_cloud.iter().skip(1).enumerate() {
            for (month, amount) in by_month {
                *month_spend
                    .entry(*month)
                    .or_default()
                    .entry(place)
                    .or_insert(0.0) += amount;
            }
        }
        let kubernetes = self.kubernetes_weights(&groups, covered).await?;
        let items = self
            .line_items(&currency, &request.cloud_account_ids)
            .await?;
        let providers = self.account_providers(&items).await?;
        let place_items = |window: CostWindow, interval: Interval| {
            place_line_items(
                &items,
                &groups,
                window,
                interval,
                &providers,
                &account_labels,
            )
        };
        let split_groups: Vec<SplitGroup<'_>> = groups
            .iter()
            .enumerate()
            .map(|(place, group)| SplitGroup {
                id: &group.id,
                is_shared: group.is_shared,
                split: group.split,
                percentages: &group.percentages,
                kubernetes_weights: kubernetes.get(&place),
            })
            .collect();
        let now_figures = Figures::settle(
            &split_groups,
            window_cloud,
            place_items(window, interval),
            &month_spend,
        );
        let previous_figures = previous.map(|previous| {
            Figures::settle(
                &split_groups,
                previous_cloud,
                place_items(previous, Interval::Month),
                &month_spend,
            )
        });

        let buckets = interval.buckets(window);
        let results = Self::build_group_allocations(GroupAllocationInputs {
            groups: &groups,
            asked,
            buckets: &buckets,
            now_figures: &now_figures,
            previous_figures: previous_figures.as_ref(),
            would_match: would_match.as_deref(),
            group_services,
            group_resources,
            group_accounts,
        });

        let cloud = Figures::whole(&now_figures.cloud);
        let line_items = Figures::whole(&now_figures.items);
        let unallocated_cloud = total_of(now_figures.cloud.first());
        let unallocated_items = total_of(now_figures.items.first());
        Ok(Allocation {
            view_id: id_text(view.get("_id")).unwrap_or_else(|| view_id.to_lowercase()),
            view_name: json_text(view.get("name")),
            currency,
            basis: basis.as_str().to_string(),
            interval,
            start: day_text(window.start),
            last_day: day_text(window.last_day),
            previous_start: previous.map(|previous| day_text(previous.start)),
            previous_last_day: previous.map(|previous| day_text(previous.last_day)),
            buckets: buckets.iter().map(|bucket| day_text(*bucket)).collect(),
            cloud: round_cost(cloud),
            line_items: round_cost(line_items),
            total: round_cost(cloud + line_items),
            previous_total: previous_figures.as_ref().map(|figures| {
                round_cost(Figures::whole(&figures.cloud) + Figures::whole(&figures.items))
            }),
            groups: results,
            unallocated: UnallocatedSpend {
                cloud: round_cost(unallocated_cloud),
                line_items: round_cost(unallocated_items),
                total: round_cost(unallocated_cloud + unallocated_items),
                previous_total: previous_figures.as_ref().map(|figures| {
                    round_cost(total_of(figures.cloud.first()) + total_of(figures.items.first()))
                }),
                series: buckets
                    .iter()
                    .map(|bucket| {
                        round_cost(
                            amount_in(now_figures.cloud.first(), *bucket)
                                + amount_in(now_figures.items.first(), *bucket),
                        )
                    })
                    .collect(),
                top_services,
                top_accounts,
                top_tag_values,
                top_owner_teams,
            },
            read_at: request.now.to_rfc3339_opts(SecondsFormat::Millis, true),
        })
    }

    /// One group's spend in a window (`readGroup`): its view read with the group asked for,
    /// and the group's own entry - what a budget compares with its amount, and a report sends
    /// to its team.
    pub async fn read_group(
        &self,
        group_id: &str,
        request: &AllocationRequest,
    ) -> Result<(Allocation, GroupAllocation), AnalyticsApiError> {
        let view_id = self.view_of_group(group_id).await?;
        let request = AllocationRequest {
            group_id: Some(group_id.to_string()),
            ..request.clone()
        };
        let allocation = self.read(&view_id, &request).await?;
        let group = allocation
            .groups
            .iter()
            .find(|group| group.id.eq_ignore_ascii_case(group_id))
            .cloned()
            .ok_or_else(|| AnalyticsApiError::NotFound(GROUP_NOT_IN_VIEW.to_string()))?;
        Ok((allocation, group))
    }
}
