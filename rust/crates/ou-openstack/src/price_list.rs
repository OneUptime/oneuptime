//! WHAT AN OPENSTACK CLOUD'S USAGE COSTS (Node's `Common/Types/OpenStack/OpenStackPriceList.ts`):
//! the price list a person sets on a cloud, and what a period's usage comes to by it, line by
//! line. A flavor's own hourly price wins; otherwise its vCPU-hours and memory GB-hours are
//! priced, and a flavor whose size is not known is a line with no price.

use crate::usage::{round_usage, FlavorUsage, UsageQuantities};
use ou_kubernetes::js_builtins::{
    math_round, serialize_number, serialize_optional_number, trim, value_to_number, JsRecord,
};
use serde::{Deserializer as _, Serialize};
use serde_json::Value;

/// What a price list is in when it says nothing (`OPENSTACK_PRICE_LIST_DEFAULT_CURRENCY`).
pub const DEFAULT_CURRENCY: &str = "USD";

/// A cloud's prices (`OpenStackPriceList`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceList {
    /// Its currency, three letters.
    pub currency: String,
    /// Per vCPU-hour.
    #[serde(serialize_with = "serialize_number")]
    pub vcpu_hour: f64,
    /// Per memory GB-hour.
    #[serde(serialize_with = "serialize_number")]
    pub memory_gb_hour: f64,
    /// Per volume GB-hour.
    #[serde(serialize_with = "serialize_number")]
    pub volume_gb_hour: f64,
    /// Per floating IP hour.
    #[serde(serialize_with = "serialize_number")]
    pub floating_ip_hour: f64,
    /// Per image GB-hour.
    #[serde(serialize_with = "serialize_number")]
    pub image_gb_hour: f64,
    /// Per snapshot GB-hour.
    #[serde(serialize_with = "serialize_number")]
    pub snapshot_gb_hour: f64,
    /// Per instance-hour, by flavor name.
    #[serde(serialize_with = "crate::capacity::serialize_number_record")]
    pub flavor_hour: JsRecord<f64>,
    /// Per volume GB-hour, by volume type.
    #[serde(serialize_with = "crate::capacity::serialize_number_record")]
    pub volume_type_gb_hour: JsRecord<f64>,
    /// Whether shut-off instances cost nothing.
    pub leave_out_shut_off: bool,
}

/// What a cost line is of (`OpenStackCostLineKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CostLineKind {
    /// A flavor's instance-hours.
    Flavor,
    /// vCPU-hours.
    Vcpu,
    /// Memory GB-hours.
    Memory,
    /// Volume GB-hours.
    Volume,
    /// Floating IP hours.
    FloatingIp,
    /// Image GB-hours.
    Image,
    /// Snapshot GB-hours.
    Snapshot,
}

/// One line of what a period comes to (`OpenStackCostLine`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostLine {
    /// What it is of.
    pub kind: CostLineKind,
    /// A flavor's or a volume type's name.
    pub name: Option<String>,
    /// Its region.
    pub region_name: Option<String>,
    /// How much was used.
    #[serde(serialize_with = "serialize_number")]
    pub quantity: f64,
    /// Its price, when it has one.
    #[serde(serialize_with = "serialize_optional_number")]
    pub unit_price: Option<f64>,
    /// What it comes to, when it has a price.
    #[serde(serialize_with = "serialize_optional_number")]
    pub amount: Option<f64>,
}

/// What a period's usage comes to (`OpenStackUsageCost`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    /// The sum, to a ten-thousandth; `None` with no price list, or no line priced.
    #[serde(serialize_with = "serialize_optional_number")]
    pub amount: Option<f64>,
    /// The lines of what was used.
    pub lines: Vec<CostLine>,
    /// Those with no price.
    pub unpriced_line_count: usize,
}

/// `readPrice`: a price, or 0.
fn read_price(value: Option<&Value>) -> f64 {
    let price = value.map_or(f64::NAN, value_to_number);
    if price.is_finite() && price > 0.0 {
        price
    } else {
        0.0
    }
}

/// `readPrices`: the positive prices of an object, by name, in the order it lists them.
fn read_prices(value: Option<&Value>) -> JsRecord<f64> {
    let ordered: JsRecord<Value> = value
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default();
    read_ordered_prices(&ordered)
}

/// `readPrices` of an object read key by key.
fn read_ordered_prices(object: &JsRecord<Value>) -> JsRecord<f64> {
    let mut prices = JsRecord::new();
    for (name, price) in object.entries() {
        let price = read_price(Some(price));
        if !name.is_empty() && price > 0.0 {
            crate::capacity::assign(&mut prices, name, price);
        }
    }
    prices
}

/// `readOpenStackPriceList` of a cloud's `priceList` as JSON text: its flavor and volume type
/// prices keep the order the text lists them in, as Node read them (its key, which says whether
/// a comparison is still of the same prices, is written in that order).
pub fn read_price_list_text(text: &str) -> Option<PriceList> {
    struct Prices;
    impl<'de> serde::de::Visitor<'de> for Prices {
        type Value = Option<PriceList>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("any JSON value")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut access: M,
        ) -> Result<Self::Value, M::Error> {
            let mut fields = serde_json::Map::new();
            let mut flavor_hour = JsRecord::new();
            let mut volume_type_gb_hour = JsRecord::new();
            while let Some(key) = access.next_key::<String>()? {
                match key.as_str() {
                    "flavorHour" => {
                        flavor_hour = access.next_value::<crate::usage::LenientRecord>()?.0
                    }
                    "volumeTypeGbHour" => {
                        volume_type_gb_hour = access.next_value::<crate::usage::LenientRecord>()?.0;
                    }
                    _ => {
                        fields.insert(key, access.next_value::<Value>()?);
                    }
                }
            }
            Ok(price_list_of(
                &fields,
                read_ordered_prices(&flavor_hour),
                read_ordered_prices(&volume_type_gb_hour),
            ))
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut access: A,
        ) -> Result<Self::Value, A::Error> {
            while access.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }
    serde_json::Deserializer::from_str(text)
        .deserialize_any(Prices)
        .ok()
        .flatten()
}

/// `isOpenStackCurrency`: three letters, around any white space.
pub fn is_currency(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .map(trim)
        .is_some_and(|code| code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_alphabetic()))
}

/// `readOpenStackPriceList`: a cloud's `priceList`, or `None` when it prices nothing. Read its
/// JSON text with [`read_price_list_text`] to keep the order of its price maps.
pub fn read_price_list(value: Option<&Value>) -> Option<PriceList> {
    let record = value?.as_object()?;
    price_list_of(
        record,
        read_prices(record.get("flavorHour")),
        read_prices(record.get("volumeTypeGbHour")),
    )
}

/// A price list from its fields and its price maps.
fn price_list_of(
    record: &serde_json::Map<String, Value>,
    flavor_hour: JsRecord<f64>,
    volume_type_gb_hour: JsRecord<f64>,
) -> Option<PriceList> {
    let field = |name: &str| record.get(name);
    let list = PriceList {
        currency: if is_currency(field("currency")) {
            field("currency")
                .and_then(Value::as_str)
                .map(|code| trim(code).to_ascii_uppercase())
                .unwrap_or_else(|| DEFAULT_CURRENCY.to_string())
        } else {
            DEFAULT_CURRENCY.to_string()
        },
        vcpu_hour: read_price(field("vcpuHour")),
        memory_gb_hour: read_price(field("memoryGbHour")),
        volume_gb_hour: read_price(field("volumeGbHour")),
        floating_ip_hour: read_price(field("floatingIpHour")),
        image_gb_hour: read_price(field("imageGbHour")),
        snapshot_gb_hour: read_price(field("snapshotGbHour")),
        flavor_hour,
        volume_type_gb_hour,
        leave_out_shut_off: field("leaveOutShutOff") == Some(&Value::Bool(true)),
    };
    let has_any_price = list.vcpu_hour > 0.0
        || list.memory_gb_hour > 0.0
        || list.volume_gb_hour > 0.0
        || list.floating_ip_hour > 0.0
        || list.image_gb_hour > 0.0
        || list.snapshot_gb_hour > 0.0
        || !list.flavor_hour.is_empty()
        || !list.volume_type_gb_hour.is_empty();
    has_any_price.then_some(list)
}

/// `priced`.
fn priced(
    kind: CostLineKind,
    name: Option<&str>,
    region_name: Option<&str>,
    quantity: f64,
    price: f64,
) -> CostLine {
    CostLine {
        kind,
        name: name.map(str::to_string),
        region_name: region_name.map(str::to_string),
        quantity: round_usage(quantity),
        unit_price: (price > 0.0).then_some(price),
        amount: (price > 0.0).then_some(quantity * price),
    }
}

/// `x || 0` of a price.
fn or0(price: Option<&f64>) -> f64 {
    crate::capacity::or_zero(price.copied())
}

/// `getFlavorLines`.
fn flavor_lines(flavor: &FlavorUsage, list: Option<&PriceList>) -> Vec<CostLine> {
    let leave_out_shut_off = list.is_some_and(|list| list.leave_out_shut_off);
    let hours = flavor.running_hours
        + if leave_out_shut_off {
            0.0
        } else {
            flavor.shut_off_hours
        };
    if hours <= 0.0 {
        return Vec::new();
    }
    let name = flavor.name.as_deref();
    let region = flavor.region_name.as_deref();
    let flavor_price = match (name.filter(|name| !name.is_empty()), list) {
        (Some(name), Some(list)) => or0(list.flavor_hour.get(name)),
        _ => 0.0,
    };
    if flavor_price > 0.0 {
        return vec![priced(
            CostLineKind::Flavor,
            name,
            region,
            hours,
            flavor_price,
        )];
    }
    let (Some(vcpus), Some(ram_mib)) = (flavor.vcpus, flavor.ram_mib) else {
        return vec![priced(CostLineKind::Flavor, name, region, hours, 0.0)];
    };
    vec![
        priced(
            CostLineKind::Vcpu,
            name,
            region,
            hours * vcpus,
            list.map_or(0.0, |list| crate::capacity::or_zero(Some(list.vcpu_hour))),
        ),
        priced(
            CostLineKind::Memory,
            name,
            region,
            hours * (ram_mib / 1024.0),
            list.map_or(0.0, |list| {
                crate::capacity::or_zero(Some(list.memory_gb_hour))
            }),
        ),
    ]
}

/// `getOpenStackUsageCost`: what `quantities` come to by `price_list`.
pub fn usage_cost(quantities: &UsageQuantities, price_list: Option<&PriceList>) -> UsageCost {
    let mut lines: Vec<CostLine> = Vec::new();
    for (_, flavor) in quantities.flavors.entries() {
        lines.extend(flavor_lines(flavor, price_list));
    }
    for (kind, hours) in quantities.volume_gb_hours_by_type.entries() {
        let price = price_list.map_or(0.0, |list| {
            let by_type = or0(list.volume_type_gb_hour.get(kind));
            if by_type > 0.0 {
                by_type
            } else {
                crate::capacity::or_zero(Some(list.volume_gb_hour))
            }
        });
        lines.push(priced(
            CostLineKind::Volume,
            Some(kind),
            None,
            or0(Some(hours)),
            price,
        ));
    }
    let price_of = |price: fn(&PriceList) -> f64| {
        price_list.map_or(0.0, |list| crate::capacity::or_zero(Some(price(list))))
    };
    lines.push(priced(
        CostLineKind::FloatingIp,
        None,
        None,
        quantities.floating_ip_hours,
        price_of(|list| list.floating_ip_hour),
    ));
    lines.push(priced(
        CostLineKind::Image,
        None,
        None,
        quantities.image_gb_hours,
        price_of(|list| list.image_gb_hour),
    ));
    lines.push(priced(
        CostLineKind::Snapshot,
        None,
        None,
        quantities.snapshot_gb_hours,
        price_of(|list| list.snapshot_gb_hour),
    ));

    let used: Vec<CostLine> = lines
        .into_iter()
        .filter(|line| line.quantity > 0.0)
        .collect();
    let with_a_price = used.iter().filter(|line| line.amount.is_some()).count();
    let sum = used
        .iter()
        .filter_map(|line| line.amount)
        .fold(0.0, |total, amount| {
            total + crate::capacity::or_zero(Some(amount))
        });
    UsageCost {
        amount: if price_list.is_none() || (!used.is_empty() && with_a_price == 0) {
            None
        } else {
            Some(math_round(sum * 10_000.0) / 10_000.0)
        },
        unpriced_line_count: used.len() - with_a_price,
        lines: used,
    }
}

/// `getOpenStackUnpricedSummary`: whether some of a cost has no price, or all of it.
pub fn unpriced_summary(cost: &UsageCost) -> (bool, bool) {
    (
        cost.amount.is_some() && cost.unpriced_line_count > 0,
        cost.amount.is_none(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_list_text_ignores_non_object_json_and_unpriced_summary_reports_partial_and_none() {
        for raw in ["[]", "true", "-1", "42", "3.14", "\"usd\"", "null"] {
            assert!(
                read_price_list_text(raw).is_none(),
                "expected None for {raw}"
            );
        }
        assert_eq!(
            unpriced_summary(&UsageCost {
                amount: Some(12.5),
                unpriced_line_count: 1,
                lines: Vec::new(),
            }),
            (true, false)
        );
        assert_eq!(
            unpriced_summary(&UsageCost {
                amount: None,
                unpriced_line_count: 2,
                lines: Vec::new(),
            }),
            (false, true)
        );
    }
}
