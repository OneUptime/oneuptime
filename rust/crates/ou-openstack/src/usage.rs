//! WHAT EACH PROJECT USED (Node's `Common/Types/OpenStack/OpenStackProjectUsage.ts`).
//!
//! Every quarter of an hour, what each project holds now, multiplied by the time since the
//! last reading, is added to its month; at each midnight its month so far is kept as that day's
//! row. Everything here is pure: the rows are read and written by `OpenStack:RefreshUsage`.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_kubernetes::js_builtins::{math_round, serialize_number, value_to_number, JsRecord};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capacity::{or_zero, OrderedMap};

/// How often usage is read, in minutes (`OPENSTACK_USAGE_EVERY_MINUTES`).
pub const USAGE_EVERY_MINUTES: i64 = 15;
/// The longest a reading counts, in minutes (`OPENSTACK_USAGE_LONGEST_INTERVAL_MINUTES`): time a
/// cloud was silent past it is not counted.
pub const USAGE_LONGEST_INTERVAL_MINUTES: i64 = 60;
/// How long day rows are kept (`OPENSTACK_USAGE_DAY_ROWS_KEPT_DAYS`).
pub const USAGE_DAY_ROWS_KEPT_DAYS: i64 = 62;
/// How long month rows are kept (`OPENSTACK_USAGE_MONTH_ROWS_KEPT_MONTHS`).
pub const USAGE_MONTH_ROWS_KEPT_MONTHS: i64 = 13;
/// The hours in a month, as a price list counts them (`OPENSTACK_HOURS_IN_A_MONTH`).
pub const HOURS_IN_A_MONTH: f64 = 730.0;
/// An instance that is shut off (`OPENSTACK_INSTANCE_STATUS_SHUT_OFF`).
pub const INSTANCE_STATUS_SHUT_OFF: &str = "SHUTOFF";
/// Instance statuses that hold nothing (`OPENSTACK_USAGE_INSTANCE_STATUSES_HOLDING_NOTHING`).
pub const INSTANCE_STATUSES_HOLDING_NOTHING: [&str; 2] = ["SHELVED_OFFLOADED", "DELETED"];
/// Volume and snapshot statuses that hold nothing
/// (`OPENSTACK_USAGE_STORAGE_STATUSES_HOLDING_NOTHING`).
pub const STORAGE_STATUSES_HOLDING_NOTHING: [&str; 2] = ["error", "creating"];
/// The image status that holds its bytes (`OPENSTACK_USAGE_IMAGE_STATUS_HOLDING`).
pub const IMAGE_STATUS_HOLDING: &str = "active";

const MS_IN_AN_HOUR: f64 = 60.0 * 60.0 * 1000.0;
const MIB_IN_A_GB: f64 = 1024.0;
const BYTES_IN_A_MIB: f64 = 1024.0 * 1024.0;
const BYTES_IN_A_GB: f64 = 1024.0 * 1024.0 * 1024.0;

fn serialize_optional<S: serde::Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    ou_kubernetes::js_builtins::serialize_optional_number(value, serializer)
}

/// One flavor's hours in a period (`OpenStackFlavorUsage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlavorUsage {
    /// Its region.
    pub region_name: Option<String>,
    /// Its id.
    pub flavor_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
    /// Its vCPUs.
    #[serde(serialize_with = "serialize_optional")]
    pub vcpus: Option<f64>,
    /// Its memory, in MiB.
    #[serde(serialize_with = "serialize_optional")]
    pub ram_mib: Option<f64>,
    /// Hours its instances ran.
    #[serde(serialize_with = "serialize_number")]
    pub running_hours: f64,
    /// Hours they were shut off.
    #[serde(serialize_with = "serialize_number")]
    pub shut_off_hours: f64,
}

/// What a project used in a period (`OpenStackUsageQuantities`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageQuantities {
    /// By flavor, keyed `<region>/<flavor id>`.
    pub flavors: JsRecord<FlavorUsage>,
    /// Volume GB-hours by volume type.
    pub volume_gb_hours_by_type: JsRecord<f64>,
    /// Floating IP hours.
    pub floating_ip_hours: f64,
    /// Image GB-hours.
    pub image_gb_hours: f64,
    /// Snapshot GB-hours.
    pub snapshot_gb_hours: f64,
}

impl Serialize for UsageQuantities {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("UsageQuantities", 5)?;
        state.serialize_field("flavors", &self.flavors)?;
        state.serialize_field(
            "volumeGbHoursByType",
            &NumberRecord(&self.volume_gb_hours_by_type),
        )?;
        state.serialize_field("floatingIpHours", &Number(self.floating_ip_hours))?;
        state.serialize_field("imageGbHours", &Number(self.image_gb_hours))?;
        state.serialize_field("snapshotGbHours", &Number(self.snapshot_gb_hours))?;
        state.end()
    }
}

/// A number, as `JSON.stringify` writes it.
pub(crate) struct Number(pub(crate) f64);

impl Serialize for Number {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_number(&self.0, serializer)
    }
}

/// An object of numbers, as `JSON.stringify` writes it.
pub(crate) struct NumberRecord<'a>(pub(crate) &'a JsRecord<f64>);

impl Serialize for NumberRecord<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::capacity::serialize_number_record(self.0, serializer)
    }
}

/// What a project used, as its totals say it (`OpenStackUsageTotals`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    /// Instance-hours, shut off ones too.
    #[serde(serialize_with = "serialize_number")]
    pub instance_hours: f64,
    /// Of them, shut off.
    #[serde(serialize_with = "serialize_number")]
    pub shut_off_instance_hours: f64,
    /// Of them, of a flavor whose size is not known.
    #[serde(serialize_with = "serialize_number")]
    pub unknown_flavor_hours: f64,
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
    /// Image GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub image_gb_hours: f64,
    /// Snapshot GB-hours.
    #[serde(serialize_with = "serialize_number")]
    pub snapshot_gb_hours: f64,
}

/// What a project holds of one flavor now (`OpenStackFlavorHolding`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlavorHolding {
    /// Its region.
    pub region_name: Option<String>,
    /// Its id.
    pub flavor_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
    /// Its vCPUs.
    #[serde(serialize_with = "serialize_optional")]
    pub vcpus: Option<f64>,
    /// Its memory, in MiB.
    #[serde(serialize_with = "serialize_optional")]
    pub ram_mib: Option<f64>,
    /// Instances running.
    #[serde(serialize_with = "serialize_number")]
    pub running: f64,
    /// Instances shut off.
    #[serde(serialize_with = "serialize_number")]
    pub shut_off: f64,
}

/// What a project holds now (`OpenStackProjectHolding`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectHolding {
    /// The OpenStack project.
    pub open_stack_project_id: String,
    /// Its instances, by flavor.
    pub flavors: Vec<FlavorHolding>,
    /// Its volumes' GB, by type.
    #[serde(serialize_with = "crate::capacity::serialize_number_record")]
    pub volume_gb_by_type: JsRecord<f64>,
    /// Its floating IPs.
    #[serde(serialize_with = "serialize_number")]
    pub floating_ips: f64,
    /// Its images' GB.
    #[serde(serialize_with = "serialize_number")]
    pub image_gb: f64,
    /// Its snapshots' GB.
    #[serde(serialize_with = "serialize_number")]
    pub snapshot_gb: f64,
}

/// Instances of a project, region, flavor and status (`OpenStackUsageInstanceGroup`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageInstanceGroup {
    /// The project.
    pub open_stack_project_id: Option<String>,
    /// The region.
    pub region_name: Option<String>,
    /// The flavor.
    pub flavor_id: Option<String>,
    /// The status.
    pub status: Option<String>,
    /// How many.
    pub count: f64,
}

/// A flavor's size (`OpenStackUsageFlavorRow`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageFlavorRow {
    /// Its region.
    pub region_name: Option<String>,
    /// Its id.
    pub flavor_id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its vCPUs.
    pub vcpus: Option<f64>,
    /// Its memory, in bytes.
    pub memory_bytes: Option<f64>,
}

/// Bytes a project holds, of a type (`OpenStackUsageStorageGroup`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStorageGroup {
    /// The project.
    pub open_stack_project_id: Option<String>,
    /// The volume type.
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    /// How many bytes.
    pub bytes: f64,
}

/// Things a project holds (`OpenStackUsageCountGroup`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCountGroup {
    /// The project.
    pub open_stack_project_id: Option<String>,
    /// How many.
    pub count: f64,
}

/// What a cloud's projects hold now (`OpenStackUsageRows`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRows {
    /// Instances.
    pub instances: Vec<UsageInstanceGroup>,
    /// Flavors.
    pub flavors: Vec<UsageFlavorRow>,
    /// Volumes.
    pub volumes: Vec<UsageStorageGroup>,
    /// Floating IPs.
    pub floating_ips: Vec<UsageCountGroup>,
    /// Images.
    pub images: Vec<UsageStorageGroup>,
    /// Snapshots.
    pub snapshots: Vec<UsageStorageGroup>,
}

/// `getOpenStackFlavorUsageKey`.
pub fn flavor_usage_key(region_name: Option<&str>, flavor_id: Option<&str>) -> String {
    format!("{}/{}", region_name.unwrap_or(""), flavor_id.unwrap_or(""))
}

/// `readOpenStackUsageFlavorId`: a flavor's id without its region.
pub fn read_usage_flavor_id(external_id: &str, region_name: Option<&str>) -> String {
    let prefix = region_name
        .filter(|region| !region.is_empty())
        .map(|region| format!("{region}/"))
        .unwrap_or_default();
    match external_id.strip_prefix(prefix.as_str()) {
        Some(id) if !prefix.is_empty() => id.to_string(),
        _ => external_id.to_string(),
    }
}

/// `toFiniteNumber`: `Number(value)`, or 0 when not finite.
fn to_finite_number(value: Option<&Value>) -> f64 {
    let number = value.map_or(f64::NAN, value_to_number);
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// `toNumberOrNull` of this module: no value and "" are none, else `Number(value)` when finite.
fn number_or_null(value: Option<&Value>) -> Option<f64> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(value_to_number(value)).filter(|number| number.is_finite()),
    }
}

/// `roundOpenStackUsage`: to a millionth.
pub fn round_usage(value: f64) -> f64 {
    math_round(value * 1_000_000.0) / 1_000_000.0
}

/// `value || 0` of a number already read.
fn or0(value: Option<&f64>) -> f64 {
    or_zero(value.copied())
}

/// A JSON object read key by key in the order its text lists them, as `JSON.parse` keeps them;
/// anything else reads as an empty one.
#[derive(Debug, Default)]
pub(crate) struct LenientRecord(pub(crate) JsRecord<Value>);

impl<'de> Deserialize<'de> for LenientRecord {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Lenient;
        impl<'de> serde::de::Visitor<'de> for Lenient {
            type Value = LenientRecord;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut access: M,
            ) -> Result<Self::Value, M::Error> {
                let mut record = JsRecord::new();
                while let Some((key, value)) = access.next_entry::<String, Value>()? {
                    record.set(&key, value);
                }
                Ok(LenientRecord(record))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                while access.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(LenientRecord::default())
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(LenientRecord::default())
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(LenientRecord::default())
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(LenientRecord::default())
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(LenientRecord::default())
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(LenientRecord::default())
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(LenientRecord::default())
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(LenientRecord::default())
            }
        }
        deserializer.deserialize_any(Lenient)
    }
}

impl<'de> Deserialize<'de> for UsageQuantities {
    /// `readOpenStackUsageQuantities` of JSON text, the keys of its objects in the order the
    /// text lists them, as `JSON.parse` kept them for Node.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Quantities;
        impl<'de> serde::de::Visitor<'de> for Quantities {
            type Value = UsageQuantities;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut access: M,
            ) -> Result<Self::Value, M::Error> {
                let mut flavors = JsRecord::new();
                let mut types = JsRecord::new();
                let mut numbers: JsRecord<Value> = JsRecord::new();
                while let Some(key) = access.next_key::<String>()? {
                    match key.as_str() {
                        "flavors" => flavors = access.next_value::<LenientRecord>()?.0,
                        "volumeGbHoursByType" => types = access.next_value::<LenientRecord>()?.0,
                        _ => numbers.set(&key, access.next_value::<Value>()?),
                    }
                }
                Ok(quantities_of(&flavors, &types, &numbers))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                while access.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(UsageQuantities::default())
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(UsageQuantities::default())
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(UsageQuantities::default())
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(UsageQuantities::default())
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(UsageQuantities::default())
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(UsageQuantities::default())
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(UsageQuantities::default())
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(UsageQuantities::default())
            }
        }
        deserializer.deserialize_any(Quantities)
    }
}

/// `readOpenStackUsageQuantities` of the objects of a row's quantities, each in the order it was
/// listed.
fn quantities_of(
    flavors: &JsRecord<Value>,
    types: &JsRecord<Value>,
    numbers: &JsRecord<Value>,
) -> UsageQuantities {
    let mut quantities = UsageQuantities::default();
    let no_fields = serde_json::Map::new();
    for (key, flavor) in flavors.entries() {
        // `typeof flavor !== "object"` lets an array by, as an object with none of the fields;
        // and a key named `__proto__` is no key of the object it is assigned to.
        let flavor = match flavor {
            Value::Object(object) => object,
            Value::Array(_) => &no_fields,
            _ => continue,
        };
        if key == "__proto__" {
            continue;
        }
        let text = |name: &str| flavor.get(name).and_then(Value::as_str).map(str::to_string);
        quantities.flavors.set(
            key,
            FlavorUsage {
                region_name: text("regionName"),
                flavor_id: text("flavorId"),
                name: text("name"),
                vcpus: number_or_null(flavor.get("vcpus")),
                ram_mib: number_or_null(flavor.get("ramMib")),
                running_hours: to_finite_number(flavor.get("runningHours")),
                shut_off_hours: to_finite_number(flavor.get("shutOffHours")),
            },
        );
    }
    for (name, hours) in types.entries() {
        crate::capacity::assign(
            &mut quantities.volume_gb_hours_by_type,
            name,
            to_finite_number(Some(hours)),
        );
    }
    quantities.floating_ip_hours = to_finite_number(numbers.get("floatingIpHours"));
    quantities.image_gb_hours = to_finite_number(numbers.get("imageGbHours"));
    quantities.snapshot_gb_hours = to_finite_number(numbers.get("snapshotGbHours"));
    quantities
}

/// `readOpenStackUsageQuantities` of a value already read: its objects' keys in the order the
/// value holds them. Read JSON text with `serde_json::from_str::<UsageQuantities>` to keep the
/// order the text lists them in, as Node did.
pub fn read_usage_quantities(value: &Value) -> UsageQuantities {
    let Some(record) = value.as_object() else {
        return UsageQuantities::default();
    };
    let object = |name: &str| -> JsRecord<Value> {
        record
            .get(name)
            .and_then(Value::as_object)
            .map(|object| {
                object
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let numbers: JsRecord<Value> = record
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    quantities_of(&object("flavors"), &object("volumeGbHoursByType"), &numbers)
}

/// `holding.<record>[key] = (holding.<record>[key] || 0) + amount`.
fn add_to(record: &mut JsRecord<f64>, key: &str, amount: f64) {
    let total = or0(record.get(key)) + amount;
    crate::capacity::assign(record, key, total);
}

/// `getOpenStackProjectHoldings`: what each project holds now, from what is in the cloud.
pub fn project_holdings(rows: &UsageRows) -> Vec<ProjectHolding> {
    let mut flavors: std::collections::HashMap<String, &UsageFlavorRow> =
        std::collections::HashMap::new();
    for flavor in &rows.flavors {
        flavors.insert(
            flavor_usage_key(flavor.region_name.as_deref(), Some(&flavor.flavor_id)),
            flavor,
        );
    }
    let mut holdings: OrderedMap<ProjectHolding> = OrderedMap::default();

    for group in &rows.instances {
        let Some(id) = group
            .open_stack_project_id
            .as_deref()
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if group.count <= 0.0 {
            continue;
        }
        let flavor = flavors
            .get(&flavor_usage_key(
                group.region_name.as_deref(),
                group.flavor_id.as_deref(),
            ))
            .copied();
        let holding = holdings.entry_or(id, || empty_holding(id));
        let at = holding.flavors.iter().position(|entry| {
            entry.region_name == group.region_name && entry.flavor_id == group.flavor_id
        });
        let at = at.unwrap_or_else(|| {
            holding.flavors.push(FlavorHolding {
                region_name: group.region_name.clone(),
                flavor_id: group.flavor_id.clone(),
                name: flavor.and_then(|flavor| flavor.name.clone()),
                vcpus: flavor.and_then(|flavor| flavor.vcpus),
                ram_mib: flavor
                    .and_then(|flavor| flavor.memory_bytes)
                    .map(|bytes| bytes / BYTES_IN_A_MIB),
                running: 0.0,
                shut_off: 0.0,
            });
            holding.flavors.len() - 1
        });
        if let Some(line) = holding.flavors.get_mut(at) {
            if group.status.as_deref() == Some(INSTANCE_STATUS_SHUT_OFF) {
                line.shut_off += group.count;
            } else {
                line.running += group.count;
            }
        }
    }
    for group in &rows.volumes {
        if let Some(id) = group
            .open_stack_project_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            if group.bytes > 0.0 {
                let holding = holdings.entry_or(id, || empty_holding(id));
                let kind = group.kind.as_deref().unwrap_or("");
                add_to(
                    &mut holding.volume_gb_by_type,
                    kind,
                    group.bytes / BYTES_IN_A_GB,
                );
            }
        }
    }
    for group in &rows.floating_ips {
        if let Some(id) = group
            .open_stack_project_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            if group.count > 0.0 {
                holdings.entry_or(id, || empty_holding(id)).floating_ips += group.count;
            }
        }
    }
    for group in &rows.images {
        if let Some(id) = group
            .open_stack_project_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            if group.bytes > 0.0 {
                holdings.entry_or(id, || empty_holding(id)).image_gb += group.bytes / BYTES_IN_A_GB;
            }
        }
    }
    for group in &rows.snapshots {
        if let Some(id) = group
            .open_stack_project_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            if group.bytes > 0.0 {
                holdings.entry_or(id, || empty_holding(id)).snapshot_gb +=
                    group.bytes / BYTES_IN_A_GB;
            }
        }
    }
    holdings.into_values()
}

/// A project's holding with nothing in it yet.
fn empty_holding(id: &str) -> ProjectHolding {
    ProjectHolding {
        open_stack_project_id: id.to_string(),
        flavors: Vec::new(),
        volume_gb_by_type: JsRecord::new(),
        floating_ips: 0.0,
        image_gb: 0.0,
        snapshot_gb: 0.0,
    }
}

/// `addOpenStackUsage`: what `holding` held for `hours`, added to `quantities`.
pub fn add_usage(
    quantities: &UsageQuantities,
    holding: &ProjectHolding,
    hours: f64,
) -> UsageQuantities {
    let mut next = UsageQuantities {
        flavors: quantities.flavors.clone(),
        volume_gb_hours_by_type: quantities.volume_gb_hours_by_type.clone(),
        floating_ip_hours: round_usage(quantities.floating_ip_hours + holding.floating_ips * hours),
        image_gb_hours: round_usage(quantities.image_gb_hours + holding.image_gb * hours),
        snapshot_gb_hours: round_usage(quantities.snapshot_gb_hours + holding.snapshot_gb * hours),
    };
    for flavor in &holding.flavors {
        let key = flavor_usage_key(flavor.region_name.as_deref(), flavor.flavor_id.as_deref());
        let known = next.flavors.get(&key).cloned();
        next.flavors.set(
            &key,
            FlavorUsage {
                region_name: flavor.region_name.clone(),
                flavor_id: flavor.flavor_id.clone(),
                name: flavor
                    .name
                    .clone()
                    .or_else(|| known.as_ref().and_then(|known| known.name.clone())),
                vcpus: flavor
                    .vcpus
                    .or_else(|| known.as_ref().and_then(|known| known.vcpus)),
                ram_mib: flavor
                    .ram_mib
                    .or_else(|| known.as_ref().and_then(|known| known.ram_mib)),
                running_hours: round_usage(
                    or_zero(known.as_ref().map(|known| known.running_hours))
                        + flavor.running * hours,
                ),
                shut_off_hours: round_usage(
                    or_zero(known.as_ref().map(|known| known.shut_off_hours))
                        + flavor.shut_off * hours,
                ),
            },
        );
    }
    for (kind, gb) in holding.volume_gb_by_type.entries() {
        let total =
            round_usage(or0(next.volume_gb_hours_by_type.get(kind)) + or_zero(Some(*gb)) * hours);
        crate::capacity::assign(&mut next.volume_gb_hours_by_type, kind, total);
    }
    next
}

/// `sumOpenStackUsageQuantities`.
pub fn sum_usage_quantities<'a>(
    all: impl IntoIterator<Item = &'a UsageQuantities>,
) -> UsageQuantities {
    let mut sum = UsageQuantities::default();
    for quantities in all {
        for (key, flavor) in quantities.flavors.entries() {
            let known = sum.flavors.get(key).cloned();
            sum.flavors.set(
                key,
                FlavorUsage {
                    region_name: flavor.region_name.clone(),
                    flavor_id: flavor.flavor_id.clone(),
                    name: known
                        .as_ref()
                        .and_then(|known| known.name.clone())
                        .or_else(|| flavor.name.clone()),
                    vcpus: known
                        .as_ref()
                        .and_then(|known| known.vcpus)
                        .or(flavor.vcpus),
                    ram_mib: known
                        .as_ref()
                        .and_then(|known| known.ram_mib)
                        .or(flavor.ram_mib),
                    running_hours: round_usage(
                        or_zero(known.as_ref().map(|known| known.running_hours))
                            + flavor.running_hours,
                    ),
                    shut_off_hours: round_usage(
                        or_zero(known.as_ref().map(|known| known.shut_off_hours))
                            + flavor.shut_off_hours,
                    ),
                },
            );
        }
        for (kind, hours) in quantities.volume_gb_hours_by_type.entries() {
            let total =
                round_usage(or0(sum.volume_gb_hours_by_type.get(kind)) + or_zero(Some(*hours)));
            crate::capacity::assign(&mut sum.volume_gb_hours_by_type, kind, total);
        }
        sum.floating_ip_hours = round_usage(sum.floating_ip_hours + quantities.floating_ip_hours);
        sum.image_gb_hours = round_usage(sum.image_gb_hours + quantities.image_gb_hours);
        sum.snapshot_gb_hours = round_usage(sum.snapshot_gb_hours + quantities.snapshot_gb_hours);
    }
    sum
}

/// `getOpenStackUsageTotals`.
pub fn usage_totals(quantities: &UsageQuantities) -> UsageTotals {
    let mut totals = UsageTotals::default();
    for (_, flavor) in quantities.flavors.entries() {
        let hours = flavor.running_hours + flavor.shut_off_hours;
        totals.instance_hours += hours;
        totals.shut_off_instance_hours += flavor.shut_off_hours;
        if flavor.vcpus.is_none() || flavor.ram_mib.is_none() {
            totals.unknown_flavor_hours += hours;
        }
        totals.vcpu_hours += hours * or_zero(flavor.vcpus);
        totals.memory_gb_hours += hours * (or_zero(flavor.ram_mib) / MIB_IN_A_GB);
    }
    for (_, hours) in quantities.volume_gb_hours_by_type.entries() {
        totals.volume_gb_hours += *hours;
    }
    UsageTotals {
        instance_hours: round_usage(totals.instance_hours),
        shut_off_instance_hours: round_usage(totals.shut_off_instance_hours),
        unknown_flavor_hours: round_usage(totals.unknown_flavor_hours),
        vcpu_hours: round_usage(totals.vcpu_hours),
        memory_gb_hours: round_usage(totals.memory_gb_hours),
        volume_gb_hours: round_usage(totals.volume_gb_hours),
        floating_ip_hours: round_usage(quantities.floating_ip_hours),
        image_gb_hours: round_usage(quantities.image_gb_hours),
        snapshot_gb_hours: round_usage(quantities.snapshot_gb_hours),
    }
}

/// `hasOpenStackUsage`.
pub fn has_usage(quantities: &UsageQuantities) -> bool {
    let totals = usage_totals(quantities);
    totals.instance_hours > 0.0
        || totals.volume_gb_hours > 0.0
        || totals.floating_ip_hours > 0.0
        || totals.image_gb_hours > 0.0
        || totals.snapshot_gb_hours > 0.0
}

/// A part of a reading within one day (`OpenStackUsageSlice`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSlice {
    /// Its month, `YYYY-MM`.
    pub month: String,
    /// Its day, `YYYY-MM-DD`.
    pub day: String,
    /// Its hours.
    #[serde(serialize_with = "serialize_number")]
    pub hours: f64,
    /// Whether it ends at its day's midnight.
    pub ends_day: bool,
}

/// What a reading counts (`OpenStackUsageInterval`).
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageInterval {
    /// Its parts, day by day.
    pub slices: Vec<UsageSlice>,
    /// Hours the cloud was silent past the longest a reading counts.
    #[serde(serialize_with = "serialize_number")]
    pub not_counted_hours: f64,
    /// A day this reading finishes without a slice ending it.
    pub closes_day: Option<String>,
}

/// `toOpenStackUsageDay`.
pub fn usage_day(at: DateTime<Utc>) -> String {
    crate::js::iso(at)[..10].to_string()
}

/// `toOpenStackUsageMonth`.
pub fn usage_month(at: DateTime<Utc>) -> String {
    crate::js::iso(at)[..7].to_string()
}

/// `addUtcDays(startOfUtcDay(at), 1)`: the midnight after `at`.
fn next_midnight(at: DateTime<Utc>) -> DateTime<Utc> {
    let start = at
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map_or(at, |midnight| midnight.and_utc());
    start + ChronoDuration::days(1)
}

/// `getOpenStackUsageInterval`: the time since the last reading, at most an hour, day by day.
pub fn usage_interval(last_read_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> UsageInterval {
    let Some(last_read_at) = last_read_at.filter(|last| now > *last) else {
        return UsageInterval::default();
    };
    let longest = ChronoDuration::minutes(USAGE_LONGEST_INTERVAL_MINUTES);
    let elapsed = now - last_read_at;
    let from = if elapsed > longest {
        now - longest
    } else {
        last_read_at
    };
    let mut slices = Vec::new();
    let mut start = from;
    while start < now {
        let midnight = next_midnight(start);
        let end = if midnight <= now { midnight } else { now };
        slices.push(UsageSlice {
            month: usage_month(start),
            day: usage_day(start),
            hours: (end - start).num_milliseconds() as f64 / MS_IN_AN_HOUR,
            ends_day: end == midnight,
        });
        start = end;
    }
    let last_read_day = usage_day(last_read_at);
    let is_closed_by_a_slice = slices
        .iter()
        .any(|slice| slice.ends_day && slice.day == last_read_day);
    UsageInterval {
        slices,
        not_counted_hours: (elapsed.num_milliseconds() - (now - from).num_milliseconds()) as f64
            / MS_IN_AN_HOUR,
        closes_day: (last_read_day != usage_day(now) && !is_closed_by_a_slice)
            .then_some(last_read_day),
    }
}

/// Usage by period and project, in the order each was first set, as Node's `Map`s.
pub type UsageByPeriod = Vec<(String, Vec<(String, UsageQuantities)>)>;

/// What a reading adds up to (`OpenStackAppliedReading`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AppliedReading {
    /// Each month's projects.
    pub months: UsageByPeriod,
    /// Each day the reading closed, its month so far at that midnight.
    pub closed_days: UsageByPeriod,
    /// Hours counted, by month.
    pub counted_hours_by_month: Vec<(String, f64)>,
}

impl AppliedReading {
    /// `months.get(month)`.
    pub fn month(&self, month: &str) -> Option<&Vec<(String, UsageQuantities)>> {
        self.months
            .iter()
            .find(|(known, _)| known == month)
            .map(|(_, rows)| rows)
    }

    /// `countedHoursByMonth.get(month) || 0`.
    pub fn counted_hours(&self, month: &str) -> f64 {
        or_zero(
            self.counted_hours_by_month
                .iter()
                .find(|(known, _)| known == month)
                .map(|(_, hours)| *hours),
        )
    }
}

/// `map.set(key, value)` of a `Map` kept as a list.
fn set_in<V>(entries: &mut Vec<(String, V)>, key: &str, value: V) {
    match entries.iter_mut().find(|(known, _)| known == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key.to_string(), value)),
    }
}

/// `applyOpenStackUsageReading`: what each project held over each slice, added to its month;
/// each day a slice ends, its month so far kept as that day's.
pub fn apply_usage_reading(
    months: &UsageByPeriod,
    holdings: &[ProjectHolding],
    interval: &UsageInterval,
) -> AppliedReading {
    let mut applied = AppliedReading {
        months: months.clone(),
        ..AppliedReading::default()
    };
    if let Some(day) = &interval.closes_day {
        let month = &day[..day.len().min(7)];
        let rows = applied.month(month).cloned().unwrap_or_default();
        set_in(&mut applied.closed_days, day, rows);
    }
    for slice in &interval.slices {
        if applied.month(&slice.month).is_none() {
            applied.months.push((slice.month.clone(), Vec::new()));
        }
        let Some((_, rows)) = applied
            .months
            .iter_mut()
            .find(|(known, _)| *known == slice.month)
        else {
            continue;
        };
        for holding in holdings {
            let quantities = rows
                .iter()
                .find(|(id, _)| *id == holding.open_stack_project_id)
                .map(|(_, quantities)| quantities.clone())
                .unwrap_or_default();
            let next = add_usage(&quantities, holding, slice.hours);
            set_in(rows, &holding.open_stack_project_id, next);
        }
        let rows = rows.clone();
        let counted = applied.counted_hours(&slice.month) + slice.hours;
        set_in(&mut applied.counted_hours_by_month, &slice.month, counted);
        if slice.ends_day {
            set_in(&mut applied.closed_days, &slice.day, rows);
        }
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usage_flavor_id_and_lenient_deserialization_cover_all_non_object_shapes() {
        assert_eq!(
            read_usage_flavor_id("RegionOne/m1.small", Some("RegionOne")),
            "m1.small"
        );
        assert_eq!(read_usage_flavor_id("m1.small", None), "m1.small");
        assert_eq!(
            read_usage_flavor_id("RegionTwo/m1.small", Some("RegionOne")),
            "RegionTwo/m1.small"
        );

        // Non-object JSON values deserialize cleanly to default UsageQuantities and LenientRecord.
        for raw in ["[]", "true", "-5", "10", "2.5", "\"text\"", "null"] {
            let parsed: Result<UsageQuantities, _> = serde_json::from_str(raw);
            assert!(parsed.is_ok(), "failed UsageQuantities for {raw}");
            let nested = format!(r#"{{"flavors": {raw}, "volumeGbHoursByType": {raw}}}"#);
            let parsed_nested: Result<UsageQuantities, _> = serde_json::from_str(&nested);
            assert!(
                parsed_nested.is_ok(),
                "failed nested LenientRecord for {raw}"
            );
        }

        assert_eq!(
            read_usage_quantities(&json!("not-an-object")),
            UsageQuantities::default()
        );
        let from_val = read_usage_quantities(&json!({
            "flavors": {
                "r1/f1": { "regionName": "r1", "flavorId": "f1", "runningHours": 4.0, "shutOffHours": 1.0 }
            },
            "volumeGbHoursByType": { "ssd": 100.0 },
            "floatingIpHours": 2.0,
            "imageGbHours": 3.0,
            "snapshotGbHours": 4.0
        }));
        assert_eq!(from_val.floating_ip_hours, 2.0);
        assert_eq!(from_val.image_gb_hours, 3.0);
        assert_eq!(from_val.snapshot_gb_hours, 4.0);
        assert_eq!(from_val.volume_gb_hours_by_type.get("ssd"), Some(&100.0));
    }
}
