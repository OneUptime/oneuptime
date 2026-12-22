//! How a cost view's shared groups and custom line items come to its groups
//! (`Types/Cloud/CloudCostAllocation`): the buckets a read is drawn by, the days a line item
//! counts on, and a shared group's costs split across the view's other groups.
//!
//! Every amount is kept by a group's place in its view - the view's groups in their order -
//! and by the first day of its bucket.

use crate::cloud_cost::days::{
    add_months, days_in_month, month_start, CostWindow, CLOUD_COST_MAX_DAYS_BY_DAY,
};
use crate::cloud_cost::numbers::{js_number_text, js_round};
use chrono::{Duration, NaiveDate};
use ou_model_hooks::js;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// The most groups a view keeps: one made per tag value stops here
/// (`CLOUD_COST_MAX_GROUPS_PER_VIEW`).
pub const MAX_GROUPS_PER_VIEW: usize = 500;

/// How a read's figures are bucketed over time (`CloudCostAllocationInterval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Interval {
    /// A bucket a day.
    Day,
    /// A bucket a month.
    Month,
}

impl Interval {
    /// The interval a value names: "day" or "month".
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "day" => Some(Self::Day),
            "month" => Some(Self::Month),
            _ => None,
        }
    }

    /// The interval a window is read by (`getCloudCostAllocationInterval`): by the month when
    /// asked or when the window is longer than is read by the day, else by the day.
    pub fn of(window: CostWindow, asked: Option<Self>) -> Self {
        if asked == Some(Self::Month) || window.days() > CLOUD_COST_MAX_DAYS_BY_DAY {
            Self::Month
        } else {
            Self::Day
        }
    }

    /// The first day of the bucket a day is in (`toCloudCostBucket`).
    pub fn bucket(self, day: NaiveDate) -> NaiveDate {
        match self {
            Self::Day => day,
            Self::Month => month_start(day),
        }
    }

    /// Every bucket of a window, in order (`getCloudCostBuckets`).
    pub fn buckets(self, window: CostWindow) -> Vec<NaiveDate> {
        let mut buckets = Vec::new();
        let mut bucket = self.bucket(window.start);
        while bucket <= window.last_day {
            buckets.push(bucket);
            bucket = match self {
                Self::Day => bucket + Duration::days(1),
                Self::Month => add_months(bucket, 1),
            };
        }
        buckets
    }
}

/// How a shared group's costs are split (`CloudCostSharedSplit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum SharedSplit {
    /// The same amount to each of the other groups.
    Even,
    /// To each other group by its share of the month's cloud spend.
    #[default]
    Proportional,
    /// By the percentages the group names.
    Fixed,
    /// By what each namespace of a Kubernetes cluster cost that month.
    Kubernetes,
}

impl SharedSplit {
    /// The split a value names, `None` for any other value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Even" => Some(Self::Even),
            "Proportional" => Some(Self::Proportional),
            "Fixed" => Some(Self::Fixed),
            "Kubernetes" => Some(Self::Kubernetes),
            _ => None,
        }
    }

    /// The value a group stores.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Even => "Even",
            Self::Proportional => "Proportional",
            Self::Fixed => "Fixed",
            Self::Kubernetes => "Kubernetes",
        }
    }
}

/// A shared group's fixed split: each other group's ID and its percent
/// (`CloudCostSharedPercentages`).
pub type SharedPercentages = BTreeMap<String, f64>;

/// A group's ID as OneUptime writes one: 36 hex digits and dashes.
fn is_group_id(text: &str) -> bool {
    text.len() == 36
        && text
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

/// A shared group's fixed percentages as they are kept (`readCloudCostSharedPercentages`):
/// each a group's ID and a percent above 0, together 100 - or what to fix.
pub fn read_shared_percentages(value: Option<&Value>) -> Result<SharedPercentages, String> {
    let entries = match value {
        None | Some(Value::Null) => return Ok(SharedPercentages::new()),
        Some(Value::Object(entries)) => entries,
        Some(_) => {
            return Err("A shared group's percentages must be an object of each group's ID and its percent.".to_string());
        }
    };
    let mut percentages = SharedPercentages::new();
    let mut sum = 0.0;
    for (group_id, raw) in entries {
        let group_id = js::trim(group_id).to_lowercase();
        let percent = js::to_number(raw);
        if !is_group_id(&group_id) {
            return Err("A shared group's percentages must name each group by its ID.".to_string());
        }
        if !percent.is_finite() || percent <= 0.0 || percent > 100.0 {
            return Err(
                "Each group's share of a shared group must be a percent above 0 and at most 100."
                    .to_string(),
            );
        }
        percentages.insert(group_id, percent);
        sum += percent;
    }
    if !percentages.is_empty() && (sum - 100.0).abs() > 0.01 {
        return Err(format!(
            "A shared group's percentages must add up to 100. These add up to {}.",
            js_number_text(js_round(sum * 100.0) / 100.0)
        ));
    }
    Ok(percentages)
}

/// A charge or credit a cloud's bill does not carry (`CloudCostLineItemInput`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineItem {
    /// What it adds to the spend - or, a credit, takes off it.
    pub signed_amount: f64,
    /// Whether it counts once, on its day, and not every month.
    pub is_once: bool,
    /// The day of a one-off item; a monthly one's first month.
    pub start: NaiveDate,
    /// A monthly item's last month; none for one with no end.
    pub end: Option<NaiveDate>,
}

impl LineItem {
    /// What the item adds to each day of a window (`getCloudCostLineItemDays`): a one-off
    /// item all on its day, a monthly item spread evenly over each of its months' days - so a
    /// whole month comes to the whole amount, and part of a month to its part.
    pub fn days(&self, window: CostWindow) -> Vec<(NaiveDate, f64)> {
        if self.signed_amount == 0.0 {
            return Vec::new();
        }
        if self.is_once {
            return if self.start < window.start || self.start > window.last_day {
                Vec::new()
            } else {
                vec![(self.start, self.signed_amount)]
            };
        }
        let last_month = self.end.map(month_start);
        let mut days = Vec::new();
        let mut day = window.start.max(month_start(self.start));
        while day <= window.last_day {
            if last_month.is_some_and(|last| month_start(day) > last) {
                break;
            }
            days.push((day, self.signed_amount / f64::from(days_in_month(day))));
            day += Duration::days(1);
        }
        days
    }
}

/// Amounts by bucket: what a group holds, took or gave.
pub type BucketAmounts = BTreeMap<NaiveDate, f64>;

/// Each group's weight of a shared group's costs in a month, by the group's place.
pub type MonthWeights = BTreeMap<NaiveDate, BTreeMap<usize, f64>>;

/// Adds `amount` to a bucket; nothing of nothing.
pub fn add_to(amounts: &mut BucketAmounts, bucket: NaiveDate, amount: f64) {
    if amount != 0.0 {
        *amounts.entry(bucket).or_insert(0.0) += amount;
    }
}

/// A group as its view's shared costs are split (`CloudCostSplitGroup`).
#[derive(Debug, Clone, Copy)]
pub struct SplitGroup<'a> {
    /// Its ID, in lower case.
    pub id: &'a str,
    /// Whether its costs are split across the others.
    pub is_shared: bool,
    /// How.
    pub split: SharedSplit,
    /// The percentages of a fixed split.
    pub percentages: &'a SharedPercentages,
    /// A Kubernetes split's weights: each group's share of the cluster's namespaces' costs,
    /// by month. What they leave of 1 - idle capacity, a namespace no group takes - stays
    /// with the shared group.
    pub kubernetes_weights: Option<&'a MonthWeights>,
}

/// Where the shared groups' costs went (`CloudCostSplitResult`), by each group's place.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Split {
    /// What each group took of the shared groups, by bucket.
    pub received: Vec<BucketAmounts>,
    /// What each shared group gave away, by bucket.
    pub given: Vec<BucketAmounts>,
    /// What each other group took of each shared group over the whole read.
    pub shared_to: Vec<BTreeMap<usize, f64>>,
}

/// Each unshared group's weight for one bucket of a shared group's costs
/// (`getCloudCostSplitWeights`).
fn split_weights(
    groups: &[SplitGroup<'_>],
    shared: &SplitGroup<'_>,
    targets: &[usize],
    month: NaiveDate,
    month_spend: &MonthWeights,
) -> Vec<(usize, f64)> {
    let even = || {
        let weight = 1.0 / targets.len() as f64;
        targets.iter().map(|target| (*target, weight)).collect()
    };
    match shared.split {
        SharedSplit::Even => even(),
        SharedSplit::Kubernetes => shared
            .kubernetes_weights
            .and_then(|weights| weights.get(&month))
            .into_iter()
            .flatten()
            .filter(|(target, weight)| targets.contains(target) && **weight > 0.0)
            .map(|(target, weight)| (*target, *weight))
            .collect(),
        // What a percent names a group the view no longer has stays with the shared group.
        SharedSplit::Fixed => shared
            .percentages
            .iter()
            .filter_map(|(id, percent)| {
                let target = targets
                    .iter()
                    .copied()
                    .find(|target| groups.get(*target).is_some_and(|group| group.id == id))?;
                Some((target, percent / 100.0))
            })
            .collect(),
        SharedSplit::Proportional => {
            let spend_of = |target: &usize| {
                month_spend
                    .get(&month)
                    .and_then(|spend| spend.get(target))
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0)
            };
            let sum: f64 = targets
                .iter()
                .map(spend_of)
                .fold(0.0, |sum, spend| sum + spend);
            // A month the others spent nothing in is split evenly.
            if sum <= 0.0 {
                return even();
            }
            targets
                .iter()
                .map(|target| (*target, spend_of(target) / sum))
                .filter(|(_, weight)| *weight > 0.0)
                .collect()
        }
    }
}

/// The shared groups' costs split across the others, bucket by bucket
/// (`splitCloudCostSharedGroups`). `amounts` is what each group holds of its own, by its
/// place; `month_spend` each group's own cloud spend by month, which a proportional split
/// weighs by. Unallocated spend never takes a share, and a view with no unshared group keeps
/// its shared groups' costs where they are.
pub fn split_shared_groups(
    groups: &[SplitGroup<'_>],
    amounts: &[BucketAmounts],
    month_spend: &MonthWeights,
) -> Split {
    let mut split = Split {
        received: vec![BucketAmounts::new(); groups.len()],
        given: vec![BucketAmounts::new(); groups.len()],
        shared_to: vec![BTreeMap::new(); groups.len()],
    };
    let targets: Vec<usize> = (0..groups.len())
        .filter(|place| groups.get(*place).is_some_and(|group| !group.is_shared))
        .collect();
    if targets.is_empty() {
        return split;
    }
    for (place, shared) in groups.iter().enumerate().filter(|(_, g)| g.is_shared) {
        for (bucket, amount) in amounts.get(place).into_iter().flatten() {
            if *amount == 0.0 {
                continue;
            }
            let weights =
                split_weights(groups, shared, &targets, month_start(*bucket), month_spend);
            let mut given_away = 0.0;
            for (target, weight) in weights {
                let part = amount * weight;
                if let Some(received) = split.received.get_mut(target) {
                    add_to(received, *bucket, part);
                }
                if let Some(shared_to) = split.shared_to.get_mut(place) {
                    *shared_to.entry(target).or_insert(0.0) += part;
                }
                given_away += part;
            }
            if let Some(given) = split.given.get_mut(place) {
                add_to(given, *bucket, given_away);
            }
        }
    }
    split
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap_or_default()
    }

    fn window(start: &str, last_day: &str) -> CostWindow {
        CostWindow {
            start: day(start),
            last_day: day(last_day),
        }
    }

    fn group<'a>(
        id: &'a str,
        split: Option<SharedSplit>,
        none: &'a SharedPercentages,
    ) -> SplitGroup<'a> {
        SplitGroup {
            id,
            is_shared: split.is_some(),
            split: split.unwrap_or_default(),
            percentages: none,
            kubernetes_weights: None,
        }
    }

    #[test]
    fn a_window_is_read_by_the_day_up_to_three_months() {
        let quarter = window("2026-09-01", "2026-12-02");
        assert_eq!(quarter.days(), 93);
        assert_eq!(Interval::of(quarter, None), Interval::Day);
        assert_eq!(
            Interval::of(quarter, Some(Interval::Month)),
            Interval::Month
        );
        let longer = window("2026-08-31", "2026-12-02");
        assert_eq!(Interval::of(longer, Some(Interval::Day)), Interval::Month);
        assert_eq!(
            Interval::Month.buckets(longer),
            [
                day("2026-08-01"),
                day("2026-09-01"),
                day("2026-10-01"),
                day("2026-11-01"),
                day("2026-12-01")
            ]
        );
        assert_eq!(
            Interval::Day
                .buckets(window("2026-11-29", "2026-12-01"))
                .len(),
            3
        );
        assert_eq!(Interval::parse("week"), None);
    }

    #[test]
    fn percentages_name_groups_by_id_and_add_up_to_100() {
        let a = "0B6F3F9E-4D6C-4F43-9A8E-3C2F1D0E9B7A";
        let b = "1b6f3f9e-4d6c-4f43-9a8e-3c2f1d0e9b7a";
        let mut whole = serde_json::Map::new();
        whole.insert(format!(" {a} "), json!("62.5"));
        whole.insert(b.to_string(), json!(37.5));
        assert_eq!(
            read_shared_percentages(Some(&Value::Object(whole))),
            Ok(SharedPercentages::from([
                (a.to_lowercase(), 62.5),
                (b.to_string(), 37.5)
            ]))
        );
        assert_eq!(read_shared_percentages(None), Ok(SharedPercentages::new()));
        assert_eq!(
            read_shared_percentages(Some(&json!({}))),
            Ok(SharedPercentages::new())
        );
        let part = serde_json::Map::from_iter([(b.to_string(), json!(99.5))]);
        assert_eq!(
            read_shared_percentages(Some(&Value::Object(part))),
            Err(
                "A shared group's percentages must add up to 100. These add up to 99.5."
                    .to_string()
            )
        );
        assert_eq!(
            read_shared_percentages(Some(&json!({"payments": 100}))),
            Err("A shared group's percentages must name each group by its ID.".to_string())
        );
        let none = serde_json::Map::from_iter([(b.to_string(), json!(0))]);
        assert!(read_shared_percentages(Some(&Value::Object(none))).is_err());
        assert!(read_shared_percentages(Some(&json!([1]))).is_err());
    }

    #[test]
    fn a_monthly_item_is_spread_over_its_months_days_and_a_credit_takes_off() {
        let monthly = LineItem {
            signed_amount: 310.0,
            is_once: false,
            start: day("2026-10-20"),
            end: Some(day("2026-10-25")),
        };
        // Its first month counts from its first day, its last month to its last.
        let october = monthly.days(window("2026-09-28", "2026-11-03"));
        assert_eq!(october.len(), 31);
        assert_eq!(october.first(), Some(&(day("2026-10-01"), 10.0)));
        let credit = LineItem {
            signed_amount: -50.0,
            is_once: true,
            start: day("2026-11-02"),
            end: None,
        };
        assert_eq!(
            credit.days(window("2026-11-01", "2026-11-30")),
            [(day("2026-11-02"), -50.0)]
        );
        assert!(credit.days(window("2026-12-01", "2026-12-31")).is_empty());
    }

    #[test]
    fn a_shared_group_is_split_evenly_proportionally_or_by_its_percentages() {
        let none = SharedPercentages::new();
        let bucket = day("2026-11-05");
        let month = day("2026-11-01");
        let amounts = [
            BucketAmounts::from([(bucket, 30.0)]),
            BucketAmounts::from([(bucket, 10.0)]),
            BucketAmounts::from([(bucket, 100.0)]),
        ];
        let spend = MonthWeights::from([(month, BTreeMap::from([(0, 300.0), (1, 100.0)]))]);

        let even = [
            group("a", None, &none),
            group("b", None, &none),
            group("shared", Some(SharedSplit::Even), &none),
        ];
        let split = split_shared_groups(&even, &amounts, &spend);
        assert_eq!(split.received[0].get(&bucket), Some(&50.0));
        assert_eq!(split.received[1].get(&bucket), Some(&50.0));
        assert_eq!(split.given[2].get(&bucket), Some(&100.0));

        let proportional = [
            group("a", None, &none),
            group("b", None, &none),
            group("shared", Some(SharedSplit::Proportional), &none),
        ];
        let split = split_shared_groups(&proportional, &amounts, &spend);
        assert_eq!(split.received[0].get(&bucket), Some(&75.0));
        assert_eq!(split.received[1].get(&bucket), Some(&25.0));
        assert_eq!(split.shared_to[2], BTreeMap::from([(0, 75.0), (1, 25.0)]));
        // A month the others spent nothing in is split evenly.
        let split = split_shared_groups(&proportional, &amounts, &MonthWeights::new());
        assert_eq!(split.received[1].get(&bucket), Some(&50.0));

        // Percentages keep with the shared group what they name a group gone by.
        let percentages =
            SharedPercentages::from([("a".to_string(), 60.0), ("gone".to_string(), 40.0)]);
        let fixed = [
            group("a", None, &none),
            group("b", None, &none),
            SplitGroup {
                percentages: &percentages,
                ..group("shared", Some(SharedSplit::Fixed), &none)
            },
        ];
        let split = split_shared_groups(&fixed, &amounts, &spend);
        assert_eq!(split.received[0].get(&bucket), Some(&60.0));
        assert!(split.received[1].is_empty());
        assert_eq!(split.given[2].get(&bucket), Some(&60.0));
    }

    #[test]
    fn a_kubernetes_split_leaves_its_idle_capacity_where_it_is() {
        let none = SharedPercentages::new();
        let month = day("2026-11-01");
        let weights = MonthWeights::from([(month, BTreeMap::from([(0, 0.25), (1, 0.5)]))]);
        let groups = [
            group("a", None, &none),
            SplitGroup {
                kubernetes_weights: Some(&weights),
                ..group("cluster", Some(SharedSplit::Kubernetes), &none)
            },
        ];
        let amounts = [
            BucketAmounts::new(),
            BucketAmounts::from([(day("2026-11-07"), 80.0), (day("2026-12-01"), 40.0)]),
        ];
        let split = split_shared_groups(&groups, &amounts, &MonthWeights::new());
        // The shared group's own weight is nobody's: it keeps it, with the idle capacity.
        assert_eq!(
            split.received[0],
            BucketAmounts::from([(day("2026-11-07"), 20.0)])
        );
        assert_eq!(
            split.given[1],
            BucketAmounts::from([(day("2026-11-07"), 20.0)])
        );
    }

    #[test]
    fn a_view_of_shared_groups_alone_keeps_their_costs() {
        let none = SharedPercentages::new();
        let groups = [group("shared", Some(SharedSplit::Even), &none)];
        let amounts = [BucketAmounts::from([(day("2026-11-07"), 80.0)])];
        let split = split_shared_groups(&groups, &amounts, &MonthWeights::new());
        assert!(split.given[0].is_empty());
        assert!(split.received[0].is_empty());
        for (raw, s) in [
            ("Even", SharedSplit::Even),
            ("Proportional", SharedSplit::Proportional),
            ("Fixed", SharedSplit::Fixed),
            ("Kubernetes", SharedSplit::Kubernetes),
        ] {
            assert_eq!(SharedSplit::parse(raw), Some(s));
            assert_eq!(s.as_str(), raw);
        }
        assert_eq!(SharedSplit::parse("Unknown"), None);
    }
}
