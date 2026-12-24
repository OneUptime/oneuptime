//! Full 56-variant OneUptime wire protocol codec matching
//! `packages/Common/Types/JSONFunctions.ts`.

use crate::numbers::whole_number;
use crate::object_type::ObjectType;
use crate::sanitize::sanitize_wire_object_keys;
use serde_json::{json, Map, Value};
use thiserror::Error;

/// Errors produced when validating or decoding tagged OneUptime wire payloads.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum WireError {
    /// A tagged object had an invalid or missing field for its `_type`.
    #[error("invalid wire payload for {object_type}: {reason}")]
    InvalidPayload {
        /// The `_type` name that failed decoding.
        object_type: &'static str,
        /// Human-readable description of the error.
        reason: String,
    },
    /// Malformed JSON text.
    #[error("invalid JSON: {0}")]
    Json(String),
}

/// A decoded OneUptime wire value covering all 56 `ObjectType` variants plus
/// plain JSON primitives, arrays, and objects.
#[derive(Debug, Clone, PartialEq)]
pub enum WireValue {
    /// JSON `null`.
    Null,
    /// JSON boolean.
    Bool(bool),
    /// JSON number.
    Number(serde_json::Number),
    /// Plain JSON string.
    String(String),
    /// Plain JSON array of `WireValue`.
    Array(Vec<WireValue>),
    /// Plain untagged JSON object.
    Object(Map<String, Value>),
    /// Typed scalar wrapper (`ObjectID`, `Name`, `Email`, `Phone`, `Color`,
    /// `Domain`, `Version`, `IP`, `Route`, `URL`, `Hostname`, `HashedString`,
    /// `DateTime`, `Decimal`, `Permission`).
    TaggedString {
        /// Exact `ObjectType` tag.
        object_type: ObjectType,
        /// Wrapped string value.
        value: String,
    },
    /// Typed numeric wrapper (`Port` or `PositiveNumber`).
    TaggedNumber {
        /// `ObjectType::Port` or `ObjectType::PositiveNumber`.
        object_type: ObjectType,
        /// Wrapped numeric value.
        value: i64,
    },
    /// Node `Buffer` (`{ "_type": "Buffer", "value": { "type": "Buffer", "data": [...] } }`).
    Buffer(Vec<u8>),
    /// Comparison query operator (`EqualTo`, `EqualToOrNull`, `NotEqual`,
    /// `NotEqualOrNull`, `GreaterThan`, `GreaterThanOrEqual`, `GreaterThanOrNull`,
    /// `LessThan`, `LessThanOrEqual`, `LessThanOrNull`).
    ComparisonOp {
        /// Exact operator `ObjectType`.
        op: ObjectType,
        /// Raw scalar/date/string value.
        value: Value,
    },
    /// Range query operator (`InBetween`).
    InBetween {
        /// Inclusive start bound.
        start_value: Value,
        /// End bound.
        end_value: Value,
        /// Whether end bound is inclusive (omitted on wire when `true`).
        includes_end: bool,
    },
    /// Null-check query operator (`IsNull` or `NotNull`).
    NullOp(ObjectType),
    /// Text/watchlist query operator (`Search`, `StartsWith`, `EndsWith`,
    /// `NotContains`, `OnWatchlist`, `NotOnWatchlist`).
    TextOp {
        /// Exact operator `ObjectType`.
        op: ObjectType,
        /// Pattern/watchlist string.
        value: String,
    },
    /// Multi-field substring search (`MultiSearch`).
    MultiSearch {
        /// Search term.
        value: String,
        /// Target column names.
        fields: Vec<String>,
    },
    /// Glob wildcard match (`Wildcard` or `NotWildcard`).
    WildcardOp {
        /// `ObjectType::Wildcard` or `ObjectType::NotWildcard`.
        op: ObjectType,
        /// Wildcard pattern list.
        values: Vec<String>,
    },
    /// Collection membership (`Includes`, `IncludesAll`, `IncludesNone`, `IncludesNoneOrNull`).
    IncludesOp {
        /// Exact operator `ObjectType`.
        op: ObjectType,
        /// Decoded elements.
        values: Vec<WireValue>,
    },
    /// Disjunctive group membership (`IncludesAnyOfGroups`).
    IncludesAnyOfGroups(Vec<Vec<String>>),
    /// Ownership filter (`OwnedBy`).
    OwnedBy {
        /// `"AnyOf" | "NoneOf" | "AnyOwner" | "NoOwner"`.
        match_mode: String,
        /// User IDs.
        user_ids: Vec<String>,
        /// Team IDs.
        team_ids: Vec<String>,
        /// Include current user.
        me: bool,
        /// Include current user's teams.
        my_teams: bool,
    },
    /// Relation filter (`LinkedTo`).
    LinkedTo {
        /// `"AnyOf" | "NoneOf"`.
        match_mode: String,
        /// Map of relation name -> list of record IDs.
        relations: Map<String, Value>,
    },
    /// Grouped boolean query filters (`FilterGroups`).
    FilterGroups {
        /// `"AnyOf" | "NoneOf"`.
        match_mode: String,
        /// Recursively decoded filter group objects.
        groups: Vec<WireValue>,
    },
    /// Structured tagged domain objects (`Recurring`, `RestrictionTimes`,
    /// `MonitorSteps`, `MonitorStep`, `MonitorCriteria`, `MonitorCriteriaInstance`,
    /// `DashboardComponent`, `DashboardViewConfig`).
    TaggedStructured {
        /// Exact `ObjectType` tag.
        object_type: ObjectType,
        /// Complete wire object payload (preserving exact field shape).
        raw: Map<String, Value>,
    },
}

/// Decodes a JSON text string as a OneUptime wire object (root level).
pub fn parse_wire_json(input: &str) -> Result<WireValue, WireError> {
    let parsed: Value = serde_json::from_str(input).map_err(|e| WireError::Json(e.to_string()))?;
    deserialize_value(&parsed, false)
}

/// Deserializes a `serde_json::Value` into a typed `WireValue` matching
/// `JSONFunctions.deserialize` / `deserializeAnyValue`.
pub fn deserialize_value(value: &Value, is_nested: bool) -> Result<WireValue, WireError> {
    match value {
        Value::Null => Ok(WireValue::Null),
        Value::Bool(b) => Ok(WireValue::Bool(*b)),
        Value::Number(n) => Ok(WireValue::Number(n.clone())),
        Value::String(s) => Ok(WireValue::String(s.clone())),
        Value::Array(items) => {
            let mut decoded = Vec::with_capacity(items.len());
            for item in items {
                decoded.push(deserialize_value(item, is_nested)?);
            }
            Ok(WireValue::Array(decoded))
        }
        Value::Object(map) => {
            if let Some(type_name) = map.get("_type").and_then(Value::as_str) {
                if let Some(obj_type) = ObjectType::parse(type_name) {
                    return decode_tagged(obj_type, map);
                }
            }
            let sanitized = sanitize_wire_object_keys(map, is_nested);
            let mut out = Map::new();
            for (k, v) in sanitized {
                let decoded_child = deserialize_value(&v, true)?;
                out.insert(k, serialize_value(&decoded_child));
            }
            Ok(WireValue::Object(out))
        }
    }
}

/// Serializes a `WireValue` back into the exact OneUptime wire JSON representation.
pub fn serialize_value(value: &WireValue) -> Value {
    match value {
        WireValue::Null => Value::Null,
        WireValue::Bool(b) => Value::Bool(*b),
        WireValue::Number(n) => Value::Number(n.clone()),
        WireValue::String(s) => Value::String(s.clone()),
        WireValue::Array(items) => Value::Array(items.iter().map(serialize_value).collect()),
        WireValue::Object(map) => Value::Object(map.clone()),
        WireValue::TaggedString { object_type, value } => {
            json!({ "_type": object_type.as_str(), "value": value })
        }
        WireValue::TaggedNumber { object_type, value } => {
            json!({ "_type": object_type.as_str(), "value": value })
        }
        WireValue::Buffer(bytes) => {
            json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": bytes } })
        }
        WireValue::ComparisonOp { op, value } => {
            json!({ "_type": op.as_str(), "value": value })
        }
        WireValue::InBetween {
            start_value,
            end_value,
            includes_end,
        } => {
            let mut obj = Map::new();
            obj.insert("_type".to_string(), Value::String("InBetween".to_string()));
            obj.insert("startValue".to_string(), start_value.clone());
            obj.insert("endValue".to_string(), end_value.clone());
            if !includes_end {
                obj.insert("includesEnd".to_string(), Value::Bool(false));
            }
            Value::Object(obj)
        }
        WireValue::NullOp(op) => json!({ "_type": op.as_str(), "value": Value::Null }),
        WireValue::TextOp { op, value } => json!({ "_type": op.as_str(), "value": value }),
        WireValue::MultiSearch { value, fields } => {
            json!({ "_type": "MultiSearch", "value": value, "fields": fields })
        }
        WireValue::WildcardOp { op, values } => json!({ "_type": op.as_str(), "value": values }),
        WireValue::IncludesOp { op, values } => {
            let serialized: Vec<Value> = values.iter().map(serialize_value).collect();
            json!({ "_type": op.as_str(), "value": serialized })
        }
        WireValue::IncludesAnyOfGroups(groups) => {
            json!({ "_type": "IncludesAnyOfGroups", "value": groups })
        }
        WireValue::OwnedBy {
            match_mode,
            user_ids,
            team_ids,
            me,
            my_teams,
        } => {
            let mut obj = Map::new();
            obj.insert("_type".to_string(), Value::String("OwnedBy".to_string()));
            obj.insert("match".to_string(), Value::String(match_mode.clone()));
            obj.insert("userIds".to_string(), json!(user_ids));
            obj.insert("teamIds".to_string(), json!(team_ids));
            if *me {
                obj.insert("me".to_string(), Value::Bool(true));
            }
            if *my_teams {
                obj.insert("myTeams".to_string(), Value::Bool(true));
            }
            Value::Object(obj)
        }
        WireValue::LinkedTo {
            match_mode,
            relations,
        } => {
            json!({ "_type": "LinkedTo", "match": match_mode, "relations": relations })
        }
        WireValue::FilterGroups { match_mode, groups } => {
            let serialized: Vec<Value> = groups.iter().map(serialize_value).collect();
            json!({ "_type": "FilterGroups", "match": match_mode, "groups": serialized })
        }
        WireValue::TaggedStructured { raw, .. } => Value::Object(raw.clone()),
    }
}

fn require_string_field(
    obj_type: ObjectType,
    map: &Map<String, Value>,
    field: &str,
) -> Result<String, WireError> {
    match map.get(field) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Null) | None => Ok(String::new()),
        _ => Err(WireError::InvalidPayload {
            object_type: obj_type.as_str(),
            reason: format!("expected string for field '{field}'"),
        }),
    }
}

fn require_strict_string_field(
    obj_type: ObjectType,
    map: &Map<String, Value>,
    field: &str,
) -> Result<String, WireError> {
    map.get(field)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| WireError::InvalidPayload {
            object_type: obj_type.as_str(),
            reason: format!("expected non-null string for field '{field}'"),
        })
}

fn parse_string_vec(
    obj_type: ObjectType,
    val: Option<&Value>,
    field: &str,
) -> Result<Vec<String>, WireError> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Err(WireError::InvalidPayload {
            object_type: obj_type.as_str(),
            reason: format!("expected string array for field '{field}'"),
        });
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| WireError::InvalidPayload {
            object_type: obj_type.as_str(),
            reason: format!("non-string element in '{field}'"),
        })?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn decode_tagged(obj_type: ObjectType, map: &Map<String, Value>) -> Result<WireValue, WireError> {
    match obj_type {
        ObjectType::IP | ObjectType::Email | ObjectType::DateTime => {
            let value = require_strict_string_field(obj_type, map, "value")?;
            Ok(WireValue::TaggedString {
                object_type: obj_type,
                value,
            })
        }
        ObjectType::ObjectID
        | ObjectType::Name
        | ObjectType::Phone
        | ObjectType::Color
        | ObjectType::Domain
        | ObjectType::Version
        | ObjectType::Route
        | ObjectType::URL
        | ObjectType::Hostname
        | ObjectType::HashedString
        | ObjectType::Decimal
        | ObjectType::Permission => {
            let value = require_string_field(obj_type, map, "value")?;
            Ok(WireValue::TaggedString {
                object_type: obj_type,
                value,
            })
        }
        ObjectType::Port | ObjectType::PositiveNumber => {
            let raw = map.get("value").ok_or_else(|| WireError::InvalidPayload {
                object_type: obj_type.as_str(),
                reason: "missing 'value'".to_string(),
            })?;
            let n = match raw {
                Value::Number(num) => whole_number(num),
                Value::String(s) => s.parse::<i64>().ok(),
                _ => None,
            }
            .ok_or_else(|| WireError::InvalidPayload {
                object_type: obj_type.as_str(),
                reason: "expected a whole number in 'value'".to_string(),
            })?;
            if obj_type == ObjectType::Port && !(0..=65535).contains(&n) {
                return Err(WireError::InvalidPayload {
                    object_type: "Port",
                    reason: format!("port {n} out of range 0..=65535"),
                });
            }
            Ok(WireValue::TaggedNumber {
                object_type: obj_type,
                value: n,
            })
        }
        ObjectType::Buffer => {
            let inner = map.get("value").and_then(Value::as_object).ok_or_else(|| {
                WireError::InvalidPayload {
                    object_type: "Buffer",
                    reason: "expected object in 'value'".to_string(),
                }
            })?;
            if inner.get("type").and_then(Value::as_str) != Some("Buffer") {
                return Err(WireError::InvalidPayload {
                    object_type: "Buffer",
                    reason: "expected value.type == 'Buffer'".to_string(),
                });
            }
            let data = inner.get("data").and_then(Value::as_array).ok_or_else(|| {
                WireError::InvalidPayload {
                    object_type: "Buffer",
                    reason: "expected byte array in value.data".to_string(),
                }
            })?;
            let mut bytes = Vec::with_capacity(data.len());
            for elem in data {
                let b = elem
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(|| WireError::InvalidPayload {
                        object_type: "Buffer",
                        reason: "buffer byte out of range 0..=255".to_string(),
                    })?;
                bytes.push(b);
            }
            Ok(WireValue::Buffer(bytes))
        }
        ObjectType::EqualTo
        | ObjectType::EqualToOrNull
        | ObjectType::NotEqual
        | ObjectType::NotEqualOrNull
        | ObjectType::GreaterThan
        | ObjectType::GreaterThanOrEqual
        | ObjectType::GreaterThanOrNull
        | ObjectType::LessThan
        | ObjectType::LessThanOrEqual
        | ObjectType::LessThanOrNull => {
            let value = map.get("value").cloned().unwrap_or(Value::Null);
            Ok(WireValue::ComparisonOp {
                op: obj_type,
                value,
            })
        }
        ObjectType::InBetween => {
            let start_value =
                map.get("startValue")
                    .cloned()
                    .ok_or_else(|| WireError::InvalidPayload {
                        object_type: "InBetween",
                        reason: "missing 'startValue'".to_string(),
                    })?;
            let end_value =
                map.get("endValue")
                    .cloned()
                    .ok_or_else(|| WireError::InvalidPayload {
                        object_type: "InBetween",
                        reason: "missing 'endValue'".to_string(),
                    })?;
            let includes_end = map
                .get("includesEnd")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            Ok(WireValue::InBetween {
                start_value,
                end_value,
                includes_end,
            })
        }
        ObjectType::IsNull | ObjectType::NotNull => Ok(WireValue::NullOp(obj_type)),
        ObjectType::Search
        | ObjectType::StartsWith
        | ObjectType::EndsWith
        | ObjectType::NotContains
        | ObjectType::OnWatchlist
        | ObjectType::NotOnWatchlist => {
            let value = require_string_field(obj_type, map, "value")?;
            Ok(WireValue::TextOp {
                op: obj_type,
                value,
            })
        }
        ObjectType::MultiSearch => {
            let value = require_string_field(obj_type, map, "value")?;
            let fields = parse_string_vec(obj_type, map.get("fields"), "fields")?;
            Ok(WireValue::MultiSearch { value, fields })
        }
        ObjectType::Wildcard | ObjectType::NotWildcard => {
            let values = match map.get("value") {
                Some(Value::String(single)) => vec![single.clone()],
                other => parse_string_vec(obj_type, other, "value")?,
            };
            Ok(WireValue::WildcardOp {
                op: obj_type,
                values,
            })
        }
        ObjectType::Includes
        | ObjectType::IncludesAll
        | ObjectType::IncludesNone
        | ObjectType::IncludesNoneOrNull => {
            let arr = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                WireError::InvalidPayload {
                    object_type: obj_type.as_str(),
                    reason: "expected array in 'value'".to_string(),
                }
            })?;
            let mut values = Vec::with_capacity(arr.len());
            for elem in arr {
                values.push(deserialize_value(elem, true)?);
            }
            Ok(WireValue::IncludesOp {
                op: obj_type,
                values,
            })
        }
        ObjectType::IncludesAnyOfGroups => {
            let outer = map.get("value").and_then(Value::as_array).ok_or_else(|| {
                WireError::InvalidPayload {
                    object_type: "IncludesAnyOfGroups",
                    reason: "expected array of string arrays".to_string(),
                }
            })?;
            let mut groups = Vec::with_capacity(outer.len());
            for group in outer {
                groups.push(parse_string_vec(obj_type, Some(group), "value[]")?);
            }
            Ok(WireValue::IncludesAnyOfGroups(groups))
        }
        ObjectType::OwnedBy => {
            let match_mode = map
                .get("match")
                .and_then(Value::as_str)
                .unwrap_or("AnyOf")
                .to_string();
            let user_ids = match map.get("userIds") {
                Some(v) => parse_string_vec(obj_type, Some(v), "userIds")?,
                None => Vec::new(),
            };
            let team_ids = match map.get("teamIds") {
                Some(v) => parse_string_vec(obj_type, Some(v), "teamIds")?,
                None => Vec::new(),
            };
            let me = map.get("me").and_then(Value::as_bool).unwrap_or(false);
            let my_teams = map.get("myTeams").and_then(Value::as_bool).unwrap_or(false);
            Ok(WireValue::OwnedBy {
                match_mode,
                user_ids,
                team_ids,
                me,
                my_teams,
            })
        }
        ObjectType::LinkedTo => {
            let match_mode = map
                .get("match")
                .and_then(Value::as_str)
                .unwrap_or("AnyOf")
                .to_string();
            let relations = map
                .get("relations")
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| WireError::InvalidPayload {
                    object_type: "LinkedTo",
                    reason: "expected object in 'relations'".to_string(),
                })?;
            Ok(WireValue::LinkedTo {
                match_mode,
                relations,
            })
        }
        ObjectType::FilterGroups => {
            let match_mode = map
                .get("match")
                .and_then(Value::as_str)
                .unwrap_or("AnyOf")
                .to_string();
            let raw_groups = map.get("groups").and_then(Value::as_array).ok_or_else(|| {
                WireError::InvalidPayload {
                    object_type: "FilterGroups",
                    reason: "expected array in 'groups'".to_string(),
                }
            })?;
            let mut groups = Vec::with_capacity(raw_groups.len());
            for g in raw_groups {
                groups.push(deserialize_value(g, true)?);
            }
            Ok(WireValue::FilterGroups { match_mode, groups })
        }
        ObjectType::Recurring
        | ObjectType::RestrictionTimes
        | ObjectType::MonitorSteps
        | ObjectType::MonitorStep
        | ObjectType::MonitorCriteria
        | ObjectType::MonitorCriteriaInstance
        | ObjectType::DashboardComponent
        | ObjectType::DashboardViewConfig => Ok(WireValue::TaggedStructured {
            object_type: obj_type,
            raw: map.clone(),
        }),
    }
}
