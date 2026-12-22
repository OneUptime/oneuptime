//! Standard `perftools.profiles.Profile` protobuf wire encoder + gzip
//! compressor (`PprofEncoder.ts`, #14130).
//!
//! Encodes denormalized `"function@file:line"` stack frames (leaf-first, as
//! `ProfileSampleItemV3.stacktrace` stores them) into a valid gzipped
//! `perftools.profiles.Profile` protobuf openable by `go tool pprof`,
//! Speedscope, and standard pprof tools.

use ou_db_ch::{
    gzip_compress, to_array_text, ChParamType, ClickHouseClient, QuerySettings, Statement,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One denormalized profile sample ready for pprof encoding.
#[derive(Debug, Clone, PartialEq)]
pub struct PprofSample {
    /// Leaf-first stack frames in `"function@file:line"` format.
    pub stacktrace: Vec<String>,
    /// Sample measurement value (e.g. CPU nanoseconds or allocated bytes).
    pub value: i64,
    /// Optional sample labels (key -> JSON scalar).
    pub labels: Map<String, Value>,
}

/// Complete profile metadata + samples for pprof encoding.
#[derive(Debug, Clone, PartialEq)]
pub struct PprofProfile {
    /// Profile identifier.
    pub profile_id: String,
    /// Sample type name (e.g. `"cpu"`, `"alloc_space"`).
    pub profile_type: String,
    /// Sample unit (e.g. `"nanoseconds"`, `"bytes"`, `"count"`).
    pub unit: String,
    /// Sampling period type (defaults to `profile_type` when empty).
    pub period_type: String,
    /// Sampling period value.
    pub period: i64,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_nanos: i64,
    /// End timestamp in Unix nanoseconds.
    pub end_time_nanos: i64,
    /// Total profile duration in nanoseconds.
    pub duration_nanos: i64,
    /// Samples belonging to this profile.
    pub samples: Vec<PprofSample>,
}

/// Parsed frame components from `"function@file:line"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFrame {
    /// Function symbol name.
    pub function_name: String,
    /// Source file path (empty when absent).
    pub file_name: String,
    /// 1-based line number (`0` when absent/unparseable).
    pub line_number: i64,
}

/// Parses a `"function@file:line"` frame string identically to Node's `PprofEncoder.ts`.
pub fn parse_frame(frame: &str) -> ParsedFrame {
    let Some(at_idx) = frame.find('@') else {
        return ParsedFrame {
            function_name: frame.to_string(),
            file_name: String::new(),
            line_number: 0,
        };
    };
    let function_name = frame[..at_idx].to_string();
    let rest = &frame[at_idx + 1..];
    if let Some(colon_idx) = rest.rfind(':') {
        let file_name = rest[..colon_idx].to_string();
        let line_number = rest[colon_idx + 1..].trim().parse::<i64>().unwrap_or(0);
        ParsedFrame {
            function_name,
            file_name,
            line_number,
        }
    } else {
        ParsedFrame {
            function_name,
            file_name: rest.to_string(),
            line_number: 0,
        }
    }
}

struct FunctionEntry {
    id: u64,
    name: i64,
    filename: i64,
}

struct LocationEntry {
    id: u64,
    function_id: u64,
    line: i64,
}

struct EncodedSample {
    location_ids: Vec<u64>,
    value: i64,
    labels: Vec<(i64, i64)>,
}

/// Encodes `profile` into an uncompressed `perftools.profiles.Profile` protobuf binary.
pub fn encode_pprof_proto(profile: &PprofProfile) -> Vec<u8> {
    let mut string_table: Vec<String> = vec![String::new()];
    let mut string_index: HashMap<String, i64> = HashMap::new();
    string_index.insert(String::new(), 0);

    let mut intern = |s: &str| -> i64 {
        if let Some(&idx) = string_index.get(s) {
            return idx;
        }
        let idx = string_table.len() as i64;
        let owned = s.to_string();
        string_table.push(owned.clone());
        string_index.insert(owned, idx);
        idx
    };

    let mut functions: Vec<FunctionEntry> = Vec::new();
    let mut function_index: HashMap<String, u64> = HashMap::new();
    let mut locations: Vec<LocationEntry> = Vec::new();
    let mut location_index: HashMap<String, u64> = HashMap::new();
    let mut encoded_samples: Vec<EncodedSample> = Vec::with_capacity(profile.samples.len());

    for sample in &profile.samples {
        let mut location_ids = Vec::with_capacity(sample.stacktrace.len());
        for frame in &sample.stacktrace {
            let parsed = parse_frame(frame);
            let loc_key = format!(
                "{}@{}:{}",
                parsed.function_name, parsed.file_name, parsed.line_number
            );
            let loc_id = if let Some(&existing) = location_index.get(&loc_key) {
                existing
            } else {
                let func_key = format!("{}@{}", parsed.function_name, parsed.file_name);
                let func_id = if let Some(&existing) = function_index.get(&func_key) {
                    existing
                } else {
                    let id = (functions.len() as u64) + 1;
                    let name_idx = intern(&parsed.function_name);
                    let file_idx = intern(&parsed.file_name);
                    functions.push(FunctionEntry {
                        id,
                        name: name_idx,
                        filename: file_idx,
                    });
                    function_index.insert(func_key, id);
                    id
                };
                let id = (locations.len() as u64) + 1;
                locations.push(LocationEntry {
                    id,
                    function_id: func_id,
                    line: parsed.line_number,
                });
                location_index.insert(loc_key, id);
                id
            };
            location_ids.push(loc_id);
        }

        let mut labels = Vec::with_capacity(sample.labels.len());
        for (k, v) in &sample.labels {
            let val_str = match v {
                Value::String(s) => s.clone(),
                Value::Null => "null".to_string(),
                other => other.to_string(),
            };
            let k_idx = intern(k);
            let v_idx = intern(&val_str);
            labels.push((k_idx, v_idx));
        }

        encoded_samples.push(EncodedSample {
            location_ids,
            value: sample.value,
            labels,
        });
    }

    let profile_type = if profile.profile_type.is_empty() {
        "cpu"
    } else {
        profile.profile_type.as_str()
    };
    let unit = if profile.unit.is_empty() {
        "count"
    } else {
        profile.unit.as_str()
    };
    let period_type = if profile.period_type.is_empty() {
        profile_type
    } else {
        profile.period_type.as_str()
    };

    let type_idx = intern(profile_type);
    let unit_idx = intern(unit);
    let period_type_idx = intern(period_type);

    let mut out = Vec::new();

    // Field 1: repeated ValueType sample_type
    {
        let mut vt = Vec::new();
        encode_int64_field(&mut vt, 1, type_idx);
        encode_int64_field(&mut vt, 2, unit_idx);
        encode_bytes_field(&mut out, 1, &vt);
    }

    // Field 2: repeated Sample sample
    for sample in &encoded_samples {
        let mut msg = Vec::new();
        if !sample.location_ids.is_empty() {
            let mut packed = Vec::new();
            for &loc_id in &sample.location_ids {
                encode_varint(&mut packed, loc_id);
            }
            encode_bytes_field(&mut msg, 1, &packed);
        }
        // Sample.value (field 2, packed repeated int64)
        {
            let mut packed = Vec::new();
            encode_varint(&mut packed, sample.value as u64);
            encode_bytes_field(&mut msg, 2, &packed);
        }
        // Sample.label (field 3, repeated Label)
        for &(key_idx, str_idx) in &sample.labels {
            let mut lbl = Vec::new();
            encode_int64_field(&mut lbl, 1, key_idx);
            encode_int64_field(&mut lbl, 2, str_idx);
            encode_bytes_field(&mut msg, 3, &lbl);
        }
        encode_bytes_field(&mut out, 2, &msg);
    }

    // Field 4: repeated Location location
    for loc in &locations {
        let mut msg = Vec::new();
        encode_uint64_field(&mut msg, 1, loc.id);
        let mut line_msg = Vec::new();
        encode_uint64_field(&mut line_msg, 1, loc.function_id);
        encode_int64_field(&mut line_msg, 2, loc.line);
        encode_bytes_field(&mut msg, 4, &line_msg);
        encode_bytes_field(&mut out, 4, &msg);
    }

    // Field 5: repeated Function function
    for func in &functions {
        let mut msg = Vec::new();
        encode_uint64_field(&mut msg, 1, func.id);
        encode_int64_field(&mut msg, 2, func.name);
        encode_int64_field(&mut msg, 4, func.filename);
        encode_bytes_field(&mut out, 5, &msg);
    }

    // Field 6: repeated string string_table
    for s in &string_table {
        encode_bytes_field(&mut out, 6, s.as_bytes());
    }

    // Field 9: int64 time_nanos
    encode_int64_field(&mut out, 9, profile.start_time_nanos);

    // Field 10: int64 duration_nanos
    encode_int64_field(&mut out, 10, profile.duration_nanos);

    // Field 11: ValueType period_type
    {
        let mut vt = Vec::new();
        encode_int64_field(&mut vt, 1, period_type_idx);
        encode_int64_field(&mut vt, 2, unit_idx);
        encode_bytes_field(&mut out, 11, &vt);
    }

    // Field 12: int64 period
    encode_int64_field(&mut out, 12, profile.period);

    out
}

/// Encodes `profile` into a gzipped `perftools.profiles.Profile` `.pb.gz` buffer.
pub fn encode_and_compress_pprof(profile: &PprofProfile) -> Result<Vec<u8>, std::io::Error> {
    let raw = encode_pprof_proto(profile);
    gzip_compress(&raw)
}

/// Maximum number of distinct `stacktraceHash` values queried per `ProfileStackV1` batch
/// (`MAX_STACKS_PER_LOOKUP`).
const MAX_STACKS_PER_LOOKUP: usize = 500;

/// Hydrates empty `stacktrace` arrays on `ProfileSampleItemV3` rows from `ProfileStackV1`
/// keyed by `(projectId, stacktraceHash)` (`ProfileSampleService.giveFramesBack`, #12728).
///
/// Samples that already carry non-empty `stacktrace` frames or have no `stacktraceHash`
/// are left untouched; missing hashes keep their empty array.
pub async fn hydrate_profile_sample_rows(
    client: &ClickHouseClient,
    default_project_id: Option<&str>,
    rows: &mut [Value],
) {
    let mut hashes_by_project: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut frameless_indices: Vec<(usize, String, String)> = Vec::new();

    for (idx, row) in rows.iter().enumerate() {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let has_frames = obj
            .get("stacktrace")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        if has_frames {
            continue;
        }
        let Some(hash) = obj
            .get("stacktraceHash")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(project_id) = obj
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(default_project_id)
        else {
            continue;
        };
        hashes_by_project
            .entry(project_id.to_string())
            .or_default()
            .insert(hash.to_string());
        frameless_indices.push((idx, project_id.to_string(), hash.to_string()));
    }

    if frameless_indices.is_empty() {
        return;
    }

    let mut resolved: HashMap<(String, String), Vec<Value>> = HashMap::new();
    for (project_id, hashes_set) in hashes_by_project {
        let hashes: Vec<String> = hashes_set.into_iter().collect();
        for chunk in hashes.chunks(MAX_STACKS_PER_LOOKUP) {
            let mut stmt =
                Statement::from_sql("SELECT stacktraceHash, any(stacktrace) AS stacktrace FROM ");
            stmt.push_identifier(client.database());
            stmt.push_sql(".ProfileStackV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, project_id.clone());
            stmt.push_sql(" AND stacktraceHash IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(chunk));
            stmt.push_sql(" GROUP BY stacktraceHash");

            match client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await
            {
                Ok(stack_rows) => {
                    for srow in stack_rows {
                        let Some(sobj) = srow.as_object() else {
                            continue;
                        };
                        let Some(h) = sobj.get("stacktraceHash").and_then(Value::as_str) else {
                            continue;
                        };
                        if let Some(frames) = sobj.get("stacktrace").and_then(Value::as_array) {
                            if !frames.is_empty() {
                                resolved
                                    .insert((project_id.clone(), h.to_string()), frames.clone());
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        project_id = %project_id,
                        "ProfileStackV1 hydration lookup failed; leaving frameless samples empty"
                    );
                }
            }
        }
    }

    for (idx, project_id, hash) in frameless_indices {
        if let Some(frames) = resolved.get(&(project_id, hash)) {
            if let Some(obj) = rows[idx].as_object_mut() {
                obj.insert("stacktrace".to_string(), Value::Array(frames.clone()));
            }
        }
    }
}

fn encode_varint(buf: &mut Vec<u8>, mut val: u64) {
    while val >= 0x80 {
        buf.push(((val as u8) & 0x7f) | 0x80);
        val >>= 7;
    }
    buf.push(val as u8);
}

fn encode_tag(buf: &mut Vec<u8>, field_number: u32, wire_type: u32) {
    encode_varint(buf, u64::from((field_number << 3) | wire_type));
}

fn encode_uint64_field(buf: &mut Vec<u8>, field_number: u32, val: u64) {
    if val != 0 {
        encode_tag(buf, field_number, 0);
        encode_varint(buf, val);
    }
}

fn encode_int64_field(buf: &mut Vec<u8>, field_number: u32, val: i64) {
    if val != 0 {
        encode_tag(buf, field_number, 0);
        encode_varint(buf, val as u64);
    }
}

fn encode_bytes_field(buf: &mut Vec<u8>, field_number: u32, payload: &[u8]) {
    encode_tag(buf, field_number, 2);
    encode_varint(buf, payload.len() as u64);
    buf.extend_from_slice(payload);
}
