//! WHAT THE SPEND PAGE READS (Node's `Common/Types/OpenStack/OpenStackSpendSnapshot.ts`): each
//! project's month in money where a price list or CloudKitty says it, and in usage where neither
//! does, worked out once a reading and kept on the cloud (`spendSnapshot`).

use crate::capacity::or_zero;
use crate::price_list::{usage_cost, CostLineKind, PriceList};
use crate::usage::{
    add_usage, has_usage, sum_usage_quantities, usage_month, usage_totals, ProjectHolding,
    UsageQuantities, UsageTotals,
};
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use ou_kubernetes::js_builtins::{
    compare_code_units, locale_compare_default, math_round, serialize_number,
    serialize_optional_number, JsRecord,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;

/// The projects that grew most, kept (`OPENSTACK_SPEND_GROWERS_KEPT`).
pub const GROWERS_KEPT: usize = 10;
/// The least growth a grower shows (`OPENSTACK_SPEND_SMALLEST_GROWTH`).
pub const SMALLEST_GROWTH: f64 = 0.01;
/// Domains kept (`OPENSTACK_SPEND_DOMAINS_KEPT`).
pub const DOMAINS_KEPT: usize = 200;
/// Flavors kept (`OPENSTACK_SPEND_FLAVORS_KEPT`).
pub const FLAVORS_KEPT: usize = 50;
/// Volume types kept (`OPENSTACK_SPEND_VOLUME_TYPES_KEPT`).
pub const VOLUME_TYPES_KEPT: usize = 50;
/// Days kept (`OPENSTACK_SPEND_DAYS_KEPT`).
pub const DAYS_KEPT: usize = 62;
/// Months kept (`OPENSTACK_SPEND_MONTHS_KEPT`).
pub const MONTHS_KEPT: usize = 13;

/// The facts a project's CloudKitty ratings are kept under, one per region (`rated:<region>`):
/// empty for a region whose CloudKitty is counted for another region that shares it.
pub const RATED_FACT_PREFIX: &str = "rated:";

/// `OPENSTACK_RATED_FACTS_SQL`: a project row's `rated:` facts, as one object.
pub const RATED_FACTS_SQL: &str = r#"(SELECT jsonb_object_agg("key", "value") FROM jsonb_each("facts") WHERE "key" LIKE 'rated:%')"#;

/// Where a project's cost came from (`OpenStackCostSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostSource {
    /// CloudKitty rated it.
    #[serde(rename = "cloudkitty")]
    CloudKitty,
    /// The cloud's price list priced it.
    #[serde(rename = "price-list")]
    PriceList,
}

/// `getOpenStackRatedFactKey`.
pub fn rated_fact_key(region_name: Option<&str>) -> String {
    format!("{RATED_FACT_PREFIX}{}", region_name.unwrap_or(""))
}

/// What CloudKitty rated a project in one period (`OpenStackRatedPeriod`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RatedPeriod {
    /// The total, summed over the regions.
    #[serde(serialize_with = "serialize_number")]
    pub total: f64,
    /// When the earliest of them was read.
    pub read_at: Option<String>,
}

/// `readOpenStackRatedByPeriod`: a project's `rated:<region>` facts, summed by period.
pub fn read_rated_by_period(value: Option<&Value>) -> JsRecord<RatedPeriod> {
    let Some(regions) = value.and_then(Value::as_object) else {
        return JsRecord::new();
    };
    rated_of_regions(regions.values())
}

/// [`read_rated_by_period`] of the facts as JSON text, read region by region in the order the
/// text lists them, as `JSON.parse` kept them for Node: the order its totals are added in.
pub fn read_rated_by_period_text(text: Option<&str>) -> JsRecord<RatedPeriod> {
    // Anything but an object reads as one with no regions.
    let Some(regions) =
        text.and_then(|text| serde_json::from_str::<crate::usage::LenientRecord>(text).ok())
    else {
        return JsRecord::new();
    };
    let entries = regions.0.entries();
    rated_of_regions(entries.into_iter().map(|(_, region)| region))
}

/// `readOpenStackRatedByPeriod` of each region's periods, in order.
fn rated_of_regions<'a>(regions: impl Iterator<Item = &'a Value>) -> JsRecord<RatedPeriod> {
    let mut rated: JsRecord<RatedPeriod> = JsRecord::new();
    for region in regions {
        let Some(periods) = region.as_object() else {
            continue;
        };
        for (period, record) in periods {
            let record = record.as_object();
            let total = record
                .and_then(|record| record.get("total"))
                .map_or(f64::NAN, ou_kubernetes::js_builtins::value_to_number);
            if !total.is_finite() || total <= 0.0 {
                continue;
            }
            let read_at = record
                .and_then(|record| record.get("readAt"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let known = rated.get(period).cloned();
            // `known.readAt && (!readAt || known.readAt < readAt) ? known.readAt : readAt`.
            let known_at = known
                .as_ref()
                .and_then(|known| known.read_at.clone())
                .filter(|at| !at.is_empty());
            let earliest = match known_at {
                Some(known_at)
                    if read_at.as_deref().is_none_or(|at| {
                        at.is_empty() || compare_code_units(&known_at, at) == Ordering::Less
                    }) =>
                {
                    Some(known_at)
                }
                _ => read_at,
            };
            rated.set(
                period,
                RatedPeriod {
                    total: or_zero(known.map(|known| known.total)) + total,
                    read_at: earliest,
                },
            );
        }
    }
    rated
}

/// What a project's period cost (`OpenStackProjectCost`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCost {
    /// The amount.
    #[serde(serialize_with = "serialize_optional_number")]
    pub amount: Option<f64>,
    /// Where it came from.
    pub source: Option<CostSource>,
    /// Lines with no price.
    pub unpriced_line_count: usize,
}

/// `getOpenStackProjectCost`: CloudKitty's rating where it has one, else the price list's.
pub fn project_cost(
    quantities: &UsageQuantities,
    price_list: Option<&PriceList>,
    rated: Option<&RatedPeriod>,
) -> ProjectCost {
    if let Some(rated) = rated.filter(|rated| rated.total > 0.0) {
        return ProjectCost {
            amount: Some(rated.total),
            source: Some(CostSource::CloudKitty),
            unpriced_line_count: 0,
        };
    }
    let cost = usage_cost(quantities, price_list);
    ProjectCost {
        source: cost.amount.map(|_| CostSource::PriceList),
        amount: cost.amount,
        unpriced_line_count: cost.unpriced_line_count,
    }
}

/// `startOfUtcMonth` shifted by `months`: `addUtcMonths(startOfUtcMonth(at), months)`.
pub fn month_start(at: DateTime<Utc>, months: i32) -> DateTime<Utc> {
    let index = at.year() * 12 + i32::try_from(at.month0()).unwrap_or(0) + months;
    let (year, month0) = (index.div_euclid(12), index.rem_euclid(12));
    Utc.with_ymd_and_hms(year, u32::try_from(month0).unwrap_or(0) + 1, 1, 0, 0, 0)
        .single()
        .unwrap_or(at)
}

fn hours_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    (to - from).num_milliseconds() as f64 / (60.0 * 60.0 * 1000.0)
}

/// `getOpenStackHoursLeftInMonth`.
pub fn hours_left_in_month(now: DateTime<Utc>) -> f64 {
    crate::capacity::js_max(0.0, hours_between(now, month_start(now, 1)))
}

/// `getOpenStackHoursSoFarInMonth`.
pub fn hours_so_far_in_month(now: DateTime<Utc>) -> f64 {
    crate::capacity::js_max(0.0, hours_between(month_start(now, 0), now))
}

/// `roundMoney`: to a ten-thousandth.
pub fn round_money(amount: f64) -> f64 {
    math_round(amount * 10_000.0) / 10_000.0
}

/// `getOpenStackOnCourseFor`: what a project's month comes to if it goes on as it is.
pub fn on_course_for(
    cost: &ProjectCost,
    holding: Option<&ProjectHolding>,
    price_list: Option<&PriceList>,
    now: DateTime<Utc>,
) -> Option<f64> {
    let amount = cost.amount?;
    let hours_so_far = hours_so_far_in_month(now);
    let hours_left = hours_left_in_month(now);
    if cost.source == Some(CostSource::CloudKitty) {
        return (hours_so_far >= 24.0)
            .then(|| round_money((amount / hours_so_far) * (hours_so_far + hours_left)));
    }
    let (Some(holding), Some(price_list)) = (holding, price_list) else {
        return Some(amount);
    };
    let per_hour = usage_cost(
        &add_usage(&UsageQuantities::default(), holding, 1.0),
        Some(price_list),
    )
    .amount;
    Some(round_money(amount + or_zero(per_hour) * hours_left))
}

/// `getOpenStackVcpuHoursOnCourseFor`.
pub fn vcpu_hours_on_course_for(
    quantities: &UsageQuantities,
    holding: Option<&ProjectHolding>,
    now: DateTime<Utc>,
) -> f64 {
    let so_far = usage_totals(quantities).vcpu_hours;
    let Some(holding) = holding else {
        return so_far;
    };
    let hours_left = hours_left_in_month(now);
    let mut vcpus_held = 0.0;
    for flavor in &holding.flavors {
        vcpus_held += (flavor.running + flavor.shut_off) * or_zero(flavor.vcpus);
    }
    so_far + vcpus_held * hours_left
}

/// One project as the Spend page lists it (`OpenStackSpendProject`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendProject {
    /// The project.
    pub open_stack_project_id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its domain.
    pub domain_id: Option<String>,
    /// Its domain's name.
    pub domain_name: Option<String>,
    /// This month so far.
    #[serde(serialize_with = "serialize_optional_number")]
    pub this_month: Option<f64>,
    /// Last month.
    #[serde(serialize_with = "serialize_optional_number")]
    pub last_month: Option<f64>,
    /// What this month comes to if it goes on as it is.
    #[serde(serialize_with = "serialize_optional_number")]
    pub on_course_for: Option<f64>,
    /// Where its cost came from.
    pub source: Option<CostSource>,
    /// vCPU-hours this month.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_hours: f64,
    /// Last month's, when last month was read.
    #[serde(serialize_with = "serialize_optional_number")]
    pub last_month_vcpu_hours: Option<f64>,
    /// What this month's come to if it goes on as it is.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_hours_on_course_for: f64,
    /// How much more than last month.
    #[serde(serialize_with = "serialize_optional_number")]
    pub growth: Option<f64>,
}

/// One domain (`OpenStackSpendDomain`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendDomain {
    /// The domain.
    pub domain_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
    /// Its projects.
    pub project_count: usize,
    /// This month.
    #[serde(serialize_with = "serialize_optional_number")]
    pub this_month: Option<f64>,
    /// Last month.
    #[serde(serialize_with = "serialize_optional_number")]
    pub last_month: Option<f64>,
    /// On course for.
    #[serde(serialize_with = "serialize_optional_number")]
    pub on_course_for: Option<f64>,
    /// vCPU-hours.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_hours: f64,
    /// Memory GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub memory_gb_hours: f64,
    /// Volume GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub volume_gb_hours: f64,
    /// Floating IP hours.
    #[serde(serialize_with = "serialize_number")]
    pub floating_ip_hours: f64,
}

/// One flavor's month (`OpenStackSpendFlavorRow`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendFlavorRow {
    /// Its name.
    pub name: Option<String>,
    /// Its id.
    pub flavor_id: Option<String>,
    /// Its region.
    pub region_name: Option<String>,
    /// Its vCPUs.
    #[serde(serialize_with = "serialize_optional_number")]
    pub vcpus: Option<f64>,
    /// Its memory, in MiB.
    #[serde(serialize_with = "serialize_optional_number")]
    pub ram_mib: Option<f64>,
    /// Instance-hours.
    #[serde(serialize_with = "serialize_number")]
    pub instance_hours: f64,
    /// Of them, shut off.
    #[serde(serialize_with = "serialize_number")]
    pub shut_off_instance_hours: f64,
    /// vCPU-hours.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_hours: f64,
    /// Memory GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub memory_gb_hours: f64,
    /// What it cost, where priced.
    #[serde(serialize_with = "serialize_optional_number")]
    pub amount: Option<f64>,
}

/// One volume type's month (`OpenStackSpendVolumeTypeRow`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendVolumeTypeRow {
    /// The type.
    #[serde(rename = "type")]
    pub kind: String,
    /// GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub gb_hours: f64,
    /// What it cost, where priced.
    #[serde(serialize_with = "serialize_optional_number")]
    pub amount: Option<f64>,
}

/// How much of a month was read (`OpenStackSpendCoverage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SpendCoverage {
    /// When it was first read.
    #[serde(default)]
    pub first_read_at: Option<String>,
    /// Hours counted.
    #[serde(default, serialize_with = "serialize_number")]
    pub counted_hours: f64,
    /// Hours the cloud was silent.
    #[serde(default, serialize_with = "serialize_number")]
    pub not_counted_hours: f64,
}

/// One day's usage (`OpenStackSpendDay`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendDay {
    /// The day.
    pub day: String,
    /// vCPU-hours.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_hours: f64,
    /// Memory GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub memory_gb_hours: f64,
    /// Volume GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub volume_gb_hours: f64,
    /// Floating IP hours.
    #[serde(serialize_with = "serialize_number")]
    pub floating_ip_hours: f64,
}

/// This month so far beside last month's same days (`OpenStackSpendComparison`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendComparison {
    /// Through which day of this month.
    pub through_day: String,
    /// The same day of last month.
    pub last_month_through_day: String,
    /// This month so far.
    #[serde(serialize_with = "serialize_optional_number")]
    pub this_month: Option<f64>,
    /// Last month to the same day.
    #[serde(serialize_with = "serialize_optional_number")]
    pub last_month: Option<f64>,
    /// vCPU-hours this month so far.
    #[serde(serialize_with = "serialize_number")]
    pub this_month_vcpu_hours: f64,
    /// Last month's to the same day.
    #[serde(serialize_with = "serialize_number")]
    pub last_month_vcpu_hours: f64,
    /// The price list it was priced by.
    pub price_list_key: String,
}

/// `getOpenStackSpendSource`.
pub fn spend_source(projects: &[SpendProject]) -> &'static str {
    let rated = projects
        .iter()
        .filter(|project| project.source == Some(CostSource::CloudKitty))
        .count();
    let priced = projects
        .iter()
        .filter(|project| project.source == Some(CostSource::PriceList))
        .count();
    match (rated > 0, priced > 0) {
        (true, true) => "cloudkitty-and-price-list",
        (true, false) => "cloudkitty",
        (false, true) => "price-list",
        (false, false) => "usage-only",
    }
}

/// `getOpenStackProjectGrowth`.
pub fn project_growth(
    on_course_for: Option<f64>,
    last_month: Option<f64>,
    vcpu_hours_on_course_for: f64,
    last_month_vcpu_hours: Option<f64>,
    is_last_month_read: bool,
) -> Option<f64> {
    if !is_last_month_read {
        return None;
    }
    Some(match on_course_for {
        Some(on_course_for) => on_course_for - or_zero(last_month),
        None => vcpu_hours_on_course_for - or_zero(last_month_vcpu_hours),
    })
}

/// The sign of a JavaScript comparer's number.
fn by_number(difference: f64) -> Ordering {
    difference.partial_cmp(&0.0).unwrap_or(Ordering::Equal)
}

/// `compareNullableDescending`.
fn nullable_descending(first: Option<f64>, second: Option<f64>) -> Ordering {
    by_number(second.unwrap_or(0.0) - first.unwrap_or(0.0))
}

/// `getOpenStackSpendGrowers`.
pub fn spend_growers(projects: &[SpendProject]) -> Vec<SpendProject> {
    let mut growers: Vec<SpendProject> = projects
        .iter()
        .filter(|project| {
            project
                .growth
                .is_some_and(|growth| growth >= SMALLEST_GROWTH)
        })
        .cloned()
        .collect();
    growers.sort_by(|first, second| {
        nullable_descending(first.growth, second.growth).then_with(|| {
            locale_compare_default(&first.open_stack_project_id, &second.open_stack_project_id)
        })
    });
    growers.truncate(GROWERS_KEPT);
    growers
}

/// `addNullable`.
fn add_nullable(first: Option<f64>, second: Option<f64>) -> Option<f64> {
    match (first, second) {
        (None, second) => second,
        (first, None) => first,
        (Some(first), Some(second)) => Some(first + second),
    }
}

/// `getOpenStackSpendDomains`: projects added up by domain.
pub fn spend_domains(rows: &[(&SpendProject, &UsageTotals)]) -> (Vec<SpendDomain>, usize) {
    let mut domains: crate::capacity::OrderedMap<SpendDomain> =
        crate::capacity::OrderedMap::default();
    let mut count = 0;
    for (project, totals) in rows {
        let key = project.domain_id.as_deref().unwrap_or("");
        let domain = domains.entry_or(key, || {
            count += 1;
            SpendDomain {
                domain_id: project.domain_id.clone(),
                name: project.domain_name.clone(),
                project_count: 0,
                this_month: None,
                last_month: None,
                on_course_for: None,
                vcpu_hours: 0.0,
                memory_gb_hours: 0.0,
                volume_gb_hours: 0.0,
                floating_ip_hours: 0.0,
            }
        });
        domain.project_count += 1;
        domain.this_month = add_nullable(domain.this_month, project.this_month);
        domain.last_month = add_nullable(domain.last_month, project.last_month);
        domain.on_course_for = add_nullable(domain.on_course_for, project.on_course_for);
        domain.vcpu_hours += totals.vcpu_hours;
        domain.memory_gb_hours += totals.memory_gb_hours;
        domain.volume_gb_hours += totals.volume_gb_hours;
        domain.floating_ip_hours += totals.floating_ip_hours;
    }
    let mut domains = domains.into_values();
    domains.sort_by(|first, second| {
        nullable_descending(first.this_month, second.this_month)
            .then_with(|| by_number(second.vcpu_hours - first.vcpu_hours))
            .then_with(|| {
                locale_compare_default(
                    first.name.as_deref().unwrap_or(""),
                    second.name.as_deref().unwrap_or(""),
                )
            })
    });
    domains.truncate(DOMAINS_KEPT);
    (domains, count)
}

/// What a month comes to by flavor and by volume type (`getOpenStackSpendBreakdown`).
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendBreakdown {
    /// By flavor, at most [`FLAVORS_KEPT`].
    pub by_flavor: Vec<SpendFlavorRow>,
    /// The flavors.
    pub flavor_count: usize,
    /// By volume type, at most [`VOLUME_TYPES_KEPT`].
    pub by_volume_type: Vec<SpendVolumeTypeRow>,
    /// The volume types.
    pub volume_type_count: usize,
}

/// `getOpenStackSpendBreakdown`.
pub fn spend_breakdown(
    quantities: &UsageQuantities,
    price_list: Option<&PriceList>,
) -> SpendBreakdown {
    let mut flavors: Vec<SpendFlavorRow> = quantities
        .flavors
        .entries()
        .into_iter()
        .map(|(_, flavor)| {
            let mut alone = UsageQuantities::default();
            alone.flavors.set("flavor", flavor.clone());
            let lines = usage_cost(&alone, price_list).lines;
            let priced: Vec<f64> = lines.iter().filter_map(|line| line.amount).collect();
            let hours = flavor.running_hours + flavor.shut_off_hours;
            SpendFlavorRow {
                name: flavor.name.clone(),
                flavor_id: flavor.flavor_id.clone(),
                region_name: flavor.region_name.clone(),
                vcpus: flavor.vcpus,
                ram_mib: flavor.ram_mib,
                instance_hours: hours,
                shut_off_instance_hours: flavor.shut_off_hours,
                vcpu_hours: hours * or_zero(flavor.vcpus),
                memory_gb_hours: hours * (or_zero(flavor.ram_mib) / 1024.0),
                amount: (!priced.is_empty()).then(|| {
                    round_money(
                        priced
                            .iter()
                            .fold(0.0, |total, amount| total + or_zero(Some(*amount))),
                    )
                }),
            }
        })
        .collect();
    let mut types: Vec<SpendVolumeTypeRow> = quantities
        .volume_gb_hours_by_type
        .entries()
        .into_iter()
        .map(|(kind, hours)| {
            let gb_hours = or_zero(Some(*hours));
            let mut alone = UsageQuantities::default();
            crate::capacity::assign(&mut alone.volume_gb_hours_by_type, kind, gb_hours);
            let line = usage_cost(&alone, price_list)
                .lines
                .into_iter()
                .find(|line| line.kind == CostLineKind::Volume);
            SpendVolumeTypeRow {
                kind: kind.to_string(),
                gb_hours,
                amount: line.and_then(|line| line.amount),
            }
        })
        .collect();
    let flavor_count = flavors.len();
    flavors.sort_by(|first, second| {
        nullable_descending(first.amount, second.amount)
            .then_with(|| by_number(second.vcpu_hours - first.vcpu_hours))
            .then_with(|| by_number(second.instance_hours - first.instance_hours))
            .then_with(|| {
                locale_compare_default(
                    first.name.as_deref().unwrap_or(""),
                    second.name.as_deref().unwrap_or(""),
                )
            })
    });
    flavors.truncate(FLAVORS_KEPT);
    let volume_type_count = types.len();
    types.sort_by(|first, second| {
        nullable_descending(first.amount, second.amount)
            .then_with(|| by_number(second.gb_hours - first.gb_hours))
            .then_with(|| locale_compare_default(&first.kind, &second.kind))
    });
    types.truncate(VOLUME_TYPES_KEPT);
    SpendBreakdown {
        by_flavor: flavors,
        flavor_count,
        by_volume_type: types,
        volume_type_count,
    }
}

/// `getOpenStackPriceListKey`: the price list as JSON, "" without one.
pub fn price_list_key(price_list: Option<&PriceList>) -> String {
    price_list
        .and_then(|list| serde_json::to_string(list).ok())
        .unwrap_or_default()
}

/// `getOpenStackSameDayLastMonth`: `YYYY-MM-DD` of last month, the last day where it has fewer.
pub fn same_day_last_month(day: &str) -> Option<String> {
    let date = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    let at = date.and_hms_opt(0, 0, 0)?.and_utc();
    let last_month = month_start(at, -1);
    let days_in_last_month = month_start(at, 0)
        .signed_duration_since(last_month)
        .num_days();
    let number = i64::from(date.day()).min(days_in_last_month);
    Some(format!("{}-{number:02}", usage_month(last_month)))
}

/// `addOpenStackSpendCoverage`.
pub fn add_spend_coverage(
    coverage: Option<&SpendCoverage>,
    counted_hours: f64,
    not_counted_hours: f64,
    counted_from: DateTime<Utc>,
) -> SpendCoverage {
    SpendCoverage {
        first_read_at: coverage
            .and_then(|coverage| coverage.first_read_at.clone())
            .or_else(|| (counted_hours > 0.0).then(|| crate::js::iso(counted_from))),
        counted_hours: or_zero(coverage.map(|coverage| coverage.counted_hours)) + counted_hours,
        not_counted_hours: or_zero(coverage.map(|coverage| coverage.not_counted_hours))
            + not_counted_hours,
    }
}

/// `getOpenStackSpendDay`: what a day added, from its month at this midnight and the last.
pub fn spend_day(
    day: &str,
    month_at_midnight: &UsageTotals,
    month_at_last_midnight: Option<&UsageTotals>,
) -> SpendDay {
    let since =
        |now: f64, before: Option<f64>| crate::capacity::js_max(0.0, now - before.unwrap_or(0.0));
    SpendDay {
        day: day.to_string(),
        vcpu_hours: since(
            month_at_midnight.vcpu_hours,
            month_at_last_midnight.map(|b| b.vcpu_hours),
        ),
        memory_gb_hours: since(
            month_at_midnight.memory_gb_hours,
            month_at_last_midnight.map(|b| b.memory_gb_hours),
        ),
        volume_gb_hours: since(
            month_at_midnight.volume_gb_hours,
            month_at_last_midnight.map(|b| b.volume_gb_hours),
        ),
        floating_ip_hours: since(
            month_at_midnight.floating_ip_hours,
            month_at_last_midnight.map(|b| b.floating_ip_hours),
        ),
    }
}

/// A project's names (`OpenStackProjectNames`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProjectNames {
    /// Its name.
    pub name: Option<String>,
    /// Its domain.
    pub domain_id: Option<String>,
    /// Its domain's name.
    pub domain_name: Option<String>,
}

/// What a reading says of one project (`OpenStackSpendProjectRead`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendProjectRead {
    /// The project as the page lists it.
    pub project: SpendProject,
    /// Its month's totals.
    pub totals: UsageTotals,
    /// Its month's cost.
    pub cost: ProjectCost,
    /// Last month's.
    pub last_month_cost: ProjectCost,
    /// Whether CloudKitty rated it.
    pub is_rated: bool,
    /// When.
    pub rated_at: Option<String>,
    /// Whether some of what it used has no price.
    pub is_partly_priced: bool,
}

/// What [`spend_project_read`] reads.
#[derive(Debug)]
pub struct ProjectReadInputs<'a> {
    /// The project.
    pub open_stack_project_id: &'a str,
    /// Its names.
    pub names: ProjectNames,
    /// This month's quantities.
    pub quantities: &'a UsageQuantities,
    /// Last month's.
    pub last_month_quantities: &'a UsageQuantities,
    /// What it holds now.
    pub holding: Option<&'a ProjectHolding>,
    /// The cloud's price list.
    pub price_list: Option<&'a PriceList>,
    /// What CloudKitty rated it, by period.
    pub rated: &'a JsRecord<RatedPeriod>,
    /// This month, `YYYY-MM`.
    pub this_month: &'a str,
    /// Last month.
    pub last_month: &'a str,
    /// Whether last month was read.
    pub is_last_month_read: bool,
    /// Now.
    pub now: DateTime<Utc>,
}

/// `getOpenStackSpendProjectRead`.
pub fn spend_project_read(inputs: &ProjectReadInputs<'_>) -> SpendProjectRead {
    let rated = inputs.rated.get(inputs.this_month);
    let cost = project_cost(inputs.quantities, inputs.price_list, rated);
    let last_month_cost = project_cost(
        inputs.last_month_quantities,
        inputs.price_list,
        inputs.rated.get(inputs.last_month),
    );
    let on_course = on_course_for(&cost, inputs.holding, inputs.price_list, inputs.now);
    let totals = usage_totals(inputs.quantities);
    let last_month_totals = usage_totals(inputs.last_month_quantities);
    let vcpu_on_course = vcpu_hours_on_course_for(inputs.quantities, inputs.holding, inputs.now);
    SpendProjectRead {
        project: SpendProject {
            open_stack_project_id: inputs.open_stack_project_id.to_string(),
            name: inputs.names.name.clone(),
            domain_id: inputs.names.domain_id.clone(),
            domain_name: inputs.names.domain_name.clone(),
            this_month: cost.amount,
            last_month: last_month_cost.amount,
            on_course_for: on_course,
            source: cost.source,
            vcpu_hours: totals.vcpu_hours,
            last_month_vcpu_hours: inputs
                .is_last_month_read
                .then_some(last_month_totals.vcpu_hours),
            vcpu_hours_on_course_for: vcpu_on_course,
            growth: project_growth(
                on_course,
                last_month_cost.amount,
                vcpu_on_course,
                Some(last_month_totals.vcpu_hours),
                inputs.is_last_month_read,
            ),
        },
        totals,
        is_rated: rated.is_some(),
        rated_at: rated.and_then(|rated| rated.read_at.clone()),
        is_partly_priced: inputs.price_list.is_some()
            && cost.source != Some(CostSource::CloudKitty)
            && has_usage(inputs.quantities)
            && (cost.amount.is_none() || cost.unpriced_line_count > 0),
        cost,
        last_month_cost,
    }
}

/// `addCosts`: the amounts there are, added up, or none.
fn add_costs(amounts: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let mut total: Option<f64> = None;
    for amount in amounts.flatten() {
        total = Some(or_zero(total) + amount);
    }
    total.map(round_money)
}

/// What [`spend_summary`] works out (part of `OpenStackSpendSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendSummary {
    /// The price list's currency.
    pub currency: Option<String>,
    /// Where the money came from.
    pub source: &'static str,
    /// The projects.
    pub project_count: usize,
    /// Of them, rated by CloudKitty.
    pub projects_rated_by_cloud_kitty: usize,
    /// When CloudKitty's newest rating was read.
    pub cloud_kitty_read_at: Option<String>,
    /// Of them, partly priced.
    pub projects_partly_priced: usize,
    /// This month.
    #[serde(serialize_with = "serialize_optional_number")]
    pub this_month: Option<f64>,
    /// Last month.
    #[serde(serialize_with = "serialize_optional_number")]
    pub last_month: Option<f64>,
    /// On course for.
    #[serde(serialize_with = "serialize_optional_number")]
    pub on_course_for: Option<f64>,
    /// This month's usage.
    pub usage: UsageTotals,
    /// Last month's.
    pub last_month_usage: Option<UsageTotals>,
    /// By flavor and volume type.
    #[serde(flatten)]
    pub breakdown: SpendBreakdown,
    /// By domain.
    pub domains: Vec<SpendDomain>,
    /// The domains.
    pub domain_count: usize,
    /// The projects that grew most.
    pub growers: Vec<SpendProject>,
}

/// `getOpenStackSpendSummary`.
pub fn spend_summary<'a>(
    reads: &[SpendProjectRead],
    this_month_quantities: impl IntoIterator<Item = &'a UsageQuantities>,
    last_month_quantities: impl IntoIterator<Item = &'a UsageQuantities>,
    price_list: Option<&PriceList>,
    is_last_month_read: bool,
) -> SpendSummary {
    let projects: Vec<SpendProject> = reads.iter().map(|read| read.project.clone()).collect();
    let this_month = sum_usage_quantities(this_month_quantities);
    let last_month = sum_usage_quantities(last_month_quantities);
    let mut cloud_kitty_read_at: Option<String> = None;
    for read in reads {
        if let Some(rated_at) = read.rated_at.as_deref().filter(|at| !at.is_empty()) {
            if cloud_kitty_read_at
                .as_deref()
                .is_none_or(|newest| compare_code_units(rated_at, newest) == Ordering::Greater)
            {
                cloud_kitty_read_at = Some(rated_at.to_string());
            }
        }
    }
    let rows: Vec<(&SpendProject, &UsageTotals)> = reads
        .iter()
        .map(|read| (&read.project, &read.totals))
        .collect();
    let (domains, domain_count) = spend_domains(&rows);
    SpendSummary {
        currency: price_list.map(|list| list.currency.clone()),
        source: spend_source(&projects),
        project_count: projects.len(),
        projects_rated_by_cloud_kitty: reads.iter().filter(|read| read.is_rated).count(),
        cloud_kitty_read_at,
        projects_partly_priced: reads.iter().filter(|read| read.is_partly_priced).count(),
        this_month: add_costs(reads.iter().map(|read| read.cost.amount)),
        last_month: is_last_month_read
            .then(|| add_costs(reads.iter().map(|read| read.last_month_cost.amount)))
            .flatten(),
        on_course_for: add_costs(projects.iter().map(|project| project.on_course_for)),
        usage: usage_totals(&this_month),
        last_month_usage: is_last_month_read.then(|| usage_totals(&last_month)),
        breakdown: spend_breakdown(&this_month, price_list),
        domains,
        domain_count,
        growers: spend_growers(&projects),
    }
}
