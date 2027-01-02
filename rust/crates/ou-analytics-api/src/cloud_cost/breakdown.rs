//! Where the money goes (`Types/Cloud/CloudCostBreakdowns` and
//! `CloudCostBreakdownAnswer`): a period's spend by service, Region,
//! account, resource, App Platforms environment or app, a tag's value or a
//! cost view's groups, with the period before beside it - what `POST /cloud-cost/breakdown` and
//! `oneuptime cloud-cost breakdown` answer, and what a scheduled report
//! compares.

use super::accounts::{accounts_currency, read_cost_accounts, CostAccount};
use super::allocation::{Allocation, AllocationReader, AllocationRequest, Extras};
use super::csv::{breakdown_csv, comparison_csv, CsvContext, FileName};
use super::days::{
    breakdown_period_window, day_text, previous_window, to_window, BreakdownPeriod, CostWindow,
};
use super::numbers::{locale_compare, round_cost, sum_of};
use super::platforms::{
    assign_to_apps, assign_to_environments, has_elastic_beanstalk, read_platform_lists,
    PlatformCostRow, PlatformLists, TaggedCostRow, CLOUD_PLATFORM_ALL_BILLED_SERVICES,
    ELASTIC_BEANSTALK_ENVIRONMENT_TAG,
};
use super::reader::{project_cost_basis, Basis, CloudCostReader, CostScope};
use crate::AnalyticsApiError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_ch::has_year_of_four_digits;
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// The smallest amount a list shows: anything less rounds to nothing
/// (`CLOUD_COST_SHARE_MIN`).
pub const CLOUD_COST_SHARE_MIN: f64 = 0.005;

/// What a breakdown is by (`CloudCostDimension`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dimension {
    /// The service billed.
    Service,
    /// The Region.
    Region,
    /// The OneUptime account.
    CloudAccountId,
    /// The resource billed.
    ResourceId,
    /// The App Platforms environment.
    Environment,
    /// The App Platforms app.
    App,
    /// A tag's value.
    Tag,
    /// A cost view's groups.
    Group,
}

impl Dimension {
    /// The breakdown `by` names, as a person writes it (`BY_NAMES`).
    pub fn from_by(text: &str) -> Option<Self> {
        Some(match text {
            "service" | "services" => Self::Service,
            "region" | "regions" => Self::Region,
            "account" | "accounts" | "cloudaccountid" => Self::CloudAccountId,
            "resource" | "resources" | "resourceid" => Self::ResourceId,
            "environment" | "environments" => Self::Environment,
            "app" | "apps" => Self::App,
            "tag" | "tags" => Self::Tag,
            "group" | "groups" | "cost-group" | "cost-groups" | "costgroup" => Self::Group,
            _ => return None,
        })
    }

    /// The dimension as an answer names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Region => "region",
            Self::CloudAccountId => "cloudAccountId",
            Self::ResourceId => "resourceId",
            Self::Environment => "environment",
            Self::App => "app",
            Self::Tag => "tag",
            Self::Group => "group",
        }
    }

    /// The first column of its CSV (`CLOUD_COST_CSV_DIMENSION_COLUMNS`).
    pub const fn csv_column(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Region => "region",
            Self::CloudAccountId => "account",
            Self::ResourceId => "resource",
            Self::Environment => "environment",
            Self::App => "app",
            Self::Tag => "tag_value",
            Self::Group => "cost_group",
        }
    }

    /// The column of the costs a breakdown by it reads, for the four that are one.
    pub const fn column(self) -> Option<&'static str> {
        match self {
            Self::Service => Some("service"),
            Self::Region => Some("region"),
            Self::CloudAccountId => Some("cloudAccountId"),
            Self::ResourceId => Some("resourceId"),
            _ => None,
        }
    }
}

/// What a breakdown leaves out of its list (`CloudCostRestKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RestKind {
    /// What is in no App Platforms environment.
    NotInEnvironment,
    /// What an environment is billed that is no one app's.
    NotOneApp,
    /// The costs without the tag.
    WithoutTag,
    /// What no group of a cost view takes.
    NotInGroup,
}

impl RestKind {
    /// The kind as an answer names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotInEnvironment => "not-in-environment",
            Self::NotOneApp => "not-one-app",
            Self::WithoutTag => "without-tag",
            Self::NotInGroup => "not-in-group",
        }
    }

    /// What a row of it is called (`CLOUD_COST_CSV_REST_NAMES`).
    pub const fn csv_name(self) -> &'static str {
        match self {
            Self::NotInEnvironment => "Not in an App Platforms environment",
            Self::NotOneApp => "Billed to an environment as a whole",
            Self::WithoutTag => "Without the tag",
            Self::NotInGroup => "Unallocated",
        }
    }
}

/// A share of a period's spend.
#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    /// The service, Region, account, resource, environment, app or tag value.
    pub key: String,
    /// What it cost.
    pub amount: f64,
}

/// A part of the spend a list leaves out.
#[derive(Debug, Clone, PartialEq)]
pub struct Rest {
    /// What it is.
    pub kind: RestKind,
    /// What it cost.
    pub amount: f64,
}

/// A share in a period and the one before.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparedShare {
    /// Its key.
    pub key: String,
    /// What it cost in the period.
    pub amount: f64,
    /// What it cost in the period before.
    pub previous_amount: f64,
}

/// A part of the rest in a period and the one before.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparedRest {
    /// What it is.
    pub kind: RestKind,
    /// What it cost in the period.
    pub amount: f64,
    /// What it cost in the period before.
    pub previous_amount: f64,
}

/// A period's spend broken down (`CloudCostBreakdownResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Breakdown {
    /// What the list shows, the costliest first.
    pub shares: Vec<Share>,
    /// What it leaves out.
    pub rest: Vec<Rest>,
    /// The period's spend: the shares and the rest.
    pub total: f64,
}

/// Two breakdowns of one dimension as one (`CloudCostBreakdownComparison`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Comparison {
    /// Every key either period has.
    pub shares: Vec<ComparedShare>,
    /// Every part of the rest either period has.
    pub rest: Vec<ComparedRest>,
    /// The period's spend.
    pub total: f64,
    /// The period before's.
    pub previous_total: f64,
}

/// Shares as a breakdown lists them: the costliest first, by key on a tie,
/// and none that rounds to nothing (`sortCloudCostShares`).
pub fn sort_shares(shares: Vec<Share>) -> Vec<Share> {
    let mut shares: Vec<Share> = shares
        .into_iter()
        .filter(|share| share.amount.abs() >= CLOUD_COST_SHARE_MIN)
        .collect();
    shares.sort_by(|a, b| {
        b.amount
            .total_cmp(&a.amount)
            .then_with(|| locale_compare(&a.key, &b.key))
    });
    shares
}

/// Amounts by key as shares, in the order a breakdown lists them.
fn shares_of(amounts: Vec<(String, f64)>) -> Vec<Share> {
    let mut totals: Vec<(String, f64)> = Vec::new();
    for (key, amount) in amounts {
        match totals.iter_mut().find(|(known, _)| *known == key) {
            Some((_, total)) => *total += amount,
            None => totals.push((key, amount)),
        }
    }
    sort_shares(
        totals
            .into_iter()
            .map(|(key, amount)| Share { key, amount })
            .collect(),
    )
}

/// Two breakdowns of the same dimension as one (`compareCloudCostBreakdowns`):
/// every key either period has, the costliest now first, then the
/// costliest before, by key on a tie.
pub fn compare(current: Breakdown, previous: Breakdown) -> Comparison {
    let mut shares: Vec<ComparedShare> = current
        .shares
        .into_iter()
        .map(|share| ComparedShare {
            key: share.key,
            amount: share.amount,
            previous_amount: 0.0,
        })
        .collect();
    let mut share_index: HashMap<String, usize> = shares
        .iter()
        .enumerate()
        .map(|(idx, share)| (share.key.clone(), idx))
        .collect();
    for share in previous.shares {
        if let Some(&idx) = share_index.get(&share.key) {
            shares[idx].previous_amount = share.amount;
        } else {
            let idx = shares.len();
            share_index.insert(share.key.clone(), idx);
            shares.push(ComparedShare {
                key: share.key,
                amount: 0.0,
                previous_amount: share.amount,
            });
        }
    }
    let mut rest: Vec<ComparedRest> = current
        .rest
        .into_iter()
        .map(|part| ComparedRest {
            kind: part.kind,
            amount: part.amount,
            previous_amount: 0.0,
        })
        .collect();
    for part in previous.rest {
        match rest.iter_mut().find(|known| known.kind == part.kind) {
            Some(known) => known.previous_amount = part.amount,
            None => rest.push(ComparedRest {
                kind: part.kind,
                amount: 0.0,
                previous_amount: part.amount,
            }),
        }
    }
    shares.sort_by(compare_shares);
    Comparison {
        shares,
        rest,
        total: current.total,
        previous_total: previous.total,
    }
}

/// The shares that moved the most between the two periods - the rises,
/// then the falls - each by at least `minimum`, at most `count` of each
/// (`getCloudCostMovers`).
pub fn movers(
    comparison: &Comparison,
    count: usize,
    minimum: f64,
) -> (Vec<ComparedShare>, Vec<ComparedShare>) {
    let minimum = CLOUD_COST_SHARE_MIN.max(minimum);
    let change = |share: &ComparedShare| share.amount - share.previous_amount;
    let mut rises: Vec<ComparedShare> = comparison
        .shares
        .iter()
        .filter(|share| change(share) >= minimum)
        .cloned()
        .collect();
    rises.sort_by(|a, b| {
        change(b)
            .total_cmp(&change(a))
            .then_with(|| locale_compare(&a.key, &b.key))
    });
    rises.truncate(count);
    let mut falls: Vec<ComparedShare> = comparison
        .shares
        .iter()
        .filter(|share| -change(share) >= minimum)
        .cloned()
        .collect();
    falls.sort_by(|a, b| {
        change(a)
            .total_cmp(&change(b))
            .then_with(|| locale_compare(&a.key, &b.key))
    });
    falls.truncate(count);
    (rises, falls)
}

/// What a breakdown reads besides the costs: the project's environments
/// and apps, for a breakdown by either.
pub async fn read_breakdown(
    reader: &CloudCostReader<'_>,
    scope: &CostScope,
    dimension: Dimension,
    tag_key: Option<&str>,
    lists: Option<&PlatformLists>,
) -> Result<Breakdown, AnalyticsApiError> {
    if let Some(column) = dimension.column() {
        let sums = reader.sums(scope, &[column], false).await?;
        let shares = shares_of(
            sums.iter()
                .map(|sum| (sum.key(column).to_string(), sum.value))
                .collect(),
        );
        let total = round_cost(sum_of(shares.iter().map(|share| share.amount)));
        return Ok(Breakdown {
            shares,
            rest: Vec::new(),
            total,
        });
    }

    match dimension {
        Dimension::Tag => {
            let sums = match tag_key {
                Some(tag_key) => reader.tag_sums(scope, tag_key, false).await?,
                None => Vec::new(),
            };
            let mut without = 0.0;
            let mut amounts: Vec<(String, f64)> = Vec::new();
            for sum in &sums {
                let value = sum.key("tag");
                if value.is_empty() {
                    without += sum.value;
                } else {
                    amounts.push((value.to_string(), sum.value));
                }
            }
            let shares = shares_of(amounts);
            let total = round_cost(sum_of(shares.iter().map(|share| share.amount)) + without);
            let rest = if without.abs() >= CLOUD_COST_SHARE_MIN {
                vec![Rest {
                    kind: RestKind::WithoutTag,
                    amount: without,
                }]
            } else {
                Vec::new()
            };
            Ok(Breakdown {
                shares,
                rest,
                total,
            })
        }
        Dimension::Environment | Dimension::App => {
            let empty = PlatformLists::default();
            let lists = lists.unwrap_or(&empty);
            let to_rows = |sums: Vec<super::reader::CostSum>| -> Vec<PlatformCostRow> {
                sums.iter()
                    .map(|sum| PlatformCostRow {
                        account_id: sum.key("accountId").to_string(),
                        region: sum.key("region").to_string(),
                        service: sum.key("service").to_string(),
                        resource_id: sum.key("resourceId").to_string(),
                        amount: sum.value,
                    })
                    .collect()
            };
            let rows = to_rows(
                reader
                    .sums(scope, &["accountId", "region", "service"], false)
                    .await?,
            );
            let resource_rows = if dimension == Dimension::App {
                let mut of_platforms = scope.clone();
                of_platforms.services = Some(
                    CLOUD_PLATFORM_ALL_BILLED_SERVICES
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                );
                to_rows(
                    reader
                        .sums(
                            &of_platforms,
                            &["accountId", "region", "service", "resourceId"],
                            false,
                        )
                        .await?,
                )
            } else {
                Vec::new()
            };
            let tagged_rows: Vec<TaggedCostRow> = if has_elastic_beanstalk(&lists.environments) {
                reader
                    .tag_sums(scope, ELASTIC_BEANSTALK_ENVIRONMENT_TAG, true)
                    .await?
                    .iter()
                    .map(|sum| TaggedCostRow {
                        account_id: sum.key("accountId").to_string(),
                        region: sum.key("region").to_string(),
                        value: sum.key("tag").to_string(),
                        amount: sum.value,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let assigned = if dimension == Dimension::App {
                assign_to_apps(&rows, &resource_rows, &tagged_rows, lists)
            } else {
                assign_to_environments(&rows, &tagged_rows, &lists.environments)
            };
            let mut rest = Vec::new();
            if assigned.not_one_app.abs() >= CLOUD_COST_SHARE_MIN {
                rest.push(Rest {
                    kind: RestKind::NotOneApp,
                    amount: assigned.not_one_app,
                });
            }
            if assigned.other.abs() >= CLOUD_COST_SHARE_MIN {
                rest.push(Rest {
                    kind: RestKind::NotInEnvironment,
                    amount: assigned.other,
                });
            }
            Ok(Breakdown {
                shares: assigned
                    .shares
                    .into_iter()
                    .map(|(key, amount)| Share { key, amount })
                    .collect(),
                rest,
                total: round_cost(assigned.total),
            })
        }
        // A cost view's groups are read through its allocation ([`group_comparison`]).
        _ => Err(AnalyticsApiError::Internal(format!(
            "costs have no column to break them down by {} by",
            dimension.as_str()
        ))),
    }
}

/// A cost view's allocation as a breakdown by its groups
/// (`toCloudCostGroupComparison`): what each is charged in both periods -
/// its share of shared groups included, so a shared group that split all
/// its costs away is left out - and what no group takes.
pub fn group_comparison(allocation: &Allocation) -> Comparison {
    let is_shown = |amount: f64, previous: f64| {
        amount.abs() >= CLOUD_COST_SHARE_MIN || previous.abs() >= CLOUD_COST_SHARE_MIN
    };
    let mut shares: Vec<ComparedShare> = allocation
        .groups
        .iter()
        .map(|group| ComparedShare {
            key: group.id.clone(),
            amount: group.total,
            previous_amount: group.previous_total.unwrap_or(0.0),
        })
        .filter(|share| is_shown(share.amount, share.previous_amount))
        .collect();
    shares.sort_by(compare_shares);
    let unallocated = ComparedRest {
        kind: RestKind::NotInGroup,
        amount: allocation.unallocated.total,
        previous_amount: allocation.unallocated.previous_total.unwrap_or(0.0),
    };
    Comparison {
        shares,
        rest: if is_shown(unallocated.amount, unallocated.previous_amount) {
            vec![unallocated]
        } else {
            Vec::new()
        },
        total: allocation.total,
        previous_total: allocation.previous_total.unwrap_or(0.0),
    }
}

/// The order a comparison lists its shares in: the costliest now first,
/// then the costliest before, by key on a tie.
fn compare_shares(a: &ComparedShare, b: &ComparedShare) -> std::cmp::Ordering {
    b.amount
        .total_cmp(&a.amount)
        .then_with(|| b.previous_amount.total_cmp(&a.previous_amount))
        .then_with(|| locale_compare(&a.key, &b.key))
}

/// A breakdown of a window and of the window before, as one
/// (`readCloudCostBreakdownComparison`).
pub async fn read_comparison(
    reader: &CloudCostReader<'_>,
    scope: &CostScope,
    previous: CostWindow,
    dimension: Dimension,
    tag_key: Option<&str>,
    lists: Option<&PlatformLists>,
) -> Result<Comparison, AnalyticsApiError> {
    let current = read_breakdown(reader, scope, dimension, tag_key, lists).await?;
    let mut before = scope.clone();
    before.start = previous.start_at();
    before.end = previous.end_at();
    let previous = read_breakdown(reader, &before, dimension, tag_key, lists).await?;
    Ok(compare(current, previous))
}

/// A breakdown's request, read (`CloudCostBreakdownRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownRequest {
    /// What it is by.
    pub by: Dimension,
    /// The tag, for a breakdown by tag.
    pub tag_key: Option<String>,
    /// The cost view, for a breakdown by its groups.
    pub view_id: Option<String>,
    /// The days it covers.
    pub window: CostWindow,
    /// The accounts it covers; every one when `None`.
    pub cloud_account_ids: Option<Vec<String>>,
    /// The currency asked for.
    pub currency: Option<String>,
    /// The basis asked for.
    pub basis: Option<Basis>,
    /// Whether the period before is read beside it.
    pub compare_with_previous: bool,
    /// Whether it is answered as CSV.
    pub is_csv: bool,
}

/// A value the body holds: absent and null alike are nothing.
pub fn field<'a>(body: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    body.get(name).filter(|value| !value.is_null())
}

/// `String(value)` of a body value, as Node reads one.
fn body_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// An ID a body sends: text, or an object holding it (`readId`).
pub fn read_id(value: &Value, name: &str) -> Result<String, AnalyticsApiError> {
    let text = match value {
        Value::Object(object) if object.contains_key("_id") => {
            object.get("_id").map(body_text).unwrap_or_default()
        }
        other => body_text(other).trim().to_string(),
    };
    Uuid::parse_str(&text)
        .map(|id| id.to_string())
        .map_err(|_| AnalyticsApiError::BadData(format!("Send {name} as an ID.")))
}

/// A date a body sends: text or a number, or a `{ value }` object.
pub fn read_body_date(
    value: Option<&Value>,
    name: &str,
) -> Result<DateTime<Utc>, AnalyticsApiError> {
    let refused =
        || AnalyticsApiError::BadData(format!("Send {name} as a date, such as 2026-11-01."));
    let date = match value {
        Some(Value::String(text)) => parse_js_date(text),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|ms| ms.is_finite())
            .and_then(|ms| DateTime::<Utc>::from_timestamp_millis(ms as i64)),
        Some(Value::Object(object)) => object
            .get("value")
            .map(body_text)
            .and_then(|text| parse_js_date(&text)),
        _ => None,
    };
    date.filter(has_year_of_four_digits).ok_or_else(refused)
}

/// `new Date(text)` for the dates a person sends: an ISO 8601 date or date
/// and time. A date alone is UTC's day, as JavaScript reads it.
pub fn parse_js_date(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(moment) = DateTime::parse_from_rfc3339(text) {
        return Some(moment.with_timezone(&Utc));
    }
    if let Ok(day) = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(super::days::day_start(day));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S%.f",
    ] {
        if let Ok(moment) = chrono::NaiveDateTime::parse_from_str(text, format) {
            // A date and time without a zone is the server's: UTC.
            return Some(moment.and_utc());
        }
    }
    None
}

/// The accounts a body names (`cloudAccountIds`, or the CLI's `accountIds`).
pub fn read_account_ids(
    body: &Map<String, Value>,
) -> Result<Option<Vec<String>>, AnalyticsApiError> {
    let Some(accounts) = field(body, "cloudAccountIds").or_else(|| field(body, "accountIds"))
    else {
        return Ok(None);
    };
    let Value::Array(items) = accounts else {
        return Err(AnalyticsApiError::BadData(
            "Send cloudAccountIds as a list of IDs.".to_string(),
        ));
    };
    items
        .iter()
        .map(|item| read_id(item, "each of cloudAccountIds"))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// A period's name (`PERIOD_NAMES`).
pub fn read_period(text: &str) -> Option<BreakdownPeriod> {
    match text {
        "this-month" | "month-to-date" | "mtd" => Some(BreakdownPeriod::ThisMonth),
        "last-month" => Some(BreakdownPeriod::LastMonth),
        "last-week" => Some(BreakdownPeriod::LastWeek),
        "last-30-days" => Some(BreakdownPeriod::Last30Days),
        _ => None,
    }
}

/// A window a body sends: its dates, else its period, else `default_period`.
pub fn read_window(
    body: &Map<String, Value>,
    now: DateTime<Utc>,
    default_period: &str,
    period_refusal: &str,
) -> Result<CostWindow, AnalyticsApiError> {
    if field(body, "startDate").is_some() || field(body, "endDate").is_some() {
        let start = read_body_date(field(body, "startDate"), "startDate")?;
        let end = read_body_date(field(body, "endDate"), "endDate")?;
        return to_window(start, end).map_err(AnalyticsApiError::BadData);
    }
    let period = field(body, "period")
        .map_or_else(|| default_period.to_string(), body_text)
        .trim()
        .to_lowercase();
    let period = read_period(&period)
        .ok_or_else(|| AnalyticsApiError::BadData(period_refusal.to_string()))?;
    Ok(breakdown_period_window(period, now))
}

/// What a breakdown's period refusal says.
const PERIOD_REFUSAL: &str = "Send period as this-month, last-month, last-week or last-30-days, or send startDate and endDate.";

/// A breakdown's request body, read (`readCloudCostBreakdownBody`): refused
/// with what to fix. Besides Node's fields it reads the Rust CLI's names for
/// two of them (`accountIds`, `compare`) and its `Accept: text/csv`.
pub fn read_breakdown_body(
    body: &Map<String, Value>,
    now: DateTime<Utc>,
    accepts_csv: bool,
) -> Result<BreakdownRequest, AnalyticsApiError> {
    let by_text = field(body, "by")
        .or_else(|| field(body, "dimension"))
        .map_or_else(|| "service".to_string(), body_text)
        .trim()
        .to_lowercase();
    let by = Dimension::from_by(&by_text).ok_or_else(|| {
        AnalyticsApiError::BadData(
            "Send by as one of service, region, account, resource, environment, app, tag or group."
                .to_string(),
        )
    })?;

    let tag_key = field(body, "tagKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(ToString::to_string);
    if by == Dimension::Tag && tag_key.is_none() {
        return Err(AnalyticsApiError::BadData(
            "A breakdown by tag needs its tagKey, such as team.".to_string(),
        ));
    }
    if tag_key
        .as_ref()
        .is_some_and(|key| key.encode_utf16().count() > 128)
    {
        return Err(AnalyticsApiError::BadData(
            "A tag's key is at most 128 characters.".to_string(),
        ));
    }

    let view_id = match field(body, "cloudCostViewId").or_else(|| field(body, "viewId")) {
        None => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(read_id(value, "cloudCostViewId")?),
    };
    if by == Dimension::Group && view_id.is_none() {
        return Err(AnalyticsApiError::BadData(
            "A breakdown by cost group needs the cost view whose groups it is by: send its cloudCostViewId."
                .to_string(),
        ));
    }

    let window = read_window(body, now, "this-month", PERIOD_REFUSAL)?;

    if field(body, "cloudAccountIds")
        .or_else(|| field(body, "accountIds"))
        .is_some_and(|accounts| !accounts.is_array())
    {
        return Err(AnalyticsApiError::BadData(
            "Send cloudAccountIds as a list of IDs.".to_string(),
        ));
    }

    let basis = match field(body, "basis").or_else(|| field(body, "costBasis")) {
        None => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(value.as_str().and_then(Basis::parse).ok_or_else(|| {
            AnalyticsApiError::BadData("Send basis as billed, amortized or net.".to_string())
        })?),
    };

    let is_csv = match field(body, "format") {
        None => accepts_csv,
        Some(value) => match body_text(value).trim().to_lowercase().as_str() {
            "json" => false,
            "csv" => true,
            _ => {
                return Err(AnalyticsApiError::BadData(
                    "Send format as json or csv.".to_string(),
                ))
            }
        },
    };

    let cloud_account_ids = read_account_ids(body)?;

    let compare_with_previous = match field(body, "compareWithPrevious") {
        Some(value) => value != &Value::Bool(false),
        None => field(body, "compare") != Some(&Value::Bool(false)),
    };

    Ok(BreakdownRequest {
        by,
        tag_key,
        view_id,
        window,
        cloud_account_ids,
        currency: field(body, "currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|currency| !currency.is_empty())
            .map(str::to_uppercase),
        basis,
        compare_with_previous,
        is_csv,
    })
}

/// Where a breakdown reads: the costs as the caller may read them, and the
/// Postgres rows that name them.
#[derive(Debug, Clone, Copy)]
pub struct BreakdownSource<'a> {
    /// The costs, read as the caller.
    pub reader: CloudCostReader<'a>,
    /// The database the accounts, environments and apps are read from:
    /// asked only for what the request leaves to the project.
    pub pool: Option<&'a PgPool>,
    /// The project.
    pub project_id: &'a str,
    /// The caller, as Postgres reads check them.
    pub props: &'a InteractionProps,
}

/// A breakdown as the API answers it (`CloudCostBreakdownAnswer`).
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownAnswer {
    /// What it is by.
    pub by: Dimension,
    /// The tag, for a breakdown by tag.
    pub tag_key: Option<String>,
    /// The cost view, for a breakdown by group.
    pub view_id: Option<String>,
    /// Its name.
    pub view_name: Option<String>,
    /// Its currency.
    pub currency: String,
    /// Its basis.
    pub basis: Basis,
    /// Its first day.
    pub start: String,
    /// Its last day.
    pub last_day: String,
    /// The period before's first and last day, when it was read.
    pub previous: Option<(String, String)>,
    /// The period's spend and the one before's.
    pub comparison: Comparison,
    /// Each share's name, by its key.
    pub names: HashMap<String, String>,
    /// When it was read.
    pub read_at: DateTime<Utc>,
}

/// The database a read needs, which every server is given.
pub fn require_pool(pool: Option<&PgPool>) -> Result<&PgPool, AnalyticsApiError> {
    pool.ok_or_else(|| {
        AnalyticsApiError::Internal(
            "cloud costs are read with their accounts, and no Postgres pool is configured"
                .to_string(),
        )
    })
}

/// The three-letter code a currency is written as.
pub fn is_currency_code(currency: &str) -> bool {
    currency.len() == 3 && currency.chars().all(|c| c.is_ascii_uppercase())
}

/// The breakdown, as the caller may read it (`answerCloudCostBreakdown`):
/// in the currency asked (else the one most of the project's accounts are
/// billed in), on the basis asked (else the project's), with the period
/// before when asked.
pub async fn answer_breakdown(
    source: &BreakdownSource<'_>,
    request: &BreakdownRequest,
    now: DateTime<Utc>,
) -> Result<BreakdownAnswer, AnalyticsApiError> {
    let basis = match request.basis {
        Some(basis) => basis,
        None => project_cost_basis(require_pool(source.pool)?, source.project_id).await?,
    };
    let accounts: Vec<CostAccount> =
        if request.by == Dimension::CloudAccountId || request.currency.is_none() {
            read_cost_accounts(require_pool(source.pool)?, source.project_id, source.props).await?
        } else {
            Vec::new()
        };
    let currency = request
        .currency
        .clone()
        .unwrap_or_else(|| accounts_currency(&accounts));
    if !is_currency_code(&currency) {
        return Err(AnalyticsApiError::BadData(
            "The currency must be a three-letter code such as USD or EUR.".to_string(),
        ));
    }

    let window = request.window;
    let previous = previous_window(window);
    let scope = CostScope {
        cloud_account_ids: request.cloud_account_ids.clone(),
        resource_id: None,
        services: None,
        currency: currency.clone(),
        start: window.start_at(),
        end: window.end_at(),
        basis,
    };
    let lists = if matches!(request.by, Dimension::Environment | Dimension::App) {
        Some(
            read_platform_lists(require_pool(source.pool)?, source.project_id, source.props)
                .await?,
        )
    } else {
        None
    };

    let mut names: HashMap<String, String> = HashMap::new();
    let mut view_name = None;
    let comparison = if let (Dimension::Group, Some(view_id)) = (request.by, &request.view_id) {
        let project_id = Uuid::parse_str(source.project_id)
            .map_err(|_| AnalyticsApiError::BadData("Project ID is required".to_string()))?;
        let reader = AllocationReader::new(
            source.reader.client(),
            require_pool(source.pool)?,
            source.props,
            project_id,
        );
        // Each group's figures and the unallocated total: never the tops a view's page lists.
        let allocation = reader
            .read(
                view_id,
                &AllocationRequest {
                    currency: Some(currency.clone()),
                    basis: Some(basis),
                    cloud_account_ids: request.cloud_account_ids.clone().unwrap_or_default(),
                    compare_with_previous: request.compare_with_previous,
                    extras: Extras::NONE,
                    ..AllocationRequest::of(window, now)
                },
            )
            .await?;
        for group in &allocation.groups {
            names.insert(group.id.clone(), group.name.clone());
        }
        let comparison = group_comparison(&allocation);
        view_name = Some(allocation.view_name).filter(|name| !name.is_empty());
        comparison
    } else if request.compare_with_previous {
        read_comparison(
            &source.reader,
            &scope,
            previous,
            request.by,
            request.tag_key.as_deref(),
            lists.as_ref(),
        )
        .await?
    } else {
        compare(
            read_breakdown(
                &source.reader,
                &scope,
                request.by,
                request.tag_key.as_deref(),
                lists.as_ref(),
            )
            .await?,
            Breakdown::default(),
        )
    };

    match request.by {
        Dimension::CloudAccountId => {
            for account in &accounts {
                let name = if account.name.is_empty() {
                    if account.account_id.is_empty() {
                        account.id.clone()
                    } else {
                        account.account_id.clone()
                    }
                } else {
                    account.name.clone()
                };
                names.insert(account.id.clone(), name);
            }
        }
        Dimension::Environment => {
            for environment in lists.iter().flat_map(|lists| &lists.environments) {
                names.insert(environment.id.clone(), environment.name.clone());
            }
        }
        Dimension::App => {
            for app in lists.iter().flat_map(|lists| &lists.apps) {
                names.insert(app.id.clone(), app.name.clone());
            }
        }
        _ => {}
    }

    let (start, last_day) = window.day_texts();
    Ok(BreakdownAnswer {
        by: request.by,
        tag_key: request.tag_key.clone(),
        view_id: request.view_id.clone(),
        view_name,
        currency,
        basis,
        start,
        last_day,
        previous: request
            .compare_with_previous
            .then(|| (day_text(previous.start), day_text(previous.last_day))),
        comparison,
        names,
        read_at: now,
    })
}

impl BreakdownAnswer {
    /// What a share is called (`getShareName`): its account's, environment's
    /// or app's name, else what the page calls a share with no key, else its key.
    pub fn share_name(&self, key: &str) -> String {
        if let Some(name) = self.names.get(key).filter(|name| !name.is_empty()) {
            return name.clone();
        }
        if self.by == Dimension::CloudAccountId && !key.is_empty() {
            return "An account since removed".to_string();
        }
        if key.is_empty() {
            return match self.by {
                Dimension::Region => "No Region",
                Dimension::ResourceId => "Not billed to a resource",
                Dimension::Service => "Unnamed service",
                _ => "",
            }
            .to_string();
        }
        key.to_string()
    }

    /// The answer as JSON.
    pub fn to_json(&self) -> Value {
        let compared = self.previous.is_some();
        let mut answer = Map::new();
        answer.insert("by".to_string(), json!(self.by.as_str()));
        if let Some(tag_key) = &self.tag_key {
            answer.insert("tagKey".to_string(), json!(tag_key));
        }
        if let Some(view_id) = &self.view_id {
            answer.insert("cloudCostViewId".to_string(), json!(view_id));
        }
        if let Some(view_name) = &self.view_name {
            answer.insert("viewName".to_string(), json!(view_name));
        }
        answer.insert("currency".to_string(), json!(self.currency));
        answer.insert("basis".to_string(), json!(self.basis.as_str()));
        answer.insert("start".to_string(), json!(self.start));
        answer.insert("lastDay".to_string(), json!(self.last_day));
        if let Some((previous_start, previous_last_day)) = &self.previous {
            answer.insert("previousStart".to_string(), json!(previous_start));
            answer.insert("previousLastDay".to_string(), json!(previous_last_day));
            answer.insert(
                "previousTotal".to_string(),
                json!(self.comparison.previous_total),
            );
        }
        answer.insert("total".to_string(), json!(self.comparison.total));
        let shares: Vec<Value> = self
            .comparison
            .shares
            .iter()
            .map(|share| {
                let mut entry = Map::new();
                entry.insert("key".to_string(), json!(share.key));
                entry.insert("name".to_string(), json!(self.share_name(&share.key)));
                entry.insert("amount".to_string(), json!(share.amount));
                if compared {
                    entry.insert("previousAmount".to_string(), json!(share.previous_amount));
                }
                Value::Object(entry)
            })
            .collect();
        answer.insert("shares".to_string(), Value::Array(shares));
        let rest: Vec<Value> = self
            .comparison
            .rest
            .iter()
            .map(|part| {
                let mut entry = Map::new();
                entry.insert("kind".to_string(), json!(part.kind.as_str()));
                entry.insert("name".to_string(), json!(part.kind.csv_name()));
                entry.insert("amount".to_string(), json!(part.amount));
                if compared {
                    entry.insert("previousAmount".to_string(), json!(part.previous_amount));
                }
                Value::Object(entry)
            })
            .collect();
        answer.insert("rest".to_string(), Value::Array(rest));
        answer.insert(
            "readAt".to_string(),
            json!(self.read_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        Value::Object(answer)
    }

    /// The answer as the CSV the page's Download CSV gives
    /// (`toCloudCostBreakdownAnswerCsv`), each share by its name.
    pub fn to_csv(&self) -> String {
        let names: HashMap<String, String> = self
            .comparison
            .shares
            .iter()
            .map(|share| (share.key.clone(), self.share_name(&share.key)))
            .collect();
        let context = CsvContext {
            dimension: self.by,
            start: &self.start,
            last_day: &self.last_day,
            currency: &self.currency,
            basis: Some(self.basis.as_str()),
            tag_key: self.tag_key.as_deref(),
            names: &names,
        };
        match &self.previous {
            Some((previous_start, previous_last_day)) => comparison_csv(
                &self.comparison.shares,
                &self.comparison.rest,
                &context,
                previous_start,
                previous_last_day,
            ),
            None => {
                let shares: Vec<Share> = self
                    .comparison
                    .shares
                    .iter()
                    .map(|share| Share {
                        key: share.key.clone(),
                        amount: share.amount,
                    })
                    .collect();
                let rest: Vec<Rest> = self
                    .comparison
                    .rest
                    .iter()
                    .map(|part| Rest {
                        kind: part.kind,
                        amount: part.amount,
                    })
                    .collect();
                breakdown_csv(&shares, &rest, &context)
            }
        }
    }

    /// What its CSV is called.
    pub fn file_name(&self) -> String {
        FileName {
            what: "cloud-costs",
            dimension: Some(self.by),
            tag_key: self.tag_key.as_deref(),
            view_name: self.view_name.as_deref(),
            basis: Some(self.basis.as_str()),
            start: Some(&self.start),
            last_day: Some(&self.last_day),
            ..FileName::default()
        }
        .to_file_name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn now() -> DateTime<Utc> {
        parse_js_date("2026-12-16T10:00:00Z").unwrap_or_default()
    }

    fn refusal(value: Value) -> String {
        match read_breakdown_body(&body(value), now(), false) {
            Err(err) => err.to_string(),
            Ok(request) => format!("read {request:?}"),
        }
    }

    #[test]
    fn a_body_is_refused_with_what_to_fix() {
        assert_eq!(
            refusal(json!({"by": "colour"})),
            "Send by as one of service, region, account, resource, environment, app, tag or group."
        );
        assert_eq!(
            refusal(json!({"by": "tag"})),
            "A breakdown by tag needs its tagKey, such as team."
        );
        assert_eq!(
            refusal(json!({"by": "tag", "tagKey": "x".repeat(129)})),
            "A tag's key is at most 128 characters."
        );
        assert_eq!(
            refusal(json!({"by": "group"})),
            "A breakdown by cost group needs the cost view whose groups it is by: send its cloudCostViewId."
        );
        assert_eq!(
            refusal(json!({"viewId": "nope"})),
            "Send cloudCostViewId as an ID."
        );
        assert_eq!(refusal(json!({"period": "fortnight"})), PERIOD_REFUSAL);
        assert_eq!(
            refusal(json!({"startDate": "2026-11-01"})),
            "Send endDate as a date, such as 2026-11-01."
        );
        assert_eq!(
            refusal(json!({"cloudAccountIds": "all"})),
            "Send cloudAccountIds as a list of IDs."
        );
        assert_eq!(
            refusal(json!({"cloudAccountIds": [12]})),
            "Send each of cloudAccountIds as an ID."
        );
        assert_eq!(
            refusal(json!({"basis": "gross"})),
            "Send basis as billed, amortized or net."
        );
        assert_eq!(
            refusal(json!({"format": "xml"})),
            "Send format as json or csv."
        );
    }

    /// Costs are compared with those of the days before, and read up to the day after: the first and
    /// the last day that chrono holds have none.
    #[test]
    fn a_date_of_costs_is_of_a_year_with_four_digits() {
        for date in [
            json!("-262143-01-01"),
            json!("+262142-12-31"),
            json!({ "value": "+262142-12-31T23:59" }),
            json!(DateTime::<Utc>::MIN_UTC.timestamp_millis()),
            json!(DateTime::<Utc>::MAX_UTC.timestamp_millis()),
        ] {
            assert_eq!(
                refusal(json!({ "startDate": date, "endDate": date })),
                "Send startDate as a date, such as 2026-11-01.",
                "{date}"
            );
        }
        for date in ["0000-01-01", "9999-12-31"] {
            assert!(read_body_date(Some(&json!(date)), "startDate").is_ok());
        }
    }

    #[test]
    fn the_cli_s_names_and_nulls_are_read_too() -> Result<(), AnalyticsApiError> {
        let account = "77777777-7777-4777-8777-777777777777";
        let request = read_breakdown_body(
            &body(json!({
                "by": "account", "tagKey": null, "viewId": null, "period": "last-month",
                "startDate": null, "endDate": null, "accountIds": [account],
                "currency": "eur", "basis": null, "compare": false,
            })),
            now(),
            true,
        )?;
        assert_eq!(request.by, Dimension::CloudAccountId);
        assert_eq!(request.cloud_account_ids, Some(vec![account.to_string()]));
        assert_eq!(request.currency.as_deref(), Some("EUR"));
        assert!(!request.compare_with_previous);
        assert!(request.is_csv);
        assert_eq!(
            request.window.day_texts(),
            ("2026-11-01".to_string(), "2026-11-30".to_string())
        );
        let request = read_breakdown_body(&body(json!({})), now(), false)?;
        assert_eq!(request.by, Dimension::Service);
        assert!(request.compare_with_previous);
        assert_eq!(
            request.window.day_texts(),
            ("2026-12-01".to_string(), "2026-12-16".to_string())
        );
        Ok(())
    }

    #[test]
    fn a_comparison_keeps_every_key_and_movers_are_the_largest_changes() {
        let current = Breakdown {
            shares: vec![
                Share {
                    key: "EC2".into(),
                    amount: 120.0,
                },
                Share {
                    key: "S3".into(),
                    amount: 10.0,
                },
            ],
            rest: vec![],
            total: 130.0,
        };
        let previous = Breakdown {
            shares: vec![
                Share {
                    key: "EC2".into(),
                    amount: 100.0,
                },
                Share {
                    key: "RDS".into(),
                    amount: 40.0,
                },
            ],
            rest: vec![Rest {
                kind: RestKind::WithoutTag,
                amount: 2.0,
            }],
            total: 142.0,
        };
        let comparison = compare(current, previous);
        let keys: Vec<&str> = comparison
            .shares
            .iter()
            .map(|share| share.key.as_str())
            .collect();
        assert_eq!(keys, vec!["EC2", "S3", "RDS"]);
        assert_eq!(comparison.rest.len(), 1);
        assert_eq!(comparison.previous_total, 142.0);
        let (rises, falls) = movers(&comparison, 5, 0.65);
        assert_eq!(
            rises.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
            vec!["EC2", "S3"]
        );
        assert_eq!(
            falls.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(),
            vec!["RDS"]
        );

        // Dimension::as_str, read_body_date (number, {value}, invalid), parse_js_date formats
        for d in [
            Dimension::Service,
            Dimension::Region,
            Dimension::CloudAccountId,
            Dimension::ResourceId,
            Dimension::Tag,
            Dimension::Environment,
            Dimension::App,
            Dimension::Group,
        ] {
            assert!(!d.as_str().is_empty());
        }
        assert!(read_body_date(Some(&json!(1_700_000_000_000i64)), "start").is_ok());
        assert!(read_body_date(Some(&json!({ "value": "2026-11-01" })), "start").is_ok());
        assert!(read_body_date(Some(&json!("2026-11-01T12:30")), "start").is_ok());
        assert!(read_body_date(Some(&json!("2026-11-01 12:30:00")), "start").is_ok());
        assert!(read_body_date(Some(&json!("not-a-date")), "start").is_err());
        assert!(read_body_date(None, "start").is_err());

        // Tie-breaking compare ordering
        let tie_cur = Breakdown {
            shares: vec![
                Share {
                    key: "B".into(),
                    amount: 50.0,
                },
                Share {
                    key: "A".into(),
                    amount: 50.0,
                },
            ],
            rest: Vec::new(),
            total: 100.0,
        };
        let tie_prev = Breakdown {
            shares: Vec::new(),
            rest: Vec::new(),
            total: 0.0,
        };
        let tie_cmp = compare(tie_cur, tie_prev);
        assert_eq!(tie_cmp.shares[0].key, "A");
        assert_eq!(tie_cmp.shares[1].key, "B");
    }
}
