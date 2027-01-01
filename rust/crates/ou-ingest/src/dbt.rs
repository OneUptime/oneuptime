//! What dbt's artifacts say, read strictly (Node's `DbtArtifacts.ts` and the
//! pure parts of `DbtIngest.ts`).
//!
//! They come from outside: a manifest is read for its tables (models, seeds,
//! snapshots, sources) and tests, run results for how each node went, each
//! bounded and each field checked, so a malformed file is read as far as it is
//! sound and no further. Each test of a watched table is a check of type
//! `dbt Test`, run by dbt and never by OneUptime: its results are written as
//! the check's value - the rows it found failing - so its alert works as every
//! check's does.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_telemetry::kept_times::{is_metric_left_out, is_time_kept};
use ou_tz::{earlier, later};
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use uuid::Uuid;

/// The most tables, tests and results read of one upload (`MAX_DBT_NODES`).
pub const MAX_DBT_NODES: usize = 20_000;
/// The most results read of one upload (`MAX_DBT_RESULTS`).
pub const MAX_DBT_RESULTS: usize = 20_000;
/// The longest name kept (`MAX_NAME_LENGTH`).
const MAX_NAME_LENGTH: usize = 500;
/// The most tags kept of one table (`MAX_TAGS`).
const MAX_TAGS: usize = 50;
/// The most accepted values kept of one test (`MAX_ACCEPTED_VALUES`).
const MAX_ACCEPTED_VALUES: usize = 200;
/// The longest compiled SQL kept of a test (`MAX_DBT_COMPILED_CODE_LENGTH`).
pub const MAX_DBT_COMPILED_CODE_LENGTH: usize = 4000;
/// The longest message of a result kept (`MAX_DBT_MESSAGE_LENGTH`).
pub const MAX_DBT_MESSAGE_LENGTH: usize = 2000;
/// How often OneUptime counts a dbt test as running, for its alert's window
/// (`DBT_TEST_INTERVAL_IN_MINUTES`).
pub const DBT_TEST_INTERVAL_IN_MINUTES: i32 = 1440;
/// The longest check name kept (`getDbtTestCheckName`).
const MAX_CHECK_NAME_LENGTH: usize = 100;
/// The longest check description kept (`getDbtTestCheckFields`).
const MAX_CHECK_DESCRIPTION_LENGTH: usize = 500;
/// The longest column name a check keeps (`getDbtTestCheckFields`).
const MAX_CHECK_COLUMN_LENGTH: usize = 100;

/// A test of the project's dbt models (`DbtTest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbtTest {
    /// Its unique id: the check's `externalId`.
    pub unique_id: String,
    /// Its name.
    pub name: String,
    /// The generic test it is (`not_null`, `unique`, `accepted_values`, ...);
    /// none for a singular test.
    pub test_name: Option<String>,
    /// The table it tests, by unique id.
    pub attached_node: Option<String>,
    /// The column it tests.
    pub column_name: Option<String>,
    /// Its severity, lower case.
    pub severity: Option<String>,
    /// What the project says of it.
    pub description: Option<String>,
    /// Its compiled SQL.
    pub compiled_code: Option<String>,
    /// The values an `accepted_values` test accepts.
    pub accepted_values: Option<Vec<String>>,
}

/// A model, seed, snapshot or source: a table dbt builds or reads (`DbtTable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbtTable {
    /// Its unique id.
    pub unique_id: String,
    /// `model`, `seed`, `snapshot` or `source`.
    pub resource_type: String,
    /// Its name.
    pub name: String,
    /// Its database.
    pub database: Option<String>,
    /// Its schema.
    pub schema: Option<String>,
    /// The table's own name in the database: the alias, or a source's identifier.
    pub relation: String,
    /// What the project says of it.
    pub description: Option<String>,
    /// Its tags.
    pub tags: Vec<String>,
    /// Its owner, from its `meta` or its config's.
    pub owner: Option<String>,
    /// How it is built (`table`, `view`, `incremental`, ...).
    pub materialized: Option<String>,
    /// Its package.
    pub package_name: Option<String>,
    /// Its file in the project.
    pub path: Option<String>,
    /// The nodes it is built from, by unique id.
    pub depends_on: Vec<String>,
}

/// A manifest's tables by unique id, in the order dbt wrote them: one named twice keeps its
/// first place and its later node, as a JavaScript `Map` does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbtTables {
    list: Vec<DbtTable>,
    place: HashMap<String, usize>,
}

impl DbtTables {
    /// Keeps `table` (`Map.set`).
    pub fn insert(&mut self, table: DbtTable) {
        match self.place.get(&table.unique_id) {
            Some(&at) => self.list[at] = table,
            None => {
                self.place.insert(table.unique_id.clone(), self.list.len());
                self.list.push(table);
            }
        }
    }

    /// The table of `unique_id`.
    pub fn get(&self, unique_id: &str) -> Option<&DbtTable> {
        self.place.get(unique_id).map(|&at| &self.list[at])
    }

    /// Whether there is a table of `unique_id`.
    pub fn contains(&self, unique_id: &str) -> bool {
        self.place.contains_key(unique_id)
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Each, in the manifest's order.
    pub fn iter(&self) -> impl Iterator<Item = &DbtTable> {
        self.list.iter()
    }
}

/// What a manifest names: its project, its adapter, its tables by unique id, and its tests
/// (`DbtManifest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbtManifestRead {
    /// `metadata.project_name`.
    pub project_name: Option<String>,
    /// `metadata.adapter_type`, in lower case: the engine its tables are in.
    pub adapter_type: Option<String>,
    /// Its models, seeds, snapshots and sources.
    pub tables: DbtTables,
    /// Its tests.
    pub tests: Vec<DbtTest>,
}

/// The order dbt wrote a manifest's `nodes` and `sources` in, by key: what `Object.values` reads
/// them in, which the parsed body's map does not keep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbtNodeOrder {
    /// The keys of `manifest.nodes`.
    pub nodes: Vec<String>,
    /// The keys of `manifest.sources`.
    pub sources: Vec<String>,
}

/// How a node went, of those dbt writes (`DbtResultStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbtResultStatus {
    /// A model built.
    Success,
    /// A node that did not run (`error`, and `runtime error`).
    Error,
    /// A node dbt skipped.
    Skipped,
    /// A test the data passed.
    Pass,
    /// A test the data failed.
    Fail,
    /// A test that warned.
    Warn,
}

impl DbtResultStatus {
    /// The status as dbt writes it (`DbtResultStatus`'s values).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::Skipped => "skipped",
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Warn => "warn",
        }
    }

    /// `readStatus`: the status of a result, of those dbt writes; none for one it
    /// does not. `String(value || "")`: what is not text is read as JavaScript writes it.
    fn read(value: Option<&Value>) -> Option<Self> {
        let status = match value {
            None | Some(Value::Null | Value::Bool(false)) => String::new(),
            Some(Value::Number(number)) if number.as_f64() == Some(0.0) => String::new(),
            Some(other) => js_string(other).to_lowercase(),
        };
        match status.as_str() {
            "runtime error" | "error" => Some(Self::Error),
            "success" => Some(Self::Success),
            "skipped" => Some(Self::Skipped),
            "pass" => Some(Self::Pass),
            "fail" => Some(Self::Fail),
            "warn" => Some(Self::Warn),
            _ => None,
        }
    }
}

/// How one node of the invocation went (`DbtNodeResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct DbtNodeResult {
    /// The node, by unique id.
    pub unique_id: String,
    /// How it went.
    pub status: Option<DbtResultStatus>,
    /// When it ended: the latest `completed_at` of its timing.
    pub completed_at: Option<DateTime<Utc>>,
    /// What dbt said of it.
    pub message: Option<String>,
    /// The rows a test found failing.
    pub failures: Option<f64>,
    /// How long it took.
    pub execution_time_in_seconds: Option<f64>,
}

/// One invocation's `run_results.json` (`DbtRunResults`).
#[derive(Debug, Clone, PartialEq)]
pub struct DbtRunResults {
    /// dbt's invocation id, a UUID in lower case: one run of the project's pipeline.
    pub invocation_id: Option<String>,
    /// When dbt wrote the results; a clock that is far off is the producer's, read as now.
    pub generated_at: DateTime<Utc>,
    /// How long the invocation took.
    pub elapsed_time_in_seconds: Option<f64>,
    /// How each node went.
    pub results: Vec<DbtNodeResult>,
}

/// How the whole invocation went (`DbtInvocationOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct DbtInvocationOutcome {
    /// `COMPLETE`, or `FAIL` when a node errored or a test failed.
    pub state: &'static str,
    /// When it started: its end less its elapsed time.
    pub started_at: DateTime<Utc>,
    /// When it ended.
    pub ended_at: DateTime<Utc>,
    /// Which nodes failed, for a failed one.
    pub error_message: Option<String>,
}

/// What a test's check holds of it: what dbt decides, never what a person set
/// (`DbtTestCheckFields`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbtTestCheckFields {
    /// What the test is called on its table's Checks tab.
    pub name: String,
    /// What it tests.
    pub description: Option<String>,
    /// The column it tests.
    pub column_name: Option<String>,
    /// The values it accepts.
    pub accepted_values: Option<Vec<String>>,
    /// Its compiled SQL.
    pub custom_sql: Option<String>,
}

fn as_object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// `value` cut to its first `max` characters.
fn cut(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// `readText`: a string, trimmed, cut to `max`; none when it is not one or is empty.
fn read_text(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value.and_then(Value::as_str)?.trim();
    (!text.is_empty()).then(|| cut(text, max))
}

/// `readTextList`: the strings of a list, trimmed and cut, each once, at most `max`.
fn read_text_list(value: Option<&Value>, max: usize) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        if let Some(text) = read_text(Some(item), MAX_NAME_LENGTH) {
            if !texts.contains(&text) {
                texts.push(text);
            }
        }
        if texts.len() >= max {
            break;
        }
    }
    texts
}

/// `readNumber`: a finite number of at least 0.
fn read_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite() && *number >= 0.0)
}

/// `readDate`: a moment `Date.parse` reads, to the millisecond as a `Date` holds it.
fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value.and_then(Value::as_str)?;
    let at = crate::secondary_stores::parse_external_timestamp(text)?;
    DateTime::from_timestamp_millis(at.timestamp_millis())
}

/// `String(value)` of an accepted value, as JavaScript writes it.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number
            .as_f64()
            .filter(|n| n.fract() == 0.0 && n.abs() < 1e21)
            .map_or_else(|| number.to_string(), |n| format!("{n:.0}")),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `readOwner`: the owner its `meta` names, else its config's.
fn read_owner(node: &Map<String, Value>, config: Option<&Map<String, Value>>) -> Option<String> {
    let owner_of = |meta: Option<&Map<String, Value>>| {
        read_text(meta.and_then(|meta| meta.get("owner")), MAX_NAME_LENGTH)
    };
    owner_of(as_object(node.get("meta")))
        .or_else(|| owner_of(config.and_then(|config| as_object(config.get("meta")))))
}

/// `readTable`: a model, seed, snapshot or source with a unique id and a name.
fn read_table(node: &Map<String, Value>) -> Option<DbtTable> {
    let unique_id = read_text(node.get("unique_id"), MAX_NAME_LENGTH)?;
    let resource_type = read_text(node.get("resource_type"), 50)?;
    let name = read_text(node.get("name"), MAX_NAME_LENGTH)?;
    if !matches!(
        resource_type.as_str(),
        "model" | "seed" | "snapshot" | "source"
    ) {
        return None;
    }
    let config = as_object(node.get("config"));
    let relation = if resource_type == "source" {
        read_text(node.get("identifier"), MAX_NAME_LENGTH)
    } else {
        read_text(node.get("alias"), MAX_NAME_LENGTH)
    }
    .unwrap_or_else(|| name.clone());
    Some(DbtTable {
        database: read_text(node.get("database"), MAX_NAME_LENGTH),
        schema: read_text(node.get("schema"), MAX_NAME_LENGTH),
        relation,
        description: read_text(node.get("description"), MAX_DBT_MESSAGE_LENGTH),
        tags: read_text_list(node.get("tags"), MAX_TAGS),
        owner: read_owner(node, config),
        materialized: read_text(config.and_then(|config| config.get("materialized")), 100),
        package_name: read_text(node.get("package_name"), MAX_NAME_LENGTH),
        path: read_text(node.get("original_file_path"), MAX_NAME_LENGTH),
        depends_on: read_text_list(
            as_object(node.get("depends_on")).and_then(|depends| depends.get("nodes")),
            500,
        ),
        unique_id,
        resource_type,
        name,
    })
}

/// `readTest`.
fn read_test(node: &Map<String, Value>) -> Option<DbtTest> {
    let unique_id = read_text(node.get("unique_id"), MAX_NAME_LENGTH)?;
    let name = read_text(node.get("name"), MAX_NAME_LENGTH)?;
    if node.get("resource_type").and_then(Value::as_str) != Some("test") {
        return None;
    }
    let config = as_object(node.get("config"));
    let metadata = as_object(node.get("test_metadata"));
    let kwargs = metadata.and_then(|metadata| as_object(metadata.get("kwargs")));
    let depends_on = read_text_list(
        as_object(node.get("depends_on")).and_then(|depends| depends.get("nodes")),
        50,
    );
    let accepted_values: Vec<String> = kwargs
        .and_then(|kwargs| kwargs.get("values"))
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .take(MAX_ACCEPTED_VALUES)
                .map(js_string)
                .collect()
        })
        .unwrap_or_default();
    Some(DbtTest {
        unique_id,
        name,
        test_name: metadata.and_then(|metadata| read_text(metadata.get("name"), 200)),
        // A test older than dbt 1.5 names its table only among what it depends on.
        attached_node: read_text(node.get("attached_node"), MAX_NAME_LENGTH)
            .or_else(|| depends_on.into_iter().next()),
        column_name: read_text(node.get("column_name"), MAX_NAME_LENGTH).or_else(|| {
            read_text(
                kwargs.and_then(|kwargs| kwargs.get("column_name")),
                MAX_NAME_LENGTH,
            )
        }),
        severity: read_text(config.and_then(|config| config.get("severity")), 20)
            .map(|severity| severity.to_lowercase()),
        description: read_text(node.get("description"), MAX_DBT_MESSAGE_LENGTH),
        compiled_code: read_text(node.get("compiled_code"), MAX_DBT_COMPILED_CODE_LENGTH),
        accepted_values: (!accepted_values.is_empty()).then_some(accepted_values),
    })
}

/// `readDbtManifest`: the project, its adapter, and the tables and the tests of the first
/// [`MAX_DBT_NODES`] nodes of `nodes`, then `sources`, in the order dbt wrote them (`order`, of
/// the upload's body: [`read_dbt_node_order`]); in the map's own order where that is not known.
pub fn read_dbt_manifest(manifest: &Map<String, Value>, order: &DbtNodeOrder) -> DbtManifestRead {
    let metadata = as_object(manifest.get("metadata"));
    let mut read = DbtManifestRead {
        project_name: read_text(
            metadata.and_then(|metadata| metadata.get("project_name")),
            200,
        ),
        adapter_type: read_text(
            metadata.and_then(|metadata| metadata.get("adapter_type")),
            50,
        )
        .map(|adapter| adapter.to_lowercase()),
        ..DbtManifestRead::default()
    };
    let mut nodes_read = 0;
    for (group, keys) in [("nodes", &order.nodes), ("sources", &order.sources)] {
        let Some(nodes) = as_object(manifest.get(group)) else {
            continue;
        };
        let in_order: Box<dyn Iterator<Item = &Value>> = if keys.is_empty() {
            Box::new(nodes.values())
        } else {
            Box::new(keys.iter().filter_map(|key| nodes.get(key)))
        };
        for node in in_order {
            if nodes_read >= MAX_DBT_NODES {
                break;
            }
            let Some(node) = node.as_object() else {
                continue;
            };
            nodes_read += 1;
            if let Some(table) = read_table(node) {
                read.tables.insert(table);
                continue;
            }
            if let Some(test) = read_test(node) {
                read.tests.push(test);
            }
        }
    }
    read
}

/// The order of a manifest's `nodes` and `sources` in an upload's `body` (`{"manifest": ...}`),
/// as `Object.values` reads them: keys that are array indices first, in ascending order, then
/// the others as they were written, each once, where it first was. Nothing for a body that is
/// not JSON, or names no manifest.
pub fn read_dbt_node_order(body: &[u8]) -> DbtNodeOrder {
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let order = deserializer
        .deserialize_map(UploadVisitor)
        .unwrap_or_default();
    DbtNodeOrder {
        nodes: js_key_order(order.nodes),
        sources: js_key_order(order.sources),
    }
}

/// `OrdinaryOwnPropertyKeys`: the keys that are array indices, in ascending order, then the
/// rest in the order they came, each once.
fn js_key_order(keys: Vec<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut indices: Vec<(u32, String)> = Vec::new();
    let mut others: Vec<String> = Vec::new();
    for key in keys {
        if !seen.insert(key.clone()) {
            continue;
        }
        match array_index(&key) {
            Some(index) => indices.push((index, key)),
            None => others.push(key),
        }
    }
    indices.sort_unstable_by_key(|(index, _)| *index);
    indices
        .into_iter()
        .map(|(_, key)| key)
        .chain(others)
        .collect()
}

/// The array index a key is (`0` to `2^32 - 2`, written as JavaScript writes the number).
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index < u32::MAX)
}

/// Reads the body's `manifest` for its keys' order, passing over every value.
struct UploadVisitor;

impl<'de> Visitor<'de> for UploadVisitor {
    type Value = DbtNodeOrder;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a dbt upload")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut order = DbtNodeOrder::default();
        while let Some(key) = map.next_key::<String>()? {
            if key == "manifest" {
                // A body that names it twice is read for the last, as `JSON.parse` keeps it.
                order = map.next_value::<ManifestKeys>()?.0;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(order)
    }
}

/// A manifest's `nodes` and `sources` keys, in the order they came.
struct ManifestKeys(DbtNodeOrder);

impl<'de> serde::Deserialize<'de> for ManifestKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ManifestVisitor)
    }
}

struct ManifestVisitor;

impl<'de> Visitor<'de> for ManifestVisitor {
    type Value = ManifestKeys;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a dbt manifest")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut order = DbtNodeOrder::default();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "nodes" => order.nodes = map.next_value::<OrderedKeys>()?.0,
                "sources" => order.sources = map.next_value::<OrderedKeys>()?.0,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(ManifestKeys(order))
    }

    // What is not an object names no nodes.
    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(ManifestKeys(DbtNodeOrder::default()))
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(ManifestKeys(DbtNodeOrder::default()))
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(ManifestKeys(DbtNodeOrder::default()))
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(ManifestKeys(DbtNodeOrder::default()))
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(ManifestKeys(DbtNodeOrder::default()))
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(ManifestKeys(DbtNodeOrder::default()))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(ManifestKeys(DbtNodeOrder::default()))
    }
}

/// An object's keys in the order they came; none for what is not an object.
struct OrderedKeys(Vec<String>);

impl<'de> serde::Deserialize<'de> for OrderedKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(KeysVisitor)
    }
}

struct KeysVisitor;

impl<'de> Visitor<'de> for KeysVisitor {
    type Value = OrderedKeys;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a manifest's nodes")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut keys = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            map.next_value::<IgnoredAny>()?;
            keys.push(key);
        }
        Ok(OrderedKeys(keys))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(OrderedKeys(Vec::new()))
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(OrderedKeys(Vec::new()))
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(OrderedKeys(Vec::new()))
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(OrderedKeys(Vec::new()))
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(OrderedKeys(Vec::new()))
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(OrderedKeys(Vec::new()))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(OrderedKeys(Vec::new()))
    }
}

/// A number as JavaScript keeps it in JSON: a whole one without a fraction.
fn js_number(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        // Whole and within 2^53: exactly an integer.
        #[allow(clippy::cast_possible_truncation)]
        return Value::from(number as i64);
    }
    serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number)
}

/// `buildDataAssetDbtNode`: the node dbt says a table is, and how its last build went - its
/// status, when it ended, how long it took and what dbt said - when the run results say.
pub fn dbt_node_json(
    table: &DbtTable,
    project_name: &str,
    result: Option<&DbtNodeResult>,
    read_at: DateTime<Utc>,
) -> Value {
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let last_run = result
        .and_then(|result| Some((result, result.status?)))
        .map_or(Value::Null, |(result, status)| {
            json!({
                "status": status.as_str(),
                "completedAt": result.completed_at.map(iso),
                "executionTimeInSeconds": result.execution_time_in_seconds.map(js_number),
                "message": result.message,
            })
        });
    json!({
        "uniqueId": table.unique_id,
        "resourceType": table.resource_type,
        "projectName": project_name,
        "packageName": table.package_name,
        "materialized": table.materialized,
        "path": table.path,
        "tags": table.tags,
        "owner": table.owner,
        "readAt": iso(read_at),
        "lastRun": last_run,
    })
}

/// `readCompletedAt`: the latest `completed_at` of a result's timing.
fn read_completed_at(timing: Option<&Value>) -> Option<DateTime<Utc>> {
    timing
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|step| {
            read_date(as_object(Some(step)).and_then(|step| step.get("completed_at")))
        })
        .max()
}

/// Whether `text` is a UUID written with its dashes (`UUID_PATTERN`).
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// `readDbtRunResults`: the invocation and the first [`MAX_DBT_RESULTS`] results;
/// none for what is not run results.
pub fn read_dbt_run_results(
    value: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<DbtRunResults> {
    let results = value.get("results").and_then(Value::as_array)?;
    let metadata = as_object(value.get("metadata"));
    let invocation_id = read_text(
        metadata.and_then(|metadata| metadata.get("invocation_id")),
        100,
    );
    // A clock that is off says a time to come, or one of many years ago: the results are taken as
    // now. Those of an older history keep their time, and no metric is made of them.
    let is_kept =
        |at: &DateTime<Utc>| *at <= now + ChronoDuration::minutes(5) && is_time_kept(*at, now);
    let generated_at = read_date(metadata.and_then(|metadata| metadata.get("generated_at")));
    let mut read = Vec::new();
    for result in results.iter().take(MAX_DBT_RESULTS) {
        let Some(result) = result.as_object() else {
            continue;
        };
        let Some(unique_id) = read_text(result.get("unique_id"), MAX_NAME_LENGTH) else {
            continue;
        };
        read.push(DbtNodeResult {
            unique_id,
            status: DbtResultStatus::read(result.get("status")),
            completed_at: read_completed_at(result.get("timing")).filter(is_kept),
            message: read_text(result.get("message"), MAX_DBT_MESSAGE_LENGTH),
            failures: read_number(result.get("failures")).map(f64::floor),
            execution_time_in_seconds: read_number(result.get("execution_time")),
        });
    }
    Some(DbtRunResults {
        invocation_id: invocation_id
            .filter(|id| is_uuid(id))
            .map(|id| id.to_lowercase()),
        generated_at: generated_at
            .filter(|at| is_kept(at) || is_metric_left_out(*at, now))
            .unwrap_or(now),
        elapsed_time_in_seconds: read_number(value.get("elapsed_time")),
        results: read,
    })
}

/// `getDbtInvocationOutcome`: how the whole invocation went, failed when any
/// node errored or a test failed.
pub fn dbt_invocation_outcome(run_results: &DbtRunResults) -> DbtInvocationOutcome {
    let failed: Vec<&DbtNodeResult> = run_results
        .results
        .iter()
        .filter(|result| {
            matches!(
                result.status,
                Some(DbtResultStatus::Error | DbtResultStatus::Fail)
            )
        })
        .collect();
    let ended_at = run_results.generated_at;
    let elapsed_ms = (run_results.elapsed_time_in_seconds.unwrap_or(0.0) * 1000.0).round();
    let started_at = earlier(
        ended_at,
        ChronoDuration::try_milliseconds(elapsed_ms as i64),
    );
    if failed.is_empty() {
        return DbtInvocationOutcome {
            state: "COMPLETE",
            started_at,
            ended_at,
            error_message: None,
        };
    }
    let lines: Vec<String> = failed
        .iter()
        .take(10)
        .map(|result| match &result.message {
            Some(message) => format!("{}: {message}", result.unique_id),
            None => result.unique_id.clone(),
        })
        .collect();
    let mut message = vec![format!(
        "{} of {} nodes failed.",
        failed.len(),
        run_results.results.len()
    )];
    message.extend(lines.iter().cloned());
    if failed.len() > lines.len() {
        message.push(format!("And {} more.", failed.len() - lines.len()));
    }
    DbtInvocationOutcome {
        state: "FAIL",
        started_at,
        ended_at,
        error_message: Some(cut(&message.join("\n"), MAX_DBT_MESSAGE_LENGTH)),
    }
}

/// `getDbtTestRunStatus`: what a test's result is called on its check; none
/// for a test that did not run (skipped), whose last result stands.
pub fn dbt_test_run_status(status: Option<DbtResultStatus>) -> Option<&'static str> {
    match status? {
        DbtResultStatus::Pass | DbtResultStatus::Success => Some("Passed"),
        DbtResultStatus::Fail => Some("Failed"),
        DbtResultStatus::Warn => Some("Warned"),
        DbtResultStatus::Error => Some("Errored"),
        DbtResultStatus::Skipped => None,
    }
}

/// `getDbtTestValue`: a test result as a check reads it - the rows it found
/// failing; 0 for a pass, none for a test that did not decide.
pub fn dbt_test_value(result: &DbtNodeResult) -> Option<f64> {
    match result.status? {
        DbtResultStatus::Pass => Some(0.0),
        // dbt counts the failing rows; a test that only says it failed found at least one.
        DbtResultStatus::Fail | DbtResultStatus::Warn => {
            Some(result.failures.unwrap_or(1.0).max(1.0))
        }
        _ => None,
    }
}

/// `getDbtTestCheckName`: what a test is called on its table's Checks tab,
/// `not_null: order_id`.
pub fn dbt_test_check_name(test: &DbtTest) -> String {
    let name = match (&test.test_name, &test.column_name) {
        (Some(test_name), Some(column)) => format!("{test_name}: {column}"),
        (Some(test_name), None) => test_name.clone(),
        (None, _) => test.name.clone(),
    };
    cut(&name, MAX_CHECK_NAME_LENGTH)
}

/// `getDbtTestCheckFields`.
pub fn dbt_test_check_fields(test: &DbtTest) -> DbtTestCheckFields {
    let facts: Vec<String> = [
        Some(match &test.test_name {
            Some(test_name) => format!("dbt test {test_name}"),
            None => "dbt singular test".to_string(),
        }),
        test.column_name
            .as_ref()
            .map(|column| format!("on {column}")),
        test.severity
            .as_ref()
            .map(|severity| format!("(severity {severity})")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let description = test
        .description
        .clone()
        .unwrap_or_else(|| format!("{}.", facts.join(" ")));
    DbtTestCheckFields {
        name: dbt_test_check_name(test),
        description: Some(cut(&description, MAX_CHECK_DESCRIPTION_LENGTH)),
        column_name: test
            .column_name
            .as_ref()
            .map(|column| cut(column, MAX_CHECK_COLUMN_LENGTH)),
        accepted_values: test.accepted_values.clone(),
        custom_sql: test.compiled_code.clone(),
    }
}

/// The metric every data check writes, dbt's tests too (`DATA_CHECK_METRIC_NAME`).
pub const DATA_CHECK_METRIC_NAME: &str = "oneuptime.data.check.value";

/// What the project's metric catalog says of it (`DATA_CHECK_METRIC_DESCRIPTION`).
pub const DATA_CHECK_METRIC_DESCRIPTION: &str = "The value a data check read: a percentage, a count, a minimum, a maximum or an average, per segment when it has one.";

/// One value a check read, with the store, table and check it is about
/// (`buildCheckMetricRow`'s inputs).
#[derive(Debug, Clone, PartialEq)]
pub struct CheckMetricValue<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The store the table is in: the row's primary entity.
    pub store_id: Uuid,
    /// Its name.
    pub store_name: &'a str,
    /// Its kind.
    pub store_kind: &'a str,
    /// The table.
    pub table_id: Uuid,
    /// Its schema, empty for none.
    pub schema_name: &'a str,
    /// Its name.
    pub table_name: &'a str,
    /// The check.
    pub check_id: Uuid,
    /// Its name.
    pub check_name: &'a str,
    /// Its type.
    pub check_type: &'a str,
    /// The segment the value is of, for a segmented check.
    pub segment: Option<&'a str>,
    /// The value.
    pub value: f64,
    /// When it was read.
    pub collected_at: DateTime<Utc>,
    /// How many days the row is kept (`MonitorMetricUtil.getRetentionDays`).
    pub retention_days: i64,
}

/// A moment as ClickHouse's `DateTime` text, in UTC (`OneUptimeDate.toClickhouseDateTime`).
fn clickhouse_date_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// A number as JavaScript writes it in JSON: a whole one without a fraction.
fn json_number(value: f64) -> Value {
    if !value.is_finite() {
        Value::Null
    } else if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// `getDataTableKey`: `schema.table`, or the table alone without a schema.
pub fn data_table_key(schema: &str, name: &str) -> String {
    if schema.is_empty() {
        name.to_string()
    } else {
        format!("{schema}.{name}")
    }
}

/// `buildCheckMetricRow`: the `oneuptime.data.check.value` row of one value,
/// tagged with the check, its table and the store, as Node writes it.
pub fn build_check_metric_row(value: &CheckMetricValue<'_>) -> Value {
    let time = clickhouse_date_time(value.collected_at);
    let mut attributes = Map::new();
    for (key, text) in [
        ("oneuptime.data.store.id", value.store_id.to_string()),
        ("oneuptime.data.store.name", value.store_name.to_string()),
        ("oneuptime.data.store.kind", value.store_kind.to_string()),
        ("oneuptime.data.table.id", value.table_id.to_string()),
        (
            "oneuptime.data.table.key",
            data_table_key(value.schema_name, value.table_name),
        ),
        ("oneuptime.data.check.id", value.check_id.to_string()),
        ("oneuptime.data.check.name", value.check_name.to_string()),
        ("oneuptime.data.check.type", value.check_type.to_string()),
    ] {
        attributes.insert(key.to_string(), Value::String(text));
    }
    if let Some(segment) = value.segment {
        attributes.insert(
            "oneuptime.data.check.segment".to_string(),
            Value::String(segment.to_string()),
        );
    }
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": time,
        "projectId": value.project_id.to_string(),
        "primaryEntityId": value.store_id.to_string(),
        "primaryEntityType": "DataStore",
        "name": DATA_CHECK_METRIC_NAME,
        "aggregationTemporality": null,
        "metricPointType": "Gauge",
        "time": time,
        "startTime": null,
        "timeUnixNano": (i128::from(value.collected_at.timestamp_millis()) * 1_000_000).to_string(),
        "startTimeUnixNano": null,
        "attributes": attributes,
        "isMonotonic": null,
        "count": null,
        "sum": null,
        "min": null,
        "max": null,
        "bucketCounts": [],
        "explicitBounds": [],
        "value": json_number(value.value),
        "retentionDate": clickhouse_date_time(
            later(value.collected_at, ChronoDuration::try_days(value.retention_days))
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_manifest_names_its_tables_and_its_tests() -> Result<(), &'static str> {
        let manifest = object(json!({
            "metadata": { "project_name": "  warehouse  " },
            "nodes": {
                "model.w.orders": { "unique_id": "model.w.orders", "name": "orders", "resource_type": "model" },
                "test.w.not_null_orders_id": {
                    "unique_id": "test.w.not_null_orders_id",
                    "name": "not_null_orders_id",
                    "resource_type": "test",
                    "attached_node": "model.w.orders",
                    "column_name": "id",
                    "config": { "severity": "ERROR" },
                    "test_metadata": { "name": "not_null", "kwargs": { "column_name": "id" } },
                    "compiled_code": "select * from orders where id is null"
                },
                "test.w.accepted_status": {
                    "unique_id": "test.w.accepted_status",
                    "name": "accepted_values_orders_status",
                    "resource_type": "test",
                    "depends_on": { "nodes": ["model.w.orders", "model.w.orders"] },
                    "test_metadata": { "name": "accepted_values", "kwargs": { "column_name": "status", "values": ["open", 2, true] } }
                },
                "test.w.singular": { "unique_id": "test.w.singular", "name": "assert_total", "resource_type": "test" },
                "analysis.w.x": { "unique_id": "analysis.w.x", "name": "x", "resource_type": "analysis" },
                "model.w.nameless": { "unique_id": "model.w.nameless", "resource_type": "model" }
            },
            "sources": {
                "source.w.raw.orders": { "unique_id": "source.w.raw.orders", "name": "orders", "resource_type": "source" }
            }
        }));
        let read = read_dbt_manifest(&manifest, &DbtNodeOrder::default());
        assert_eq!(read.project_name.as_deref(), Some("warehouse"));
        assert_eq!(read.tables.len(), 2);
        assert!(read.tables.contains("model.w.orders"));
        assert!(read.tables.contains("source.w.raw.orders"));
        assert_eq!(read.tests.len(), 3);
        // The manifest's nodes are read by their unique ids, so each test is found by its id.
        let test = |id: &str| read.tests.iter().find(|test| test.unique_id == id);
        let not_null = test("test.w.not_null_orders_id").ok_or("no not_null test")?;
        assert_eq!(not_null.test_name.as_deref(), Some("not_null"));
        assert_eq!(not_null.attached_node.as_deref(), Some("model.w.orders"));
        assert_eq!(not_null.severity.as_deref(), Some("error"));
        let accepted = test("test.w.accepted_status").ok_or("no accepted_values test")?;
        // An older test names its table only among what it depends on.
        assert_eq!(accepted.attached_node.as_deref(), Some("model.w.orders"));
        assert_eq!(accepted.column_name.as_deref(), Some("status"));
        assert_eq!(
            accepted.accepted_values,
            Some(vec![
                "open".to_string(),
                "2".to_string(),
                "true".to_string()
            ])
        );
        let singular = test("test.w.singular").ok_or("no singular test")?;
        assert_eq!(singular.attached_node, None);
        Ok(())
    }

    #[test]
    fn a_tests_check_is_named_and_described_as_node_did() {
        let test = DbtTest {
            unique_id: "test.w.not_null_orders_id".to_string(),
            name: "not_null_orders_id".to_string(),
            test_name: Some("not_null".to_string()),
            attached_node: Some("model.w.orders".to_string()),
            column_name: Some("id".to_string()),
            severity: Some("warn".to_string()),
            description: None,
            compiled_code: Some("select 1".to_string()),
            accepted_values: None,
        };
        let fields = dbt_test_check_fields(&test);
        assert_eq!(fields.name, "not_null: id");
        assert_eq!(
            fields.description.as_deref(),
            Some("dbt test not_null on id (severity warn).")
        );
        assert_eq!(fields.custom_sql.as_deref(), Some("select 1"));
        let singular = DbtTest {
            test_name: None,
            column_name: None,
            severity: None,
            ..test
        };
        assert_eq!(dbt_test_check_name(&singular), "not_null_orders_id");
        assert_eq!(
            dbt_test_check_fields(&singular).description.as_deref(),
            Some("dbt singular test.")
        );
    }

    #[test]
    fn run_results_are_read_and_judged_as_node_did() -> Result<(), &'static str> {
        let now = Utc::now();
        let ended = (now - ChronoDuration::seconds(15)).to_rfc3339();
        let before = (now - ChronoDuration::seconds(20)).to_rfc3339();
        let results = object(json!({
            "metadata": {
                "invocation_id": "8E2E6E2A-1111-4222-8333-944444444444",
                "generated_at": (now - ChronoDuration::seconds(10)).to_rfc3339()
            },
            "elapsed_time": 12.5,
            "results": [
                { "unique_id": "model.w.orders", "status": "success" },
                { "unique_id": "test.a", "status": "pass", "failures": 0 },
                { "unique_id": "test.b", "status": "fail", "failures": 7.9, "message": "Got 7 results",
                  "timing": [ { "completed_at": ended }, { "completed_at": before } ] },
                { "unique_id": "test.c", "status": "warn" },
                { "unique_id": "test.d", "status": "Runtime Error", "message": "relation does not exist" },
                { "unique_id": "test.e", "status": "skipped" },
                { "status": "pass" }
            ]
        }));
        let read = read_dbt_run_results(&results, now).ok_or("run results are read")?;
        assert_eq!(
            read.invocation_id.as_deref(),
            Some("8e2e6e2a-1111-4222-8333-944444444444")
        );
        assert_eq!(read.results.len(), 6);
        let value_of = |id: &str| {
            read.results
                .iter()
                .find(|result| result.unique_id == id)
                .and_then(dbt_test_value)
        };
        assert_eq!(value_of("test.a"), Some(0.0));
        assert_eq!(value_of("test.b"), Some(7.0));
        // A test that only says it failed found at least one row.
        assert_eq!(value_of("test.c"), Some(1.0));
        assert_eq!(value_of("test.d"), None);
        let status_of = |id: &str| {
            read.results
                .iter()
                .find(|result| result.unique_id == id)
                .and_then(|result| dbt_test_run_status(result.status))
        };
        assert_eq!(status_of("test.a"), Some("Passed"));
        assert_eq!(status_of("test.b"), Some("Failed"));
        assert_eq!(status_of("test.c"), Some("Warned"));
        assert_eq!(status_of("test.d"), Some("Errored"));
        assert_eq!(status_of("test.e"), None);
        let b = read
            .results
            .iter()
            .find(|result| result.unique_id == "test.b");
        assert_eq!(
            b.and_then(|b| b.completed_at),
            read_date(Some(&json!(ended)))
        );
        let outcome = dbt_invocation_outcome(&read);
        assert_eq!(outcome.state, "FAIL");
        assert_eq!(
            outcome.error_message.as_deref(),
            Some("2 of 6 nodes failed.\ntest.b: Got 7 results\ntest.d: relation does not exist")
        );
        assert_eq!(
            outcome.ended_at - outcome.started_at,
            ChronoDuration::milliseconds(12_500)
        );
        Ok(())
    }

    #[test]
    fn a_tests_value_is_written_as_nodes_check_metric_row() {
        let at = DateTime::parse_from_rfc3339("2026-12-16T10:00:05.250Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let row = build_check_metric_row(&CheckMetricValue {
            project_id: Uuid::nil(),
            store_id: Uuid::from_u128(1),
            store_name: "warehouse",
            store_kind: "PostgreSQL",
            table_id: Uuid::from_u128(2),
            schema_name: "public",
            table_name: "orders",
            check_id: Uuid::from_u128(3),
            check_name: "not_null: id",
            check_type: "dbt Test",
            segment: None,
            value: 7.0,
            collected_at: at,
            retention_days: 30,
        });
        assert_eq!(row["name"], "oneuptime.data.check.value");
        assert_eq!(row["primaryEntityType"], "DataStore");
        assert_eq!(row["primaryEntityId"], Uuid::from_u128(1).to_string());
        assert_eq!(row["time"], "2026-12-16 10:00:05");
        assert_eq!(row["timeUnixNano"], "1797415205250000000");
        assert_eq!(row["retentionDate"], "2027-01-15 10:00:05");
        assert_eq!(row["value"], json!(7));
        assert_eq!(
            row["attributes"]["oneuptime.data.table.key"],
            "public.orders"
        );
        assert_eq!(row["attributes"]["oneuptime.data.check.type"], "dbt Test");
        let attributes = row["attributes"].as_object().into_iter().flatten();
        assert!(attributes.map(|(key, _)| key).eq([
            "oneuptime.data.check.id",
            "oneuptime.data.check.name",
            "oneuptime.data.check.type",
            "oneuptime.data.store.id",
            "oneuptime.data.store.kind",
            "oneuptime.data.store.name",
            "oneuptime.data.table.id",
            "oneuptime.data.table.key",
        ]));
        assert_eq!(data_table_key("", "orders"), "orders");
    }

    #[test]
    fn a_clock_that_is_far_off_and_an_invocation_id_that_is_no_uuid_are_not_taken() {
        let now = Utc::now();
        for (hours, is_taken, is_taken_of_a_test) in [
            (1, false, false),
            (-1, true, true),
            (-399 * 24, true, true),
            (-401 * 24, true, false),
            (-3_651 * 24, false, false),
        ] {
            let at = json!((now + ChronoDuration::hours(hours)).to_rfc3339());
            let results = object(json!({
                "metadata": { "invocation_id": "not-a-uuid", "generated_at": at },
                "results": [{ "unique_id": "test.a", "timing": [{ "completed_at": at }] }]
            }));
            let read = read_dbt_run_results(&results, now);
            assert_eq!(read.as_ref().and_then(|r| r.invocation_id.clone()), None);
            let sent = read_date(Some(&at));
            let generated_at = read.as_ref().map(|r| r.generated_at);
            let taken = sent.filter(|_| is_taken).unwrap_or(now);
            assert_eq!(generated_at, Some(taken), "{hours}");
            let completed_at = read.and_then(|r| r.results[0].completed_at);
            assert_eq!(completed_at, sent.filter(|_| is_taken_of_a_test), "{hours}");
        }
        assert_eq!(
            read_dbt_run_results(&object(json!({ "metadata": {} })), now),
            None
        );
    }

    /// A run says how long it took: one that says longer than any run started as early as times go.
    #[test]
    fn a_run_of_any_length_has_a_start() {
        let mut run = DbtRunResults {
            invocation_id: None,
            generated_at: Utc::now(),
            elapsed_time_in_seconds: None,
            results: Vec::new(),
        };
        for seconds in [1e12, 1e300, f64::MAX] {
            run.elapsed_time_in_seconds = Some(seconds);
            assert_eq!(dbt_invocation_outcome(&run).started_at, ou_tz::EARLIEST);
        }
        run.elapsed_time_in_seconds = Some(90.0);
        let outcome = dbt_invocation_outcome(&run);
        assert_eq!(
            outcome.ended_at - outcome.started_at,
            ChronoDuration::seconds(90)
        );
    }

    #[test]
    fn a_manifest_past_the_cap_keeps_the_nodes_dbt_wrote_first(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // dbt wrote `model.w.zz_first` first: in the order of its key it would come last, past
        // the cap.
        let node = |id: &str| {
            format!(
                r#""model.w.{id}":{{"unique_id":"model.w.{id}","name":"{id}","resource_type":"model"}}"#
            )
        };
        let mut nodes = vec![node("zz_first")];
        nodes.extend((0..MAX_DBT_NODES).map(|i| node(&format!("m{i:05}"))));
        let body = format!(
            r#"{{"project":"w","manifest":{{"metadata":{{"project_name":"w"}},"nodes":{{{}}},"sources":{{}}}}}}"#,
            nodes.join(",")
        );
        let parsed: Value = serde_json::from_str(&body)?;
        let manifest = parsed
            .get("manifest")
            .and_then(Value::as_object)
            .ok_or("no manifest")?;
        let read = read_dbt_manifest(manifest, &read_dbt_node_order(body.as_bytes()));
        assert_eq!(read.tables.len(), MAX_DBT_NODES);
        assert_eq!(
            read.tables
                .iter()
                .next()
                .map(|table| table.unique_id.as_str()),
            Some("model.w.zz_first")
        );
        let last = format!("model.w.m{:05}", MAX_DBT_NODES - 1);
        assert!(!read.tables.contains(&last));
        Ok(())
    }

    #[test]
    fn nodes_are_read_in_the_order_javascript_reads_an_object() {
        let body = br#"{"manifest":{"nodes":{"b":1,"10":2,"a":3,"2":4,"b":5,"007":6},"sources":{"s":1}},"manifest2":[]}"#;
        let order = read_dbt_node_order(body);
        assert_eq!(order.nodes, vec!["2", "10", "b", "a", "007"]);
        assert_eq!(order.sources, vec!["s"]);
        // A body that is not JSON, or names no manifest, keeps the map's order.
        assert_eq!(read_dbt_node_order(b"not json"), DbtNodeOrder::default());
        assert_eq!(
            read_dbt_node_order(br#"{"manifest":null}"#),
            DbtNodeOrder::default()
        );
    }

    #[test]
    fn a_tables_node_says_how_it_is_built_its_tags_owner_and_last_run() -> Result<(), &'static str>
    {
        let manifest = object(json!({
            "metadata": { "project_name": "w", "adapter_type": " Snowflake " },
            "nodes": {
                "model.w.orders": {
                    "unique_id": "model.w.orders",
                    "resource_type": "model",
                    "name": "orders",
                    "alias": "fct_orders",
                    "database": "ANALYTICS",
                    "schema": "MARTS",
                    "tags": [" finance ", "finance", 3, "daily"],
                    "config": { "materialized": "incremental", "meta": { "owner": "config-owner" } },
                    "meta": { "owner": "  " },
                    "package_name": "w",
                    "original_file_path": "models/orders.sql"
                }
            },
            "sources": {
                "source.w.raw.orders": {
                    "unique_id": "source.w.raw.orders",
                    "resource_type": "source",
                    "name": "orders",
                    "identifier": "ORDERS_RAW",
                    "schema": "RAW"
                }
            }
        }));
        let read = read_dbt_manifest(&manifest, &DbtNodeOrder::default());
        assert_eq!(read.adapter_type.as_deref(), Some("snowflake"));
        let orders = read.tables.get("model.w.orders").ok_or("no model")?;
        assert_eq!(orders.relation, "fct_orders");
        assert_eq!(
            orders.tags,
            vec!["finance".to_string(), "daily".to_string()]
        );
        // Its own `meta` names no owner: its config's does.
        assert_eq!(orders.owner.as_deref(), Some("config-owner"));
        let source = read.tables.get("source.w.raw.orders").ok_or("no source")?;
        assert_eq!(source.relation, "ORDERS_RAW");

        let completed = DateTime::parse_from_rfc3339("2026-12-19T10:00:00.5Z")
            .map_err(|_| "no date")?
            .with_timezone(&Utc);
        let result = DbtNodeResult {
            unique_id: "model.w.orders".to_string(),
            status: Some(DbtResultStatus::Error),
            completed_at: Some(completed),
            message: Some("Database Error".to_string()),
            failures: None,
            execution_time_in_seconds: Some(1.25),
        };
        let node = dbt_node_json(orders, "w", Some(&result), completed);
        assert_eq!(
            node,
            json!({
                "uniqueId": "model.w.orders",
                "resourceType": "model",
                "projectName": "w",
                "packageName": "w",
                "materialized": "incremental",
                "path": "models/orders.sql",
                "tags": ["finance", "daily"],
                "owner": "config-owner",
                "readAt": "2026-12-19T10:00:00.500Z",
                "lastRun": {
                    "status": "error",
                    "completedAt": "2026-12-19T10:00:00.500Z",
                    "executionTimeInSeconds": 1.25,
                    "message": "Database Error"
                }
            })
        );
        // A result with no status this reads is no last run.
        let unread = DbtNodeResult {
            status: None,
            ..result
        };
        assert_eq!(
            dbt_node_json(source, "w", Some(&unread), completed)["lastRun"],
            Value::Null
        );
        assert_eq!(
            dbt_node_json(source, "w", None, completed)["materialized"],
            Value::Null
        );

        // Non-object manifest / nodes values exercise every ManifestVisitor & KeysVisitor fallback arm
        for raw in [
            r#"{"manifest": null}"#,
            r#"{"manifest": true}"#,
            r#"{"manifest": -5}"#,
            r#"{"manifest": 5}"#,
            r#"{"manifest": 1.5}"#,
            r#"{"manifest": "text"}"#,
            r#"{"manifest": [1, 2]}"#,
            r#"{"manifest": {"nodes": null, "sources": true, "extra": 1}}"#,
            r#"{"manifest": {"nodes": -1, "sources": 2}}"#,
            r#"{"manifest": {"nodes": 1.5, "sources": "s"}}"#,
            r#"{"manifest": {"nodes": [1], "sources": {"s1": {}}}}"#,
            r#"{"other": 1, "manifest": {"nodes": {"n1": {}}}}"#,
        ] {
            let order = read_dbt_node_order(raw.as_bytes());
            assert!(order.nodes.len() <= 1);
        }
        assert!(DbtTables::default().is_empty());
        let mut one_manifest = Map::new();
        one_manifest.insert(
            "nodes".to_string(),
            json!({"model.w.orders": {"unique_id": "model.w.orders", "resource_type": "model", "name": "orders"}}),
        );
        assert!(!read_dbt_manifest(&one_manifest, &DbtNodeOrder::default())
            .tables
            .is_empty());

        // js_string mirrors JavaScript String(value) for primitives, arrays, and objects
        assert_eq!(js_string(&json!("abc")), "abc");
        assert_eq!(js_string(&Value::Null), "null");
        assert_eq!(js_string(&json!(true)), "true");
        assert_eq!(js_string(&json!(42.0)), "42");
        assert_eq!(js_string(&json!(1.25)), "1.25");
        assert_eq!(js_string(&json!([1, null, "x", false])), "1,,x,false");
        assert_eq!(js_string(&json!({"a": 1})), "[object Object]");
        Ok(())
    }
}
