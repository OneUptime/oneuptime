//! What each resource of an AWS account costs (Node's `Aws/AwsResourceCosts.ts`), for a
//! connection whose Costs per resource setting is on.
//!
//! Cost Explorer says what an account costs by service and Region ([`super::aws`]). It says it by
//! resource too, once someone turns on "resource-level data at daily granularity" in the
//! account's Cost Management preferences, for the last 14 days only: one request
//! (`GetCostAndUsageWithResources`, $0.01) reads the three bases of every resource of the
//! services the account was billed for, credits and refunds left out - a credit is the
//! account's, never a resource's. A cost no resource is named for answers as "NoResourceId".
//!
//! So that it costs little and nothing is read twice, a connection reads it once a day: the
//! first time the 14 days Cost Explorer keeps, after that the last three again - the ones AWS
//! still finishes. What it read stays after Cost Explorer has forgotten it.
//!
//! What it read is laid over the account's own figures ([`split`]): each figure of a day it
//! covered - a service in a Region - becomes its resources' costs and the rest, not billed to a
//! resource, so the figures still add up to what the account cost. A day it did not cover keeps
//! the resources it was split into before.

use super::accounts::TaggedResource;
use super::aws::{array_of, costs_of, send_json, text_of, JsonCall};
use super::records::{CostRecord, CostState, ReadBudget, ReadError, Window};
use crate::cloud_budgets::words::to_day;
use crate::cloud_savings::aws::{error_code, AwsKeys};
use crate::cloud_savings::cloud::FailureKind;
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::cloud_cost::numbers::locale_compare;
use ou_model_hooks::js;
use serde_json::json;
use std::collections::{BTreeSet, HashMap, HashSet};

const RESOURCE_COST_TARGET: &str = "AWSInsightsIndexService.GetCostAndUsageWithResources";

/// The days Cost Explorer keeps costs per resource for, today among them
/// (`AWS_RESOURCE_COST_DAYS`).
pub const RESOURCE_COST_DAYS: i64 = 14;
/// The days a later read takes again: today and the two before it.
pub const RESOURCE_COST_RECENT_DAYS: i64 = 3;
/// Pages of one read at most: each is $0.01 (`AWS_RESOURCE_COST_MAX_PAGES`).
pub const RESOURCE_COST_MAX_PAGES: usize = 20;
/// The services one read asks for at most, the costliest first.
pub const RESOURCE_COST_MAX_SERVICES: usize = 100;
/// The IAM action it is read with, as a refusal names it.
pub const RESOURCE_COST_ACTION: &str = "ce:GetCostAndUsageWithResources";
/// A rest smaller than this is the arithmetic's, not a cost.
const EPSILON: f64 = 0.000_001;

/// Cost Explorer's metrics of the three bases, read in one request.
const METRICS: [&str; 3] = ["UnblendedCost", "AmortizedCost", "NetAmortizedCost"];

/// A cost on each basis.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Amounts {
    /// Billed.
    pub billed: f64,
    /// Amortized.
    pub amortized: f64,
    /// Net.
    pub net: f64,
}

impl Amounts {
    /// Nothing on every basis: an instance a Savings Plan covers is billed nothing, and costs
    /// its share of the plan amortized.
    fn is_nothing(self) -> bool {
        self.billed == 0.0 && self.amortized == 0.0 && self.net == 0.0
    }

    fn add(&mut self, other: Self) {
        self.billed += other.billed;
        self.amortized += other.amortized;
        self.net += other.net;
    }

    /// A record's figures; a basis it does not say is its billed one.
    fn of(record: &CostRecord) -> Self {
        Self {
            billed: record.amount,
            amortized: record.amortized_amount.unwrap_or(record.amount),
            net: record.net_amount.unwrap_or(record.amount),
        }
    }
}

/// One day's cost of one resource, as Cost Explorer names them (`AwsResourceCost`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceCost {
    /// The UTC day.
    pub day: String,
    /// The service.
    pub service: String,
    /// Cost Explorer's id for it: an ARN, or an instance's, a volume's or a bucket's id.
    pub resource_id: String,
    /// What it cost.
    pub amounts: Amounts,
}

/// Whether Cost Explorer's key names a resource (`isAwsResourceKey`).
fn names_a_resource(key: &str) -> bool {
    let key = key.trim().to_lowercase();
    !["", "noresourceid", "no resource id"].contains(&key.as_str())
}

fn read_at(text: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text?.trim())
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// The days the costs per resource are read for now, or `None` when they were read less than a
/// day ago (`isAwsResourceCostsDue`, `getAwsResourceCostWindow`): the 14 Cost Explorer keeps the
/// first time, else the last three again - or every day since a read missed for longer.
pub fn due_window(now: DateTime<Utc>, last_read_at: Option<&str>) -> Option<Window> {
    let today = now.date_naive();
    let end = today + Duration::days(1);
    let oldest = today - Duration::days(RESOURCE_COST_DAYS - 1);
    let Some(last) = read_at(last_read_at) else {
        return Some(Window { start: oldest, end });
    };
    if now - last < Duration::days(1) {
        return None;
    }
    let since = last.date_naive() - Duration::days(2);
    let recent = today - Duration::days(RESOURCE_COST_RECENT_DAYS - 1);
    Some(Window {
        start: since.min(recent).max(oldest),
        end,
    })
}

/// The services a read asks for: those the account was billed for on the window's days, the
/// costliest first, billed or amortized, whichever is more (`getAwsResourceCostServices`).
pub fn services_to_ask(records: &[CostRecord], window: Window) -> Vec<String> {
    let (start, end) = (to_day(window.start), to_day(window.end));
    let mut totals: HashMap<&str, f64> = HashMap::new();
    for record in records {
        let is_in_window = (start.as_str()..end.as_str()).contains(&record.day.as_str());
        if is_in_window && !record.service.is_empty() {
            let cost = record
                .amount
                .abs()
                .max(record.amortized_amount.unwrap_or(0.0).abs());
            *totals.entry(&record.service).or_insert(0.0) += cost;
        }
    }
    let mut services: Vec<(&str, f64)> = totals.into_iter().collect();
    services.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| locale_compare(a.0, b.0)));
    services
        .into_iter()
        .take(RESOURCE_COST_MAX_SERVICES)
        .map(|(service, _)| service.to_string())
        .collect()
}

/// What a read of the costs per resource asks for.
#[derive(Debug, Clone, Copy)]
pub struct ResourceCostAsk<'a> {
    /// Cost Explorer's Region.
    pub region: &'a str,
    /// The services.
    pub services: &'a [String],
    /// The account whose own costs are asked for, where the sign-in may read those of others too.
    pub only_account: Option<&'a str>,
    /// The days.
    pub window: Window,
}

/// Each day's cost of each resource of the services asked (`readAwsResourceCosts`). `None` when
/// it stopped at its last page: no day is split from part of its resources.
pub async fn read(
    clouds: &Clouds,
    keys: &AwsKeys,
    ask: ResourceCostAsk<'_>,
    budget: &ReadBudget,
) -> Result<Option<Vec<ResourceCost>>, ReadError> {
    let mut costs = Vec::new();
    if ask.services.is_empty() {
        return Ok(Some(costs));
    }
    let mut wanted = vec![
        json!({"Dimensions": {"Key": "SERVICE", "Values": ask.services}}),
        json!({"Not": {"Dimensions": {"Key": "RECORD_TYPE", "Values": ["Credit", "Refund"]}}}),
    ];
    wanted.extend(ask.only_account.map(costs_of));
    let mut token = String::new();
    for _ in 0..RESOURCE_COST_MAX_PAGES {
        let mut body = json!({
            "TimePeriod": {"Start": to_day(ask.window.start), "End": to_day(ask.window.end)},
            "Granularity": "DAILY",
            "Metrics": METRICS,
            "Filter": {"And": wanted},
            "GroupBy": [
                {"Type": "DIMENSION", "Key": "SERVICE"},
                {"Type": "DIMENSION", "Key": "RESOURCE_ID"},
            ],
        });
        if !token.is_empty() {
            body["NextPageToken"] = json!(token);
        }
        let call = JsonCall::v1_1(
            "ce",
            ask.region,
            RESOURCE_COST_TARGET,
            "resource cost request",
        );
        let answer = send_json(clouds, keys, call, &body, budget).await?;
        for period in array_of(answer.get("ResultsByTime")) {
            let day = text_of(period.get("TimePeriod").and_then(|p| p.get("Start")));
            let day: String = day.chars().take(10).collect();
            if day.is_empty() {
                continue;
            }
            for group in array_of(period.get("Groups")) {
                let group_keys = array_of(group.get("Keys"));
                let amount = |metric: &str| {
                    let amount = group
                        .get("Metrics")
                        .and_then(|metrics| metrics.get(metric))
                        .and_then(|figure| figure.get("Amount"))
                        .map_or(0.0, js::to_number);
                    if amount.is_finite() {
                        amount
                    } else {
                        0.0
                    }
                };
                let amounts = Amounts {
                    billed: amount(METRICS[0]),
                    amortized: amount(METRICS[1]),
                    net: amount(METRICS[2]),
                };
                let resource_id = text_of(group_keys.get(1));
                if amounts.is_nothing() || !names_a_resource(&resource_id) {
                    continue;
                }
                costs.push(ResourceCost {
                    day: day.clone(),
                    service: text_of(group_keys.first()),
                    resource_id,
                    amounts,
                });
            }
        }
        let next = text_of(answer.get("NextPageToken"));
        if next.is_empty() || next == token {
            return Ok(Some(costs));
        }
        token = next;
    }
    Ok(None)
}

/// Where one of Cost Explorer's resources is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    resource_id: String,
    account_id: String,
    region: String,
}

/// Where Cost Explorer's resources are kept (`AwsResourcePlaces`): under the id OneUptime holds
/// the resource by - an instance's ARN, where Cost Explorer says "i-0abc" - in its account and
/// Region. One OneUptime does not hold is kept under Cost Explorer's own id, its account and
/// Region read from its ARN, or, for a plain id, the account read when it is the only one.
#[derive(Debug, Default)]
pub struct Places<'a> {
    by_id: HashMap<String, &'a TaggedResource>,
    by_tail: HashMap<String, Vec<&'a TaggedResource>>,
    /// The one account read; empty for an organization.
    only_account: &'a str,
}

/// The part of an ARN after its last "/" or ":": an instance's id, a bucket's name.
fn arn_tail(id: &str) -> &str {
    match id.rfind([':', '/']) {
        Some(cut) if cut + 1 < id.len() => &id[cut + 1..],
        _ => id,
    }
}

/// The Region and the account of an ARN; `None` for anything else.
fn read_arn(id: &str) -> Option<(&str, &str)> {
    let mut parts = id.trim().splitn(6, ':');
    let (arn, _partition, _service) = (parts.next()?, parts.next()?, parts.next()?);
    let (region, account) = (parts.next()?, parts.next()?);
    parts.next()?;
    (arn == "arn").then_some((region, account))
}

impl<'a> Places<'a> {
    /// The places of the resources `known` to OneUptime, of one account or an organization.
    pub fn new(known: &'a [TaggedResource], only_account: &'a str) -> Self {
        let mut places = Self {
            only_account,
            ..Self::default()
        };
        for resource in known.iter().filter(|resource| resource.is_live) {
            let id = resource.provider_resource_id.trim().to_lowercase();
            if id.is_empty() {
                continue;
            }
            let tail = arn_tail(&id).to_string();
            places.by_tail.entry(tail).or_default().push(resource);
            places.by_id.insert(id, resource);
        }
        places
    }

    fn of(&self, resource_id: &str) -> Option<Place> {
        let id = resource_id.trim();
        let folded = id.to_lowercase();
        let arn = read_arn(id);
        // One Cost Explorer names by its tail only is found when a single resource has it: two
        // of one name are never guessed between.
        let by_tail = || match self.by_tail.get(&folded).map(Vec::as_slice) {
            Some([only]) if arn.is_none() => Some(*only),
            _ => None,
        };
        let or_only = |account: &str| {
            if account.is_empty() {
                self.only_account.to_string()
            } else {
                account.to_string()
            }
        };
        if let Some(known) = self.by_id.get(&folded).copied().or_else(by_tail) {
            return Some(Place {
                resource_id: known.provider_resource_id.trim().to_string(),
                account_id: or_only(&known.account_id),
                region: known.region.clone(),
            });
        }
        if let Some((region, account)) = arn {
            return Some(Place {
                resource_id: id.to_string(),
                account_id: or_only(account),
                region: region.to_string(),
            });
        }
        (!self.only_account.is_empty()).then(|| Place {
            resource_id: id.to_string(),
            account_id: self.only_account.to_string(),
            region: String::new(),
        })
    }
}

/// An account's service, in a Region, on a day: what a figure is of.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FigureKey {
    account_id: String,
    day: String,
    service: String,
    region: String,
}

impl FigureKey {
    fn new(account_id: &str, day: &str, service: &str, region: &str) -> Self {
        Self {
            account_id: account_id.to_lowercase(),
            day: day.to_string(),
            service: service.to_string(),
            region: region.to_string(),
        }
    }
}

/// A figure, and what each resource of it cost, in the order they were met.
struct Figure {
    record: CostRecord,
    resources: Vec<(String, Amounts)>,
}

/// The account's figures with the resources' costs laid over them (`splitAwsCostsByResource`).
///
/// A figure of a day the resource read covered becomes its resources' costs and the rest, not
/// billed to a resource. A resource goes under the figure of its own Region, else under the
/// service's only figure of the day (an organization's are by account and service alone), else it
/// stays in the rest: it is never counted twice. The rest is never below nothing: when the
/// resources come to more than a figure read a little earlier, they are the newer figure. Each
/// basis is split the same way; the net rest is the amortized one with the credits, refunds and
/// discounts that are no resource's taken off, so the parts add up to the figure on every basis.
///
/// A figure of a day it did not cover is the whole of its service and Region: what it was split
/// into before is kept, and the rest is brought in line.
pub fn split(
    records: Vec<CostRecord>,
    costs: &[ResourceCost],
    covered: &HashSet<String>,
    places: &Places<'_>,
) -> Vec<CostRecord> {
    let mut split: Vec<CostRecord> = Vec::new();
    let mut figures: Vec<Figure> = Vec::new();
    let mut figure_of: HashMap<FigureKey, usize> = HashMap::new();
    let mut regions_of: HashMap<(String, String, String), BTreeSet<String>> = HashMap::new();
    for mut record in records {
        if !covered.contains(&record.day) {
            record.is_service_total = true;
            split.push(record);
            continue;
        }
        let key = FigureKey::new(
            &record.account_id,
            &record.day,
            &record.service,
            &record.region,
        );
        regions_of
            .entry((key.account_id.clone(), key.day.clone(), key.service.clone()))
            .or_default()
            .insert(record.region.clone());
        if let Some(figure) = figure_of.get(&key).and_then(|at| figures.get_mut(*at)) {
            let mut amounts = Amounts::of(&figure.record);
            amounts.add(Amounts::of(&record));
            figure.record.amount = amounts.billed;
            figure.record.amortized_amount = Some(amounts.amortized);
            figure.record.net_amount = Some(amounts.net);
        } else {
            figure_of.insert(key, figures.len());
            figures.push(Figure {
                record,
                resources: Vec::new(),
            });
        }
    }

    for cost in costs.iter().filter(|cost| covered.contains(&cost.day)) {
        let Some(place) = places.of(&cost.resource_id) else {
            continue;
        };
        let key = FigureKey::new(&place.account_id, &cost.day, &cost.service, &place.region);
        let at = figure_of.get(&key).copied().or_else(|| {
            let regions =
                regions_of.get(&(key.account_id.clone(), key.day.clone(), key.service.clone()))?;
            let only = (regions.len() == 1).then(|| regions.first()).flatten()?;
            let key = FigureKey {
                region: only.clone(),
                ..key
            };
            figure_of.get(&key).copied()
        });
        let Some(figure) = at.and_then(|at| figures.get_mut(at)) else {
            continue;
        };
        match figure
            .resources
            .iter_mut()
            .find(|(id, _)| *id == place.resource_id)
        {
            Some((_, amounts)) => amounts.add(cost.amounts),
            None => figure.resources.push((place.resource_id, cost.amounts)),
        }
    }

    for figure in figures {
        let mut placed = Amounts::default();
        for (resource_id, amounts) in figure.resources {
            if amounts.is_nothing() {
                continue;
            }
            placed.add(amounts);
            split.push(CostRecord {
                account_id: figure.record.account_id.clone(),
                day: figure.record.day.clone(),
                service: figure.record.service.clone(),
                region: figure.record.region.clone(),
                resource_id,
                currency: figure.record.currency.clone(),
                amount: amounts.billed,
                amortized_amount: Some(amounts.amortized),
                net_amount: Some(amounts.net),
                ..CostRecord::default()
            });
        }
        let whole = Amounts::of(&figure.record);
        // Exact, not rounded: the parts add up to the figure.
        let billed = (whole.billed - placed.billed).max(0.0);
        let amortized = (whole.amortized - placed.amortized).max(0.0);
        // The amortized rest, less what the figure's credits took that no resource's did.
        let net = amortized + (whole.net - whole.amortized) - (placed.net - placed.amortized);
        if billed >= EPSILON || amortized >= EPSILON || net.abs() >= EPSILON {
            split.push(CostRecord {
                resource_id: String::new(),
                amount: billed,
                amortized_amount: Some(amortized),
                net_amount: Some(net),
                ..figure.record
            });
        }
    }
    split
}

/// The days of a window, each as "2026-11-02" (`getCloudCostDays`).
pub fn days_of(window: Window) -> HashSet<String> {
    std::iter::successors(Some(window.start), |day| Some(*day + Duration::days(1)))
        .take_while(|day| *day < window.end)
        .map(to_day)
        .collect()
}

/// Why the costs per resource could not be read, in words the person can act on
/// (`describeAwsResourceCostFailure`): resource-level data not turned on, the action not
/// allowed, or anything else, read again tomorrow.
pub fn describe_failure(error: &ReadError) -> (CostState, String) {
    let ReadError::Cloud(error) = error else {
        return (
            CostState::Failed,
            "The read reached its limit before the costs per resource: they are read again tomorrow."
                .to_string(),
        );
    };
    let body = if error.body.is_empty() {
        error.message.as_str()
    } else {
        error.body.as_str()
    };
    let lower = body.to_lowercase();
    let is_not_turned_on = error_code(body) == "DataUnavailableException"
        || ["resource-level", "resource level", "opt in", "opt-in"]
            .iter()
            .any(|words| lower.contains(words));
    if is_not_turned_on {
        return (
            CostState::NotSetUp,
            "Resource-level data is not turned on for this account. Turn on resource-level data at daily granularity in the AWS Billing and Cost Management console's Cost Management preferences, from the organization's management account: AWS prepares it within 48 hours.".to_string(),
        );
    }
    if error.kind == FailureKind::Permission {
        return (
            CostState::NotAllowed,
            format!("The role may not read costs per resource ({RESOURCE_COST_ACTION}). Run the setup command again to allow it."),
        );
    }
    (CostState::Failed, error.message.chars().take(500).collect())
}

#[cfg(test)]
mod tests {
    use super::super::records::CLOUD_COST_DEFAULT_CURRENCY;
    use super::*;
    use crate::cloud_savings::cloud::CloudError;
    use chrono::{NaiveDate, TimeZone};
    use std::collections::BTreeMap;

    const EC2: &str = "Amazon Elastic Compute Cloud - Compute";

    /// What a test reads of a record: its Region, its resource, whether it is the service's
    /// total, and its billed, amortized and net amounts.
    type Told = (String, String, bool, f64, Option<f64>, Option<f64>);

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, 9, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    fn held(id: &str, account: &str, region: &str) -> TaggedResource {
        TaggedResource {
            provider_resource_id: id.to_string(),
            tags: BTreeMap::new(),
            region: region.to_string(),
            account_id: account.to_string(),
            is_live: true,
        }
    }

    fn record(day: &str, region: &str, billed: f64, amortized: f64, net: f64) -> CostRecord {
        CostRecord {
            account_id: "111111111111".to_string(),
            day: day.to_string(),
            service: EC2.to_string(),
            region: region.to_string(),
            currency: CLOUD_COST_DEFAULT_CURRENCY.to_string(),
            amount: billed,
            amortized_amount: Some(amortized),
            net_amount: Some(net),
            ..CostRecord::default()
        }
    }

    fn cost(day: &str, id: &str, billed: f64, amortized: f64, net: f64) -> ResourceCost {
        ResourceCost {
            day: day.to_string(),
            service: EC2.to_string(),
            resource_id: id.to_string(),
            amounts: Amounts {
                billed,
                amortized,
                net,
            },
        }
    }

    #[test]
    fn a_first_read_takes_the_14_days_kept_and_a_later_one_the_last_three() {
        let window = |start: &str| {
            Some(Window {
                start: day(start),
                end: day("2026-12-17"),
            })
        };
        assert_eq!(due_window(now(), None), window("2026-12-03"));
        assert_eq!(due_window(now(), Some("yesterday")), window("2026-12-03"));
        assert_eq!(due_window(now(), Some("2026-12-15T10:00:00.000Z")), None);
        assert_eq!(
            due_window(now(), Some("2026-12-15T09:00:00.000Z")),
            window("2026-12-13")
        );
        // Missed for longer: the days since, all of them, but no more than are kept.
        assert_eq!(
            due_window(now(), Some("2026-12-10T09:00:00.000Z")),
            window("2026-12-08")
        );
        assert_eq!(
            due_window(now(), Some("2026-06-01T09:00:00.000Z")),
            window("2026-12-03")
        );
    }

    #[test]
    fn the_costliest_services_are_asked_for_billed_or_amortized() {
        let of = |service: &str, day: &str, billed: f64, amortized: f64| CostRecord {
            service: service.to_string(),
            ..record(day, "us-east-1", billed, amortized, amortized)
        };
        let window = Window {
            start: day("2026-12-13"),
            end: day("2026-12-17"),
        };
        assert_eq!(
            services_to_ask(
                &[
                    of("Storage", "2026-12-14", 5.0, 5.0),
                    // Covered by a plan: billed nothing.
                    of("Compute", "2026-12-14", 0.0, 9.0),
                    of("Database", "2026-12-12", 99.0, 99.0),
                    of("", "2026-12-14", 99.0, 99.0),
                ],
                window
            ),
            ["Compute", "Storage"]
        );
    }

    #[test]
    fn a_resource_is_kept_under_the_id_oneuptime_holds_it_by() {
        let arn = "arn:aws:ec2:us-east-1:111111111111:instance/i-0abc";
        let mut archived = held(
            "arn:aws:ec2:us-east-1:111111111111:volume/vol-1",
            "111111111111",
            "us-east-1",
        );
        archived.is_live = false;
        let known = [
            held(arn, "111111111111", "us-east-1"),
            held(
                "arn:aws:rds:us-east-1:111111111111:db:orders",
                "",
                "us-east-1",
            ),
            held(
                "arn:aws:rds:eu-west-1:111111111111:db:orders",
                "",
                "eu-west-1",
            ),
            archived,
        ];
        let one = Places::new(&known, "111111111111");
        let place = |places: &Places<'_>, id: &str| {
            places
                .of(id)
                .map(|place| (place.resource_id, place.account_id, place.region))
        };
        let held_at = |id: &str, region: &str| {
            Some((
                id.to_string(),
                "111111111111".to_string(),
                region.to_string(),
            ))
        };
        assert_eq!(place(&one, "i-0ABC"), held_at(arn, "us-east-1"));
        assert_eq!(place(&one, arn), held_at(arn, "us-east-1"));
        // Two of one name: kept under Cost Explorer's own word for it.
        assert_eq!(place(&one, "orders"), held_at("orders", ""));
        assert_eq!(place(&one, "vol-1"), held_at("vol-1", ""));
        assert_eq!(
            place(&one, "arn:aws:sqs:eu-west-1:222222222222:jobs"),
            Some((
                "arn:aws:sqs:eu-west-1:222222222222:jobs".to_string(),
                "222222222222".to_string(),
                "eu-west-1".to_string()
            ))
        );
        // Of an organization, a plain id nobody holds names no account.
        assert_eq!(place(&Places::new(&known, ""), "vol-1"), None);
    }

    #[test]
    fn a_figure_becomes_its_resources_costs_and_the_rest() {
        let known = [held(
            "arn:aws:ec2:us-east-1:111111111111:instance/i-0abc",
            "111111111111",
            "us-east-1",
        )];
        let places = Places::new(&known, "111111111111");
        let covered = HashSet::from(["2026-12-15".to_string()]);
        let records = vec![
            record("2026-12-01", "us-east-1", 7.0, 7.0, 7.0),
            record("2026-12-15", "us-east-1", 10.0, 12.0, 11.0),
            record("2026-12-15", "eu-west-1", 4.0, 4.0, 4.0),
        ];
        let split = split(
            records,
            &[
                cost("2026-12-15", "i-0abc", 3.0, 5.0, 5.0),
                // In no figure's Region, and the service has two: it stays in the rest.
                cost("2026-12-15", "i-elsewhere", 1.0, 1.0, 1.0),
                cost("2026-12-01", "i-0abc", 1.0, 1.0, 1.0),
            ],
            &covered,
            &places,
        );
        let told: Vec<Told> = split
            .iter()
            .map(|record| {
                (
                    record.region.clone(),
                    arn_tail(&record.resource_id).to_string(),
                    record.is_service_total,
                    record.amount,
                    record.amortized_amount,
                    record.net_amount,
                )
            })
            .collect();
        let of = |region: &str, id: &str, total, billed, amortized, net| {
            (
                region.to_string(),
                id.to_string(),
                total,
                billed,
                Some(amortized),
                Some(net),
            )
        };
        assert_eq!(
            told,
            [
                // Not covered: the whole, whatever it was split into before.
                of("us-east-1", "", true, 7.0, 7.0, 7.0),
                of("us-east-1", "i-0abc", false, 3.0, 5.0, 5.0),
                // The rest carries the figure's credit, which is no resource's.
                of("us-east-1", "", false, 7.0, 7.0, 6.0),
                of("eu-west-1", "", false, 4.0, 4.0, 4.0),
            ]
        );

        // Two records for the same (account, day, service, region) merge amounts cleanly (lines 410-414)
        let dup = vec![
            record("2026-12-15", "us-east-1", 4.0, 5.0, 4.5),
            record("2026-12-15", "us-east-1", 6.0, 7.0, 6.5),
        ];
        let merged = super::split(dup, &[], &covered, &places);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].amount, 10.0);
        assert_eq!(merged[0].amortized_amount, Some(12.0));
        assert_eq!(merged[0].net_amount, Some(11.0));
    }

    #[test]
    fn an_organizations_resource_goes_under_its_services_only_figure() {
        let places = Places::new(&[], "");
        let covered = HashSet::from(["2026-12-15".to_string()]);
        let split = split(
            vec![record("2026-12-15", "", 2.0, 2.0, 2.0)],
            &[cost(
                "2026-12-15",
                "arn:aws:ec2:eu-west-1:111111111111:instance/i-1",
                // More than the figure, read a little earlier: the rest is nothing.
                2.5,
                2.5,
                2.5,
            )],
            &covered,
            &places,
        );
        assert_eq!(split.len(), 1, "{split:?}");
        assert_eq!(split[0].amount, 2.5);
        assert_eq!(split[0].region, "");
    }

    #[test]
    fn a_failure_is_said_in_words_the_person_can_act_on() {
        let refused = |body: &str| {
            ReadError::Cloud(CloudError::from_status("refused", 400, body.to_string()))
        };
        assert_eq!(
            describe_failure(&refused(
                r#"{"__type":"DataUnavailableException","Message":"x"}"#
            ))
            .0,
            CostState::NotSetUp
        );
        assert_eq!(
            describe_failure(&refused(
                r#"{"__type":"ValidationException","Message":"You haven't opted in: opt in to resource-level data"}"#
            ))
            .0,
            CostState::NotSetUp
        );
        let mut denied = CloudError::from_status("denied", 400, String::new());
        denied.kind = FailureKind::Permission;
        let (state, message) = describe_failure(&ReadError::Cloud(denied));
        assert_eq!(state, CostState::NotAllowed);
        assert!(message.contains("ce:GetCostAndUsageWithResources"));
        assert_eq!(
            describe_failure(&ReadError::BudgetSpent).0,
            CostState::Failed
        );
    }
}
