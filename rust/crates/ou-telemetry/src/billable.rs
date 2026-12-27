//! Which telemetry rows count as ingested volume, and about how many bytes
//! each one is (Node's `TelemetryBillingExclusions`,
//! `TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES` and
//! `TelemetryUsageIngestTracker.estimateBillableRowBytes`).
//!
//! The daily usage rows are measured in ClickHouse, the next day
//! (`TelemetryUsage:MeterTelemetryUsage`). What a batch counts against the
//! ingestion budgets and the usage metrics is worked out here as its rows
//! are written, over the same rows and by the same measure, so a budget, the
//! usage metrics and the bill agree.

use serde::de::value::Error as SizeError;
use serde::ser::{
    Impossible, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeTuple,
    SerializeTupleStruct, Serializer,
};

/// The resource types whose telemetry is never billed as ingested volume
/// (`TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES`): a monitor's readings are
/// billed as active monitoring, and alert, incident, SLO, Data Observability
/// and device management readings are OneUptime's own.
pub const TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES: &[&str] = &[
    "Monitor",
    "Alert",
    "Incident",
    "ServiceLevelObjective",
    "DataStore",
    "DataPipeline",
    "DataProduct",
    "DataReconciliation",
    "DataBiConnection",
    "DeviceManagementConnection",
];

/// Whether a resource of `primary_entity_type` is never billed: a row of no
/// type is a real Service's, and always is
/// (`isTelemetryBillingExcludedEntityType`).
pub fn is_billing_excluded_entity_type(primary_entity_type: Option<&str>) -> bool {
    primary_entity_type
        .filter(|kind| !kind.is_empty())
        .is_some_and(|kind| TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES.contains(&kind))
}

/// The attribute an exception occurrence says where it was found under, and so which product
/// bills it (`EXCEPTION_SOURCE_ATTRIBUTE`, #6590): the product that ingested the record it was
/// found in. A row without it was recorded from a span, as every exception was before.
pub const EXCEPTION_SOURCE_ATTRIBUTE: &str = "exception.source";

/// Found in a span's exception event: billed with Traces (`ExceptionSource.Span`). The traces
/// ingest writes it over whatever the emitter's own event put under the key, so only the logs
/// ingest can mark an occurrence as found in a log.
pub const EXCEPTION_SOURCE_SPAN: &str = "span";

/// Found in a log record: billed with Logs, beside the record (`ExceptionSource.Log`).
pub const EXCEPTION_SOURCE_LOG: &str = "log";

/// The session replay budget series (`SessionReplayBudgetMetricType`).
pub const SESSION_REPLAY_BUDGET_METRIC_NAMES: [&str; 4] = [
    "oneuptime.rum.session.replay.budget.project.daily.used.bytes",
    "oneuptime.rum.session.replay.budget.project.daily.used.percent",
    "oneuptime.rum.session.replay.budget.application.monthly.used.bytes",
    "oneuptime.rum.session.replay.budget.application.monthly.used.percent",
];

/// The telemetry ingestion budget series (`TelemetryIngestionBudgetMetricType`).
pub const TELEMETRY_INGESTION_BUDGET_METRIC_NAMES: [&str; 4] = [
    "oneuptime.telemetry.budget.used.bytes",
    "oneuptime.telemetry.budget.used.percent",
    "oneuptime.telemetry.budget.dropped.bytes",
    "oneuptime.telemetry.budget.throttled.requests",
];

/// The telemetry usage series (`TelemetryUsageMetricType`).
pub const TELEMETRY_USAGE_METRIC_NAMES: [&str; 1] = ["oneuptime.telemetry.usage.bytes"];

/// The metric names whose rows are never billed (`TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES`):
/// the budget and usage series OneUptime posts about a project, the product
/// analytics counts, the Kubernetes costs and the VMware swap rates worked
/// out from what a project already sent, and the count of sessions that hit
/// each replay signal. Only OneUptime can write a name of them, so no
/// customer telemetry is kept for free under one.
pub const TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES: &[&str] = &[
    SESSION_REPLAY_BUDGET_METRIC_NAMES[0],
    SESSION_REPLAY_BUDGET_METRIC_NAMES[1],
    SESSION_REPLAY_BUDGET_METRIC_NAMES[2],
    SESSION_REPLAY_BUDGET_METRIC_NAMES[3],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[0],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[1],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[2],
    TELEMETRY_INGESTION_BUDGET_METRIC_NAMES[3],
    TELEMETRY_USAGE_METRIC_NAMES[0],
    "oneuptime.rum.product.events",
    "oneuptime.rum.product.sessions",
    "oneuptime.rum.product.page.views",
    "oneuptime.kubernetes.cost.total",
    "oneuptime.kubernetes.cost.idle",
    "oneuptime.kubernetes.cost.workload",
    "oneuptime.kubernetes.cost.efficiency",
    "oneuptime.vmware.vm.memory.swap_out.rate",
    "oneuptime.vmware.vm.memory.swap_in.rate",
    "oneuptime.vmware.resource_pool.memory.swap_out.rate",
    "oneuptime.vmware.resource_pool.memory.swap_in.rate",
    "oneuptime.rum.session.replay.signal.sessions",
];

/// The fewest bytes a row counts (`MIN_ROW_BYTES`).
const MIN_ROW_BYTES: u64 = 64;

/// Values nested deeper than this count one byte each.
const MAX_VALUE_DEPTH: u8 = 4;

/// The column whose keys ClickHouse stores a second time, as `attributeKeys`, in every table
/// that has it. No row is sent with that one.
const ATTRIBUTES: &str = "attributes";

/// About how many bytes `row` is once stored (`estimateRowBytes`): each
/// column's value - a text its UTF-8 bytes and one, a number eight, an array
/// or a map eight and what it holds - and never fewer than 64. The keys of
/// its attributes count twice, as they are stored.
pub fn estimate_row_bytes<T: Serialize + ?Sized>(row: &T) -> u64 {
    row.serialize(Sizer(Part::Row))
        .unwrap_or_default()
        .max(MIN_ROW_BYTES)
}

/// The bytes `row` counts as ingested volume: none for a resource type that
/// is never billed, or for a metric of a name that is not
/// (`estimateBillableRowBytes`).
pub fn billable_row_bytes<T: Serialize + ?Sized>(
    metric_name: Option<&str>,
    primary_entity_type: Option<&str>,
    row: &T,
) -> u64 {
    if is_billing_excluded_entity_type(primary_entity_type)
        || metric_name.is_some_and(|name| TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES.contains(&name))
    {
        return 0;
    }
    estimate_row_bytes(row)
}

/// What is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The row itself: its columns' names are the table's, so only their values
    /// count.
    Row,
    /// The name of a column, which is worth one if it is [`ATTRIBUTES`] and
    /// nothing if not.
    ColumnName,
    /// The value of [`ATTRIBUTES`], and the array of its keys.
    Attributes,
    /// Any other value, this deep in its column.
    Value(u8),
}

/// Adds up what a value is worth as it is serialized, building nothing.
#[derive(Debug, Clone, Copy)]
struct Sizer(Part);

impl Sizer {
    fn is_too_deep(self) -> bool {
        matches!(self.0, Part::Value(depth) if depth > MAX_VALUE_DEPTH)
    }

    fn leaf(self, bytes: u64) -> Result<u64, SizeError> {
        Ok(if self.is_too_deep() { 1 } else { bytes })
    }

    fn text(self, bytes: usize) -> Result<u64, SizeError> {
        self.leaf(u64::try_from(bytes).unwrap_or(u64::MAX).saturating_add(1))
    }

    fn compound(self) -> Compound {
        let (total, next) = match self.0 {
            Part::Row | Part::ColumnName => (0, Part::Value(0)),
            Part::Attributes => (8 + 8, Part::Value(1)),
            Part::Value(depth) => (8, Part::Value(depth.saturating_add(1))),
        };
        Compound {
            sizer: self,
            total,
            next,
        }
    }
}

/// An array or a map being added up.
#[derive(Debug)]
struct Compound {
    sizer: Sizer,
    total: u64,
    /// What the next value added is.
    next: Part,
}

impl Compound {
    fn add<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SizeError> {
        // Past the deepest level counted, what it holds changes nothing.
        if !self.sizer.is_too_deep() {
            let bytes = value.serialize(Sizer(self.next))?;
            self.total = self.total.saturating_add(bytes);
        }
        Ok(())
    }

    fn add_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), SizeError> {
        if self.sizer.0 == Part::Row {
            let is_attributes = key.serialize(Sizer(Part::ColumnName))? == 1;
            self.next = if is_attributes {
                Part::Attributes
            } else {
                Part::Value(0)
            };
            return Ok(());
        }
        let bytes = key.serialize(Sizer(Part::Value(0)))?;
        let times = if self.sizer.0 == Part::Attributes {
            2
        } else {
            1
        };
        self.total = self.total.saturating_add(bytes.saturating_mul(times));
        Ok(())
    }

    fn done(self) -> Result<u64, SizeError> {
        self.sizer.leaf(self.total)
    }
}

macro_rules! number {
    ($($method:ident: $kind:ty),* $(,)?) => {
        $(fn $method(self, _value: $kind) -> Result<u64, SizeError> {
            self.leaf(8)
        })*
    };
}

impl Serializer for Sizer {
    type Ok = u64;
    type Error = SizeError;
    type SerializeSeq = Compound;
    type SerializeTuple = Compound;
    type SerializeTupleStruct = Compound;
    type SerializeTupleVariant = Impossible<u64, SizeError>;
    type SerializeMap = Compound;
    type SerializeStruct = Compound;
    type SerializeStructVariant = Impossible<u64, SizeError>;

    number!(
        serialize_i8: i8,
        serialize_i16: i16,
        serialize_i32: i32,
        serialize_i64: i64,
        serialize_u8: u8,
        serialize_u16: u16,
        serialize_u32: u32,
        serialize_u64: u64,
        serialize_f32: f32,
        serialize_f64: f64,
    );

    fn serialize_bool(self, _value: bool) -> Result<u64, SizeError> {
        self.leaf(1)
    }

    fn serialize_char(self, value: char) -> Result<u64, SizeError> {
        self.text(value.len_utf8())
    }

    fn serialize_str(self, value: &str) -> Result<u64, SizeError> {
        if self.0 == Part::ColumnName {
            return Ok(u64::from(value == ATTRIBUTES));
        }
        self.text(value.len())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<u64, SizeError> {
        self.text(value.len())
    }

    fn serialize_none(self) -> Result<u64, SizeError> {
        self.leaf(1)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<u64, SizeError> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<u64, SizeError> {
        self.leaf(1)
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<u64, SizeError> {
        self.leaf(1)
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<u64, SizeError> {
        self.text(variant.len())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<u64, SizeError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<u64, SizeError> {
        let mut compound = self.compound();
        compound.add_key(variant)?;
        compound.add(value)?;
        compound.done()
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Compound, SizeError> {
        Ok(self.compound())
    }

    fn serialize_tuple(self, _len: usize) -> Result<Compound, SizeError> {
        Ok(self.compound())
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Compound, SizeError> {
        Ok(self.compound())
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, SizeError> {
        Err(no_variants())
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Compound, SizeError> {
        Ok(self.compound())
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Compound, SizeError> {
        Ok(self.compound())
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, SizeError> {
        Err(no_variants())
    }
}

/// No telemetry row holds an enum with fields of its own.
fn no_variants() -> SizeError {
    serde::ser::Error::custom("a telemetry row holds no enum variant with fields")
}

impl SerializeSeq for Compound {
    type Ok = u64;
    type Error = SizeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SizeError> {
        self.add(value)
    }

    fn end(self) -> Result<u64, SizeError> {
        self.done()
    }
}

impl SerializeTuple for Compound {
    type Ok = u64;
    type Error = SizeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SizeError> {
        self.add(value)
    }

    fn end(self) -> Result<u64, SizeError> {
        self.done()
    }
}

impl SerializeTupleStruct for Compound {
    type Ok = u64;
    type Error = SizeError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SizeError> {
        self.add(value)
    }

    fn end(self) -> Result<u64, SizeError> {
        self.done()
    }
}

impl SerializeMap for Compound {
    type Ok = u64;
    type Error = SizeError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), SizeError> {
        self.add_key(key)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SizeError> {
        self.add(value)
    }

    fn end(self) -> Result<u64, SizeError> {
        self.done()
    }
}

impl SerializeStruct for Compound {
    type Ok = u64;
    type Error = SizeError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), SizeError> {
        self.add_key(key)?;
        self.add(value)
    }

    fn end(self) -> Result<u64, SizeError> {
        self.done()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        project_id: String,
        attributes: BTreeMap<String, String>,
        entity_keys: Vec<String>,
        body: Option<String>,
        time_unix_nano: u64,
        is_root: bool,
    }

    fn row(body: Option<&str>) -> Row {
        Row {
            project_id: "p".repeat(36),
            attributes: BTreeMap::from([("host.name".to_string(), "web-1".to_string())]),
            entity_keys: vec!["k1".to_string(), "k22".to_string()],
            body: body.map(str::to_string),
            time_unix_nano: 1,
            is_root: true,
        }
    }

    #[test]
    fn a_row_is_its_columns_values() {
        // 37 for the project; the map 8 + (9 + 1) + (5 + 1), and its key once
        // more in an array of 8 + (9 + 1); the array 8 + 3 + 4; the body 12;
        // the number 8; the boolean 1.
        assert_eq!(
            estimate_row_bytes(&row(Some("hello world"))),
            37 + 24 + 18 + 15 + 12 + 8 + 1
        );
        // An absent body counts one, as null does; "é" is two bytes.
        assert_eq!(
            estimate_row_bytes(&row(None)),
            37 + 24 + 18 + 15 + 1 + 8 + 1
        );
        assert_eq!(
            estimate_row_bytes(&row(Some("é"))),
            37 + 24 + 18 + 15 + 3 + 8 + 1
        );
    }

    /// What `row` counts with the keys of its attributes in an array beside them, as every
    /// writer sent them before ClickHouse worked them out: neither under its own name, so that
    /// nothing counts twice.
    fn with_its_keys_sent(row: &impl Serialize) -> Result<u64, Box<dyn std::error::Error>> {
        let mut sent = serde_json::to_value(row)?;
        let columns = sent.as_object_mut().ok_or("a row")?;
        let attributes = columns.remove(ATTRIBUTES).ok_or("no attributes")?;
        let keys = attributes.as_object().ok_or("not a map")?;
        columns.insert("keys".to_string(), keys.keys().cloned().collect());
        columns.insert("map".to_string(), attributes);
        Ok(estimate_row_bytes(&sent))
    }

    #[test]
    fn a_row_counts_what_it_did_when_the_keys_of_its_attributes_were_sent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        /// A row of which serde makes a map, as of every one with columns of its own beside some
        /// that several tables share.
        #[derive(Serialize)]
        struct InTwoParts {
            #[serde(flatten)]
            columns: Row,
            name: &'static str,
        }

        for attributes in [
            BTreeMap::new(),
            BTreeMap::from([("é".to_string(), String::new())]),
            (0..40)
                .map(|n| (format!("attribute.{n}"), "x".repeat(n)))
                .collect(),
        ] {
            let typed = Row {
                attributes,
                ..row(Some("GET /health"))
            };
            let as_json = serde_json::to_value(&typed)?;
            let counted = estimate_row_bytes(&typed);
            assert_eq!(counted, with_its_keys_sent(&typed)?);
            assert_eq!(counted, estimate_row_bytes(&as_json));
            let in_two_parts = InTwoParts {
                columns: typed,
                name: "span",
            };
            assert_eq!(estimate_row_bytes(&in_two_parts), counted + 5);
        }
        Ok(())
    }

    #[test]
    fn only_the_keys_of_the_rows_own_attributes_count_twice() {
        let text = "x".repeat(64);
        let of =
            |column: &str, value: Value| estimate_row_bytes(&json!({ "a": text, column: value }));
        // The labels of a profile's sample have no such array, nor have an event's attributes.
        assert_eq!(of("labels", json!({ "thread": "1" })), 65 + 8 + 7 + 2);
        assert_eq!(
            of("events", json!([{ "attributes": { "thread": "1" } }])),
            65 + 8 + 8 + 11 + 8 + 7 + 2
        );
        assert_eq!(
            of("attributes", json!({ "thread": "1" })),
            65 + 8 + 7 + 2 + 8 + 7
        );
    }

    #[test]
    fn a_typed_row_and_the_same_row_as_json_are_worth_the_same() -> Result<(), serde_json::Error> {
        let typed = row(Some("GET /health"));
        let as_json = serde_json::to_value(&typed)?;
        assert_eq!(estimate_row_bytes(&typed), estimate_row_bytes(&as_json));
        Ok(())
    }

    #[test]
    fn a_small_row_counts_sixty_four_bytes_and_deep_values_one() {
        assert_eq!(estimate_row_bytes(&json!({ "a": 1 })), 64);
        // Five levels down, what a value holds no longer counts.
        let shallow = json!({ "a": "x".repeat(60), "b": [[[[["deep"]]]]] });
        let deeper = json!({ "a": "x".repeat(60), "b": [[[[["deeper still"]]]]] });
        assert_eq!(estimate_row_bytes(&shallow), estimate_row_bytes(&deeper));
        assert_eq!(estimate_row_bytes(&shallow), 61 + 8 * 5 + 1);
    }

    #[test]
    fn oneuptimes_own_rows_count_nothing() {
        let row = json!({ "body": "x".repeat(100) });
        assert_eq!(billable_row_bytes(None, Some("OpenTelemetry"), &row), 101);
        assert_eq!(billable_row_bytes(None, None, &row), 101);
        assert_eq!(billable_row_bytes(None, Some(""), &row), 101);
        for kind in TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES {
            assert_eq!(billable_row_bytes(None, Some(kind), &row), 0, "{kind}");
        }
        for name in TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES {
            assert_eq!(
                billable_row_bytes(Some(name), Some("Host"), &row),
                0,
                "{name}"
            );
        }
        assert_eq!(
            billable_row_bytes(Some("http.server.duration"), Some("Host"), &row),
            101
        );
    }

    #[test]
    fn sizer_handles_all_serde_primitive_and_compound_kinds() {
        #[derive(Serialize)]
        struct UnitStruct;

        #[derive(Serialize)]
        struct Newtype(u16);

        #[derive(Serialize)]
        struct TupleStruct(i8, f32);

        #[derive(Serialize)]
        enum Kinds {
            Unit,
            Newtype(i16),
            Tuple(u8, u8),
            Struct { a: u8 },
        }

        struct BytesWrapper(&'static [u8]);
        impl Serialize for BytesWrapper {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_bytes(self.0)
            }
        }

        #[derive(Serialize)]
        struct FullRow {
            a_i8: i8,
            a_i16: i16,
            a_i32: i32,
            a_i64: i64,
            a_u8: u8,
            a_u16: u16,
            a_u32: u32,
            a_u64: u64,
            a_f32: f32,
            a_f64: f64,
            ch: char,
            bytes: BytesWrapper,
            unit: (),
            unit_s: UnitStruct,
            unit_v: Kinds,
            newtype_s: Newtype,
            newtype_v: Kinds,
            tuple: (i32, bool),
            tuple_s: TupleStruct,
        }

        let full = FullRow {
            a_i8: 1,
            a_i16: 2,
            a_i32: 3,
            a_i64: 4,
            a_u8: 5,
            a_u16: 6,
            a_u32: 7,
            a_u64: 8,
            a_f32: 1.5,
            a_f64: 2.5,
            ch: 'é',
            bytes: BytesWrapper(b"abcd"),
            unit: (),
            unit_s: UnitStruct,
            unit_v: Kinds::Unit,
            newtype_s: Newtype(9),
            newtype_v: Kinds::Newtype(10),
            tuple: (11, false),
            tuple_s: TupleStruct(12, 3.5),
        };
        assert!(estimate_row_bytes(&full) > MIN_ROW_BYTES);

        // Unsupported tuple/struct enum variants fail serialization and fall back to MIN_ROW_BYTES.
        let value = Sizer(Part::Value(0));
        assert!(Kinds::Tuple(1, 2).serialize(value).is_err());
        assert!(Kinds::Struct { a: 1 }.serialize(value).is_err());
        assert_eq!(estimate_row_bytes(&Kinds::Tuple(1, 2)), MIN_ROW_BYTES);
    }
}
