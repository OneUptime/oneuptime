//! Pyroscope's profiles (`pprof` protobuf and folded stacks) as OTLP profiles.

use crate::otlp_bridge::{datetime_to_unix_nano, kv_str};
use crate::wire::{gunzip_part, is_gzip_magic, text_of_bytes, ProtoReader, WireCodecError};
use chrono::{DateTime, Utc};
use ou_telemetry::otlp_codec::{
    AnyValue, InstrumentationScope, KeyValue, OtlpProfile, OtlpProfileSample, OtlpProfilesRequest,
    OtlpResource, ProfileFunction, ProfileKeyValueAndUnit, ProfileLine, ProfileLocation,
    ProfileMapping, ProfileStack, ProfileValueType, ProfilesDictionary, ResourceProfiles,
    ScopeProfiles,
};
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};
use std::collections::HashMap;
use thiserror::Error;
use uuid::Uuid;

/// Decompressed-payload ceiling for ONE Pyroscope gzip member (32 MiB, matching
/// Node's `MAX_DECOMPRESSED_PROFILE_BYTES` / GHSA-cp58-wc9q-qv53).
pub const MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES: usize = 32 * 1024 * 1024;

/// Aggregate decompressed-payload ceiling for an ENTIRE Pyroscope push request
/// (64 MiB, matching Node's `MAX_DECOMPRESSED_REQUEST_BYTES` / GHSA-cp58-wc9q-qv53).
pub const MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES: usize = 64 * 1024 * 1024;

/// Client-facing 413 message matching Node's `PYROSCOPE_TOO_LARGE_MESSAGE`
/// (deliberately reveals neither bytes received nor remaining budget).
pub const PYROSCOPE_TOO_LARGE_MESSAGE: &str =
    "Profile payload is too large once decompressed. Reduce the profile size or the number of samples per request.";

/// The answer to a Java Flight Recorder's file, which pyroscope-java sends unless told otherwise.
pub(crate) const JFR_UNSUPPORTED_MESSAGE: &str = "JFR format is not supported. Send profiles in pprof format instead, or collect via Grafana Alloy's eBPF profiler (pyroscope.ebpf) which pushes pprof to /pyroscope/push.v1.PusherService/Push.";

const NOT_FOLDED_MESSAGE: &str = "Request body is not valid folded/collapsed profile text. Expected UTF-8 lines of \"frame;frame;frame <value>\".";

const NOT_A_PROFILE_MESSAGE: &str = "Unable to parse profile payload. Send pprof (optionally gzipped) or folded/collapsed text (format=folded).";

/// The service of a profile that names none.
const UNNAMED_SERVICE: &str = "unknown";

/// The types of profiles that older SDKs write behind the name of the service.
const PROFILE_TYPES_IN_NAMES: [&str; 13] = [
    ".cpu",
    ".wall",
    ".alloc_objects",
    ".alloc_space",
    ".inuse_objects",
    ".inuse_space",
    ".goroutine",
    ".mutex_count",
    ".mutex_duration",
    ".block_count",
    ".block_duration",
    ".contention",
    ".itimer",
];

/// 1 January 2000: a time before it is not one a profile was taken at.
const FIRST_PLAUSIBLE_UNIX_NANO: u64 = 946_684_800_000_000_000;
const DAY_NANOS: u64 = 86_400_000_000_000;

/// Typed error returned when decoding a Pyroscope profile payload so callers
/// distinguish `413 Payload Too Large` decompression bombs from `400 Bad Request`
/// malformed profiles.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PyroscopeDecodeError {
    /// Decompressed bytes exceeded the per-profile (32 MiB) or per-request (64 MiB) limit.
    #[error("{PYROSCOPE_TOO_LARGE_MESSAGE}")]
    TooLarge,
    /// The samples come to more than is accepted once they are read.
    #[error(transparent)]
    Unpacked(#[from] UnpackedTooLarge),
    /// Payload was empty, corrupt, or unparseable.
    #[error("{0}")]
    Invalid(String),
}

impl From<WireCodecError> for PyroscopeDecodeError {
    fn from(err: WireCodecError) -> Self {
        match err {
            WireCodecError::TooLarge { .. } => Self::TooLarge,
            WireCodecError::UnpackedTooLarge(err) => Self::Unpacked(err),
            other => Self::Invalid(other.to_string()),
        }
    }
}

#[derive(Debug, Default)]
struct PprofValueType {
    type_idx: i64,
    unit_idx: i64,
}

#[derive(Debug, Default)]
struct PprofLabel {
    key: i64,
    str_idx: i64,
    num: i64,
}

#[derive(Debug, Default)]
struct PprofSample {
    location_ids: Vec<u64>,
    values: Vec<i64>,
    labels: Vec<PprofLabel>,
}

#[derive(Debug, Default)]
struct PprofLine {
    function_id: u64,
    line: i64,
}

#[derive(Debug, Default)]
struct PprofLocation {
    id: u64,
    mapping_id: u64,
    address: u64,
    lines: Vec<PprofLine>,
}

#[derive(Debug, Default)]
struct PprofFunction {
    id: u64,
    name: i64,
    system_name: i64,
    filename: i64,
    start_line: i64,
}

#[derive(Debug, Default)]
struct PprofMapping {
    id: u64,
    memory_start: u64,
    memory_limit: u64,
    file_offset: u64,
    filename: i64,
}

#[derive(Debug, Default)]
struct ParsedPprof {
    sample_types: Vec<PprofValueType>,
    samples: Vec<PprofSample>,
    mappings: Vec<PprofMapping>,
    locations: Vec<PprofLocation>,
    functions: Vec<PprofFunction>,
    string_table: Vec<String>,
    time_nanos: i64,
    duration_nanos: i64,
    period_type: Option<PprofValueType>,
    period: i64,
    default_sample_type: i64,
}

fn parse_pprof_value_type(mut r: ProtoReader<'_>) -> Result<PprofValueType, WireCodecError> {
    let mut vt = PprofValueType::default();
    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 0) => vt.type_idx = r.read_varint()? as i64,
            (2, 0) => vt.unit_idx = r.read_varint()? as i64,
            _ => r.skip_field(wt)?,
        }
    }
    Ok(vt)
}

fn parse_pprof_full(bytes: &[u8], unpacked: &mut Unpacked) -> Result<ParsedPprof, WireCodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut prof = ParsedPprof::default();

    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 2) => prof
                .sample_types
                .push(parse_pprof_value_type(r.read_submessage()?)?),
            (2, 2) => {
                let mut sr = r.read_submessage()?;
                let mut s = PprofSample::default();
                while sr.has_remaining() {
                    let (sf, swt) = sr.read_tag()?;
                    match (sf, swt) {
                        (1, 0) => s.location_ids.push(sr.read_varint()?),
                        (1, 2) => s.location_ids.extend(sr.read_packed_varints()?),
                        (2, 0) => s.values.push(sr.read_varint()? as i64),
                        (2, 2) => {
                            for v in sr.read_packed_varints()? {
                                s.values.push(v as i64);
                            }
                        }
                        (3, 2) => {
                            let mut lr = sr.read_submessage()?;
                            let mut lbl = PprofLabel::default();
                            while lr.has_remaining() {
                                let (lf, lwt) = lr.read_tag()?;
                                match (lf, lwt) {
                                    (1, 0) => lbl.key = lr.read_varint()? as i64,
                                    (2, 0) => lbl.str_idx = lr.read_varint()? as i64,
                                    (3, 0) => lbl.num = lr.read_varint()? as i64,
                                    _ => lr.skip_field(lwt)?,
                                }
                            }
                            s.labels.push(lbl);
                        }
                        _ => sr.skip_field(swt)?,
                    }
                }
                prof.samples.push(s);
            }
            (3, 2) => {
                let mut mr = r.read_submessage()?;
                let mut m = PprofMapping::default();
                while mr.has_remaining() {
                    let (mf, mwt) = mr.read_tag()?;
                    match (mf, mwt) {
                        (1, 0) => m.id = mr.read_varint()?,
                        (2, 0) => m.memory_start = mr.read_varint()?,
                        (3, 0) => m.memory_limit = mr.read_varint()?,
                        (4, 0) => m.file_offset = mr.read_varint()?,
                        (5, 0) => m.filename = mr.read_varint()? as i64,
                        _ => mr.skip_field(mwt)?,
                    }
                }
                prof.mappings.push(m);
            }
            (4, 2) => {
                let mut lr = r.read_submessage()?;
                let mut loc = PprofLocation::default();
                while lr.has_remaining() {
                    let (lf, lwt) = lr.read_tag()?;
                    match (lf, lwt) {
                        (1, 0) => loc.id = lr.read_varint()?,
                        (2, 0) => loc.mapping_id = lr.read_varint()?,
                        (3, 0) => loc.address = lr.read_varint()?,
                        (4, 2) => {
                            let mut liner = lr.read_submessage()?;
                            let mut line = PprofLine::default();
                            while liner.has_remaining() {
                                let (llf, llwt) = liner.read_tag()?;
                                match (llf, llwt) {
                                    (1, 0) => line.function_id = liner.read_varint()?,
                                    (2, 0) => line.line = liner.read_varint()? as i64,
                                    _ => liner.skip_field(llwt)?,
                                }
                            }
                            loc.lines.push(line);
                        }
                        _ => lr.skip_field(lwt)?,
                    }
                }
                prof.locations.push(loc);
            }
            (5, 2) => {
                let mut fr = r.read_submessage()?;
                let mut func = PprofFunction::default();
                while fr.has_remaining() {
                    let (ff, fwt) = fr.read_tag()?;
                    match (ff, fwt) {
                        (1, 0) => func.id = fr.read_varint()?,
                        (2, 0) => func.name = fr.read_varint()? as i64,
                        (3, 0) => func.system_name = fr.read_varint()? as i64,
                        (4, 0) => func.filename = fr.read_varint()? as i64,
                        (5, 0) => func.start_line = fr.read_varint()? as i64,
                        _ => fr.skip_field(fwt)?,
                    }
                }
                prof.functions.push(func);
            }
            (6, 2) => prof.string_table.push(r.read_string()?),
            (9, 0) => prof.time_nanos = r.read_varint()? as i64,
            (10, 0) => prof.duration_nanos = r.read_varint()? as i64,
            (11, 2) => prof.period_type = Some(parse_pprof_value_type(r.read_submessage()?)?),
            (12, 0) => prof.period = r.read_varint()? as i64,
            (15, 0) => prof.default_sample_type = r.read_varint()? as i64,
            _ => r.skip_field(wt)?,
        }
    }

    r.count_in(unpacked)?;
    Ok(prof)
}

fn intern_str(table: &mut Vec<String>, map: &mut HashMap<String, i32>, s: &str) -> i32 {
    if let Some(&idx) = map.get(s) {
        return idx;
    }
    let idx = table.len() as i32;
    table.push(s.to_string());
    map.insert(s.to_string(), idx);
    idx
}

/// A line of folded text: the frames of a stack, the outermost first, and how often it was seen.
type FoldedStack<'a> = (Vec<&'a str>, i64);

/// What a line of folded text takes as a sample beside its frames, what each of these does, and
/// what a function takes as an entry of each table beside the three copies of its name.
const FOLDED_SAMPLE_BYTES: usize = 384;
const FOLDED_FRAME_BYTES: usize = 32;
const FOLDED_FUNCTION_BYTES: usize = 512;

/// Folded text, a stack a line: `main;handle;query 42`. Text with a line that is no stack is
/// refused whole, and the refusal names the line.
fn folded_stacks<'a>(
    text: &'a str,
    unpacked: &mut Unpacked,
) -> Result<Vec<FoldedStack<'a>>, PyroscopeDecodeError> {
    let mut stacks = Vec::new();
    for (index, line) in text.lines().map(str::trim).enumerate() {
        if line.is_empty() {
            continue;
        }
        let (frames, count) = folded_stack(line).map_err(|fault| {
            let place = index + 1;
            PyroscopeDecodeError::Invalid(format!("{NOT_FOLDED_MESSAGE} Line {place} {fault}."))
        })?;
        unpacked.add(FOLDED_SAMPLE_BYTES + frames.len() * FOLDED_FRAME_BYTES)?;
        stacks.push((frames, count));
    }
    if stacks.is_empty() {
        return Err(PyroscopeDecodeError::Invalid(
            NOT_FOLDED_MESSAGE.to_string(),
        ));
    }
    Ok(stacks)
}

/// The stack of a line of folded text, or what is wrong with the line.
fn folded_stack(line: &str) -> Result<FoldedStack<'_>, &'static str> {
    let (frames, count) = line.rsplit_once(' ').unwrap_or(("", line));
    let count = count.parse().ok().filter(|count: &f64| count.is_finite());
    let count = count.ok_or("does not end with a number")?;
    if count < 0.0 {
        return Err("ends with a negative number");
    }
    let frames = frames.split(';').map(str::trim);
    let frames: Vec<&str> = frames.filter(|frame| !frame.is_empty()).collect();
    if frames.is_empty() {
        return Err("has no frame");
    }
    Ok((frames, count.round() as i64))
}

/// The service that the name of a profile states: `checkout` of `checkout.cpu{region=eu}`, as older
/// SDKs write one.
pub(crate) fn service_of_profile(name: &str) -> String {
    match service_and_type(name).0 {
        "" => UNNAMED_SERVICE.to_string(),
        service => service.to_string(),
    }
}

/// The service that the labels of a pushed series state, and the labels that state something
/// else. A `__name__` is the type of its profiles, but for the older SDKs, which write the service
/// before it.
pub(crate) fn service_of_series(
    mut labels: Vec<(String, String)>,
) -> (String, Vec<(String, String)>) {
    let label = |name: &str| {
        let mut labels = labels.iter();
        let label = labels.find(|(key, value)| key == name && !value.trim().is_empty());
        label.map(|(_, value)| value.trim())
    };
    let named = label("service_name").or_else(|| label("app_name"));
    let service = named.or_else(|| {
        let (service, has_type) = service_and_type(label("__name__")?);
        (has_type && !service.is_empty()).then_some(service)
    });
    let service = service.unwrap_or(UNNAMED_SERVICE).to_string();
    labels.retain(|(name, _)| name != "service_name" && name != "app_name");
    (service, labels)
}

/// A profile's name without its labels and its type, and whether it had any.
fn service_and_type(name: &str) -> (&str, bool) {
    let (name, has_labels) = match name.split_once('{') {
        Some((name, _)) => (name.trim(), true),
        None => (name.trim(), false),
    };
    let mut types = PROFILE_TYPES_IN_NAMES.iter();
    match types.find_map(|profile_type| name.strip_suffix(profile_type)) {
        Some(service) => (service, true),
        None => (name, has_labels),
    }
}

/// The time that `from` or `until` of an upload states: seconds since the epoch, or as many digits
/// as a time in milli-, micro- or nanoseconds has. `None` for any other text, such as `now-10s`,
/// and for a time that no profile was taken at.
pub(crate) fn requested_unix_nano(time: Option<&str>, now: DateTime<Utc>) -> Option<u64> {
    let time = time?.replace(['_', ',', ' '], "");
    let nanos: u64 = match time.len() {
        13 => 1_000_000,
        16 => 1_000,
        19 => 1,
        _ => 1_000_000_000,
    };
    let time = time.parse::<u64>().ok()?.checked_mul(nanos)?;
    is_plausible(time, now).then_some(time)
}

fn is_plausible(unix_nano: u64, now: DateTime<Utc>) -> bool {
    (FIRST_PLAUSIBLE_UNIX_NANO..=datetime_to_unix_nano(now) + DAY_NANOS).contains(&unix_nano)
}

/// Inflates `raw` when it carries the gzip magic (`0x1f 0x8b`), enforcing BOTH
/// `max_profile_bytes` (per-profile ceiling) and `request_budget` (what the
/// request may still come to), which it lowers by what was inflated, also of a
/// profile that breaks off. Identity (non-gzip) payloads pass through unchanged
/// spending none of it.
pub fn decompress_pyroscope_if_needed(
    raw: &[u8],
    max_profile_bytes: usize,
    request_budget: &mut usize,
) -> Result<Vec<u8>, PyroscopeDecodeError> {
    if is_gzip_magic(raw) {
        let ceiling = max_profile_bytes.min(*request_budget);
        if ceiling == 0 {
            return Err(PyroscopeDecodeError::TooLarge);
        }
        let mut spent = 0;
        let inflated = gunzip_part(raw, ceiling, &mut spent);
        *request_budget = request_budget.saturating_sub(spent);
        return Ok(inflated?);
    }
    Ok(raw.to_vec())
}

/// [`decompress_pyroscope_if_needed`] of the one profile of an upload, which must have one.
pub fn unpack_pyroscope_upload(
    raw: &[u8],
    max_profile_bytes: usize,
    mut request_budget: usize,
) -> Result<Vec<u8>, PyroscopeDecodeError> {
    if raw.is_empty() {
        return Err(PyroscopeDecodeError::Invalid(
            "Empty Pyroscope profile payload.".to_string(),
        ));
    }
    decompress_pyroscope_if_needed(raw, max_profile_bytes, &mut request_budget)
}

/// Inputs for decoding a single Pyroscope profile.
#[derive(Debug, Clone, Copy)]
pub struct PyroscopeDecodeInput<'a> {
    /// Service name to attach as `service.name`.
    pub service_name: &'a str,
    /// Pyroscope profiler/spy name (e.g. `gospy`, `pyroscope-push`).
    pub spy_name: &'a str,
    /// The format that the request names, `folded` or `collapsed` for folded text.
    pub format_hint: &'a str,
    /// Additional resource labels extracted from the Pyroscope selector.
    pub extra_labels: &'a [(String, String)],
    /// The profile, unpacked with [`decompress_pyroscope_if_needed`].
    pub profile: &'a [u8],
    /// When the profile began by the request, for one that does not say it itself.
    pub from_unix_nano: Option<u64>,
    /// When it ended, for one that does not say how long it took.
    pub until_unix_nano: Option<u64>,
    /// When it was received: the time of a profile that no one says the time of.
    pub now: DateTime<Utc>,
}

impl PyroscopeDecodeInput<'_> {
    /// When a profile began and how long it took, in nanoseconds, by its own words where it has
    /// them.
    fn window(&self, began: i64, took: i64) -> (u64, u64) {
        let began = u64::try_from(began).ok();
        let start = began
            .filter(|began| is_plausible(*began, self.now))
            .or(self.from_unix_nano)
            .unwrap_or_else(|| datetime_to_unix_nano(self.now));
        let took = u64::try_from(took).ok().filter(|took| *took > 0);
        let until = self
            .until_unix_nano
            .and_then(|until| until.checked_sub(start));
        (start, took.or(until).unwrap_or(0))
    }
}

/// Decodes an unpacked Pyroscope profile (pprof protobuf, or folded stack text) into a complete
/// [`OtlpProfilesRequest`]. What the profiles of the request take once they are read is counted in
/// `unpacked`.
pub fn decode_pyroscope_profile(
    input: &PyroscopeDecodeInput<'_>,
    unpacked: &mut Unpacked,
) -> Result<(OtlpProfilesRequest, usize), PyroscopeDecodeError> {
    let PyroscopeDecodeInput {
        service_name,
        spy_name,
        format_hint,
        extra_labels,
        profile,
        ..
    } = *input;
    if profile.starts_with(b"FLR\0") {
        return Err(PyroscopeDecodeError::Invalid(
            JFR_UNSUPPORTED_MESSAGE.to_string(),
        ));
    }

    let mut res_attrs = vec![
        kv_str("service.name", service_name),
        kv_str("telemetry.sdk.name", "pyroscope"),
    ];
    if !spy_name.trim().is_empty() {
        res_attrs.push(kv_str("pyroscope.spy", spy_name));
    }
    for (k, v) in extra_labels {
        if k != "service_name" && k != "app_name" && !k.is_empty() && !v.is_empty() {
            res_attrs.push(kv_str(k, v));
        }
    }

    let is_folded = matches!(
        format_hint.trim().to_lowercase().as_str(),
        "folded" | "collapsed"
    );
    let text = text_of_bytes(profile).filter(|text| !text.contains('\0'));
    match folded_stacks(&text.unwrap_or_default(), unpacked) {
        Ok(stacks) => return decode_pyroscope_folded(input, &stacks, res_attrs, unpacked),
        // An upload that does not say what it is can be a pprof.
        Err(PyroscopeDecodeError::Invalid(_)) if !is_folded => {}
        Err(err) => return Err(err),
    }
    let pprof = parse_pprof_full(profile, unpacked).map_err(|err| match err {
        WireCodecError::UnpackedTooLarge(err) => err.into(),
        _ => PyroscopeDecodeError::Invalid(NOT_A_PROFILE_MESSAGE.to_string()),
    })?;
    decode_pyroscope_pprof(input, &pprof, res_attrs, unpacked)
}

fn wrap_pyroscope_profile(
    res_attrs: Vec<KeyValue>,
    profile: OtlpProfile,
    dictionary: ProfilesDictionary,
) -> OtlpProfilesRequest {
    OtlpProfilesRequest {
        resource_profiles: vec![ResourceProfiles {
            resource: Some(OtlpResource {
                attributes: res_attrs,
                dropped_attributes_count: 0,
            }),
            scope_profiles: vec![ScopeProfiles {
                // As the Node server named it: a filter finds older profiles and new ones.
                scope: Some(InstrumentationScope {
                    name: "pyroscope".to_string(),
                    version: "1.0.0".to_string(),
                    ..InstrumentationScope::default()
                }),
                profiles: vec![profile],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
        dictionary,
    }
}

/// 1. Folded stack text: `root;mid;leaf 42`
fn decode_pyroscope_folded(
    input: &PyroscopeDecodeInput<'_>,
    stacks: &[FoldedStack<'_>],
    res_attrs: Vec<KeyValue>,
    unpacked: &mut Unpacked,
) -> Result<(OtlpProfilesRequest, usize), PyroscopeDecodeError> {
    let (start, duration) = input.window(0, 0);
    let mut dict = ProfilesDictionary::default();
    let mut str_map = HashMap::new();
    intern_str(&mut dict.string_table, &mut str_map, "");
    // Index 0 sentinel entries per OTLP profiles spec
    dict.mapping_table.push(ProfileMapping::default());
    dict.function_table.push(ProfileFunction::default());
    dict.location_table.push(ProfileLocation::default());
    dict.stack_table.push(ProfileStack::default());

    let mut func_loc_map: HashMap<String, i32> = HashMap::new();
    let mut samples = Vec::new();
    for (frames, count) in stacks {
        // Folded stacks are root-first; OTLP ProfileStack.location_indices is leaf-first.
        let mut loc_indices = Vec::new();
        for frame in frames.iter().rev().copied() {
            let loc_idx = if let Some(&existing) = func_loc_map.get(frame) {
                existing
            } else {
                unpacked.add(FOLDED_FUNCTION_BYTES + 3 * frame.len())?;
                let name_idx = intern_str(&mut dict.string_table, &mut str_map, frame);
                let fn_idx = dict.function_table.len() as i32;
                dict.function_table.push(ProfileFunction {
                    name_strindex: name_idx,
                    system_name_strindex: name_idx,
                    filename_strindex: 0,
                    start_line: 0,
                });
                let loc_idx = dict.location_table.len() as i32;
                dict.location_table.push(ProfileLocation {
                    mapping_index: 0,
                    address: 0,
                    lines: vec![ProfileLine {
                        function_index: fn_idx,
                        line: 0,
                        column: 0,
                    }],
                    attribute_indices: Vec::new(),
                });
                func_loc_map.insert(frame.to_string(), loc_idx);
                loc_idx
            };
            loc_indices.push(loc_idx);
        }
        let stack_idx = dict.stack_table.len() as i32;
        dict.stack_table.push(ProfileStack {
            location_indices: loc_indices,
        });
        samples.push(OtlpProfileSample {
            stack_index: stack_idx,
            attribute_indices: Vec::new(),
            link_index: 0,
            values: vec![*count],
            timestamps_unix_nano: vec![start],
        });
    }
    let type_idx = intern_str(&mut dict.string_table, &mut str_map, "samples");
    let unit_idx = intern_str(&mut dict.string_table, &mut str_map, "count");
    let sample_count = samples.len();
    let profile = OtlpProfile {
        sample_type: Some(ProfileValueType {
            type_strindex: type_idx,
            unit_strindex: unit_idx,
        }),
        samples,
        time_unix_nano: start,
        duration_nano: duration,
        period_type: None,
        period: 0,
        profile_id: Uuid::new_v4().simple().to_string(),
        dropped_attributes_count: 0,
        original_payload_format: "folded".to_string(),
        attribute_indices: Vec::new(),
    };
    Ok((
        wrap_pyroscope_profile(res_attrs, profile, dict),
        sample_count,
    ))
}

/// The place of the kind that a profile is stored as, of those it measured
/// (`selectCanonicalSampleTypeIndex`): CPU time, else wall time, else the memory in use, else the
/// memory allocated, whichever the profile calls its default. Where it has none of them, that
/// default, else its last: Go writes how often something was waited for before how long.
fn kept_sample_type<'a>(pprof: &'a ParsedPprof, text_at: impl Fn(i64) -> &'a str) -> usize {
    let kinds = &pprof.sample_types;
    let is = |kind: &PprofValueType, name: &str, unit: &str| {
        text_at(kind.type_idx).eq_ignore_ascii_case(name)
            && (unit.is_empty() || text_at(kind.unit_idx).eq_ignore_ascii_case(unit))
    };
    let first = [
        ("cpu", "nanoseconds"),
        ("wall", ""),
        ("inuse_space", "bytes"),
        ("alloc_space", "bytes"),
    ]
    .into_iter()
    .find_map(|(name, unit)| kinds.iter().position(|kind| is(kind, name, unit)));
    let default = Some(pprof.default_sample_type).filter(|default| *default != 0);
    first
        .or_else(|| kinds.iter().position(|kind| Some(kind.type_idx) == default))
        .unwrap_or_else(|| kinds.len().saturating_sub(1))
}

/// 2. Full pprof protobuf translation
fn decode_pyroscope_pprof(
    input: &PyroscopeDecodeInput<'_>,
    pprof: &ParsedPprof,
    res_attrs: Vec<KeyValue>,
    unpacked: &mut Unpacked,
) -> Result<(OtlpProfilesRequest, usize), PyroscopeDecodeError> {
    let pprof_str = |idx: i64| -> &str {
        usize::try_from(idx)
            .ok()
            .and_then(|i| pprof.string_table.get(i))
            .map(String::as_str)
            .unwrap_or("")
    };

    let mut dict = ProfilesDictionary::default();
    let mut str_map = HashMap::new();
    intern_str(&mut dict.string_table, &mut str_map, "");
    // To look a text up is to go over all of it: done once, however much names it.
    let mut known: HashMap<i64, i32> = HashMap::new();
    let mut intern = |table: &mut Vec<String>, idx: i64| {
        *known
            .entry(idx)
            .or_insert_with(|| intern_str(table, &mut str_map, pprof_str(idx)))
    };
    dict.mapping_table.push(ProfileMapping::default());
    dict.function_table.push(ProfileFunction::default());
    dict.location_table.push(ProfileLocation::default());
    dict.stack_table.push(ProfileStack::default());

    let mut mapping_id_to_idx: HashMap<u64, i32> = HashMap::new();
    for m in &pprof.mappings {
        let idx = dict.mapping_table.len() as i32;
        let filename_idx = intern(&mut dict.string_table, m.filename);
        dict.mapping_table.push(ProfileMapping {
            memory_start: m.memory_start,
            memory_limit: m.memory_limit,
            file_offset: m.file_offset,
            filename_strindex: filename_idx,
            attribute_indices: Vec::new(),
        });
        mapping_id_to_idx.insert(m.id, idx);
    }

    let mut func_id_to_idx: HashMap<u64, i32> = HashMap::new();
    for f in &pprof.functions {
        let idx = dict.function_table.len() as i32;
        let name_idx = intern(&mut dict.string_table, f.name);
        let sys_idx = intern(&mut dict.string_table, f.system_name);
        let file_idx = intern(&mut dict.string_table, f.filename);
        dict.function_table.push(ProfileFunction {
            name_strindex: name_idx,
            system_name_strindex: sys_idx,
            filename_strindex: file_idx,
            start_line: f.start_line,
        });
        func_id_to_idx.insert(f.id, idx);
    }

    let mut loc_id_to_idx: HashMap<u64, i32> = HashMap::new();
    for loc in &pprof.locations {
        let idx = dict.location_table.len() as i32;
        let mapping_idx = mapping_id_to_idx.get(&loc.mapping_id).copied().unwrap_or(0);
        let lines = loc
            .lines
            .iter()
            .map(|l| ProfileLine {
                function_index: func_id_to_idx.get(&l.function_id).copied().unwrap_or(0),
                line: l.line,
                column: 0,
            })
            .collect();
        dict.location_table.push(ProfileLocation {
            mapping_index: mapping_idx,
            address: loc.address,
            lines,
            attribute_indices: Vec::new(),
        });
        loc_id_to_idx.insert(loc.id, idx);
    }

    let value_col = kept_sample_type(pprof, pprof_str);
    let kept = pprof.sample_types.get(value_col);
    let sample_type = kept.map(|st| ProfileValueType {
        type_strindex: intern(&mut dict.string_table, st.type_idx),
        unit_strindex: intern(&mut dict.string_table, st.unit_idx),
    });

    let period_type_vt = pprof.period_type.as_ref().map(|pt| ProfileValueType {
        type_strindex: intern(&mut dict.string_table, pt.type_idx),
        unit_strindex: intern(&mut dict.string_table, pt.unit_idx),
    });

    let (time_ns, duration_ns) = input.window(pprof.time_nanos, pprof.duration_nanos);

    let mut samples = Vec::with_capacity(pprof.samples.len());
    for s in &pprof.samples {
        let loc_indices: Vec<i32> = s
            .location_ids
            .iter()
            .filter_map(|id| loc_id_to_idx.get(id).copied())
            .collect();
        let stack_idx = dict.stack_table.len() as i32;
        dict.stack_table.push(ProfileStack {
            location_indices: loc_indices,
        });

        let mut attr_indices = Vec::new();
        for lbl in &s.labels {
            if pprof_str(lbl.key).is_empty() {
                continue;
            }
            let key_idx = intern(&mut dict.string_table, lbl.key);
            let val = if lbl.str_idx != 0 {
                AnyValue::String(unpacked.copy(pprof_str(lbl.str_idx))?)
            } else {
                AnyValue::Int(lbl.num)
            };
            let attr_idx = dict.attribute_table.len() as i32;
            dict.attribute_table.push(ProfileKeyValueAndUnit {
                key_strindex: key_idx,
                value: Some(val),
                unit_strindex: 0,
            });
            attr_indices.push(attr_idx);
        }

        let val = s
            .values
            .get(value_col)
            .or_else(|| s.values.first())
            .copied()
            .unwrap_or(0)
            .max(0);
        samples.push(OtlpProfileSample {
            stack_index: stack_idx,
            attribute_indices: attr_indices,
            link_index: 0,
            values: vec![val],
            timestamps_unix_nano: vec![time_ns],
        });
    }

    let sample_count = samples.len();
    let profile = OtlpProfile {
        sample_type,
        samples,
        time_unix_nano: time_ns,
        duration_nano: duration_ns,
        period_type: period_type_vt,
        period: pprof.period,
        profile_id: Uuid::new_v4().simple().to_string(),
        dropped_attributes_count: 0,
        original_payload_format: "pprof".to_string(),
        attribute_indices: Vec::new(),
    };
    Ok((
        wrap_pyroscope_profile(res_attrs, profile, dict),
        sample_count,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ProtoWriter;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write as _;
    use std::time::{Duration, Instant};

    /// Decodes a Pyroscope profile payload (gzipped or raw pprof protobuf, or folded stack text)
    /// into a complete [`OtlpProfilesRequest`] with real function/location/stack dictionaries.
    fn decode_pyroscope_payload_to_otlp(
        service_name: &str,
        spy_name: &str,
        format_hint: &str,
        extra_labels: &[(String, String)],
        raw: &[u8],
        max_decoded_bytes: usize,
        now: DateTime<Utc>,
    ) -> Result<(OtlpProfilesRequest, usize), String> {
        let profile = unpack_pyroscope_upload(raw, max_decoded_bytes, max_decoded_bytes)
            .map_err(|err| err.to_string())?;
        let input = PyroscopeDecodeInput {
            service_name,
            spy_name,
            format_hint,
            extra_labels,
            profile: &profile,
            from_unix_nano: None,
            until_unix_nano: None,
            now,
        };
        decode_pyroscope_profile(&input, &mut Unpacked::decoded()).map_err(|err| err.to_string())
    }

    #[test]
    fn the_service_is_read_from_a_name_that_has_more_in_it() {
        for (name, service) in [
            ("orders-api.cpu{env=prod,region=eu}", "orders-api"),
            ("orders-api{env=prod}", "orders-api"),
            ("orders.api.alloc_space", "orders.api"),
            ("orders.api", "orders.api"),
            ("{env=prod}", "unknown"),
            ("", "unknown"),
        ] {
            assert_eq!(service_of_profile(name), service, "{name}");
        }
        for (labels, service, others) in [
            // The .NET SDK sends the type of the profile first.
            (
                [("__name__", "process_cpu"), ("service_name", "orders.cpu")],
                "orders.cpu",
                1,
            ),
            (
                [("service_name", " "), ("__name__", "orders.wall{a=b}")],
                "orders",
                1,
            ),
            ([("__name__", "process_cpu"), ("env", "prod")], "unknown", 2),
        ] {
            let labels = labels.map(|(name, value)| (name.to_string(), value.to_string()));
            let (read, rest) = service_of_series(labels.to_vec());
            assert_eq!((read.as_str(), rest.len()), (service, others), "{labels:?}");
        }
    }

    #[test]
    fn a_requested_time_is_read_in_the_unit_its_digits_say() {
        let now = DateTime::from_timestamp_nanos(1_766_500_100_000_000_000);
        for (time, unix_nano) in [
            ("1766500000", Some(1_766_500_000_000_000_000)),
            ("1766500000123", Some(1_766_500_000_123_000_000)),
            ("1766500000123456", Some(1_766_500_000_123_456_000)),
            ("1766500000123456789", Some(1_766_500_000_123_456_789)),
            ("1_766_500_000", Some(1_766_500_000_000_000_000)),
            ("now-10s", None),
            ("", None),
            ("0", None),
            // Before the year 2000, and more than a day ahead.
            ("946684799", None),
            ("1766587000", None),
        ] {
            assert_eq!(requested_unix_nano(Some(time), now), unix_nano, "{time}");
        }
        assert_eq!(requested_unix_nano(None, now), None);
    }

    /// When a profile of `raw` began and how long it took, and its type and unit, asked for with
    /// `format` from second 1766500000 until ten seconds later, and received at 1766500100.
    fn window_and_type(
        format: &str,
        raw: &[u8],
    ) -> Result<(u64, u64, String), PyroscopeDecodeError> {
        let second = 1_000_000_000;
        let input = PyroscopeDecodeInput {
            service_name: "orders",
            spy_name: "rbspy",
            format_hint: format,
            extra_labels: &[],
            profile: raw,
            from_unix_nano: Some(1_766_500_000 * second),
            until_unix_nano: Some(1_766_500_010 * second),
            now: DateTime::from_timestamp_nanos(1_766_500_100_000_000_000),
        };
        let (request, _) = decode_pyroscope_profile(&input, &mut Unpacked::decoded())?;
        let profile = &request.resource_profiles[0].scope_profiles[0].profiles[0];
        let text = |index: i32| request.dictionary.string_table[index as usize].as_str();
        let sample_type = profile.sample_type.clone().unwrap_or_default();
        assert_eq!(
            profile.samples[0].timestamps_unix_nano,
            [profile.time_unix_nano]
        );
        Ok((
            profile.time_unix_nano / second,
            profile.duration_nano / second,
            format!(
                "{}/{}",
                text(sample_type.type_strindex),
                text(sample_type.unit_strindex)
            ),
        ))
    }

    #[test]
    fn a_profile_is_of_the_time_it_or_its_request_states() -> Result<(), PyroscopeDecodeError> {
        let pprof = |began: u64, took: u64| {
            let mut profile = ProtoWriter::new();
            let mut sample = ProtoWriter::new();
            sample.write_varint_field(2, 7);
            profile.write_bytes_field(2, &sample.into_bytes());
            for text in ["", "cpu", "nanoseconds"] {
                profile.write_string_field(6, text);
            }
            let mut sample_type = ProtoWriter::new();
            sample_type.write_varint_field(1, 1);
            sample_type.write_varint_field(2, 2);
            profile.write_bytes_field(1, &sample_type.into_bytes());
            profile.write_varint_field(9, began);
            profile.write_varint_field(10, took);
            profile.into_bytes()
        };
        let own = 1_766_499_000_000_000_000;
        let cpu = "cpu/nanoseconds".to_string();
        for (began, took, expected) in [
            (own, 5_000_000_000, (1_766_499_000, 5)),
            (own, 0, (1_766_499_000, 1_010)),
            (0, 0, (1_766_500_000, 10)),
            // Microseconds where nanoseconds belong: a day in 1970.
            (own / 1_000, 0, (1_766_500_000, 10)),
        ] {
            assert_eq!(
                window_and_type("", &pprof(began, took))?,
                (expected.0, expected.1, cpu.clone())
            );
        }
        for format in ["folded", "Collapsed ", ""] {
            assert_eq!(
                window_and_type(format, b"main;handle 4\n\nmain 1.5\n")?,
                (1_766_500_000, 10, "samples/count".to_string())
            );
        }
        Ok(())
    }

    /// A profile that measured `kinds` in its one sample, each a type, its unit and its value,
    /// and calls `default` its default.
    fn pprof_of(kinds: &[(&str, &str, u64)], default: &str) -> Vec<u8> {
        let mut texts = vec![""];
        let mut place = |text| {
            let known = texts.iter().position(|known| *known == text);
            known.unwrap_or_else(|| {
                texts.push(text);
                texts.len() - 1
            }) as u64
        };
        let mut profile = ProtoWriter::new();
        let mut sample = ProtoWriter::new();
        for (kind, unit, value) in kinds {
            let mut sample_type = ProtoWriter::new();
            sample_type.write_varint_field(1, place(*kind));
            sample_type.write_varint_field(2, place(*unit));
            profile.write_bytes_field(1, &sample_type.into_bytes());
            sample.write_varint_field(2, *value);
        }
        profile.write_varint_field(15, place(default));
        profile.write_bytes_field(2, &sample.into_bytes());
        for text in texts {
            profile.write_string_field(6, text);
        }
        profile.into_bytes()
    }

    #[test]
    fn a_profile_of_several_kinds_is_stored_as_the_one_the_guide_says() -> Result<(), String> {
        // What Grafana Alloy reads of a Go program's memory, the .NET profiler with allocations
        // and locks, Go's `mutex` and `block`, and the heap of Node.js.
        let allocs = [
            ("alloc_objects", "count", 900),
            ("alloc_space", "bytes", 90_000),
            ("inuse_objects", "count", 3),
            ("inuse_space", "bytes", 300),
        ];
        let dot_net = [
            ("cpu", "nanoseconds", 20),
            ("alloc_samples", "count", 0),
            ("alloc_size", "bytes", 0),
            ("lock_count", "count", 0),
            ("lock_time", "nanoseconds", 0),
        ];
        let waits = [("contentions", "count", 4), ("delay", "nanoseconds", 8_000)];
        let heap = [("objects", "count", 4), ("space", "bytes", 512)];
        let wall = [
            ("samples", "count", 2),
            ("wall", "microseconds", 7),
            heap[1],
        ];
        for (kinds, default, kept) in [
            (&allocs[..], "alloc_space", allocs[3]),
            (&allocs[..2], "alloc_objects", allocs[1]),
            (&dot_net, "", dot_net[0]),
            (&dot_net, "lock_time", dot_net[0]),
            (&wall, "space", wall[1]),
            (&waits, "", waits[1]),
            (&heap, "", heap[1]),
            (&heap, "objects", heap[0]),
        ] {
            let raw = pprof_of(kinds, default);
            let (request, _) =
                decode_pyroscope_payload_to_otlp("svc", "gospy", "", &[], &raw, 1024, Utc::now())?;
            let text = |index: i32| request.dictionary.string_table[index as usize].as_str();
            let profile = &request.resource_profiles[0].scope_profiles[0].profiles[0];
            let sample_type = profile.sample_type.clone().unwrap_or_default();
            assert_eq!(
                (
                    text(sample_type.type_strindex),
                    text(sample_type.unit_strindex),
                    &profile.samples[0].values[..]
                ),
                (kept.0, kept.1, &[kept.2 as i64][..]),
                "{kinds:?}, {default}"
            );
        }
        Ok(())
    }

    #[test]
    fn what_is_no_profile_is_refused_with_what_to_send() {
        for (format, raw, message) in [
            ("", &b"FLR\0\0\x02"[..], JFR_UNSUPPORTED_MESSAGE),
            ("collapsed", b"\n \n", NOT_FOLDED_MESSAGE),
            ("folded", b"main 4\0", NOT_FOLDED_MESSAGE),
            ("", b"\xff\xfe", NOT_A_PROFILE_MESSAGE),
        ] {
            assert_eq!(
                window_and_type(format, raw),
                Err(PyroscopeDecodeError::Invalid(message.to_string()))
            );
        }
    }

    /// How often the stacks of folded text were seen, in the order of its lines.
    fn counts_of(format: &str, text: &str) -> Result<Vec<i64>, String> {
        let raw = text.as_bytes();
        let (request, _) =
            decode_pyroscope_payload_to_otlp("svc", "pyspy", format, &[], raw, 1024, Utc::now())?;
        let profile = &request.resource_profiles[0].scope_profiles[0].profiles[0];
        let samples = profile.samples.iter();
        Ok(samples.map(|sample| sample.values[0]).collect())
    }

    /// Python writes `5.0` for a number that it has divided, and `1e3` is one too.
    #[test]
    fn a_number_with_a_point_or_an_exponent_counts() -> Result<(), String> {
        for (number, count) in [
            ("5", 5),
            ("5.0", 5),
            ("1e3", 1_000),
            ("2.5E+2", 250),
            ("+7", 7),
            ("0", 0),
        ] {
            for format in ["folded", ""] {
                let text = format!("main;work {number}\nmain;handle request 2\n");
                assert_eq!(counts_of(format, &text)?, [count, 2], "{number}");
            }
        }
        Ok(())
    }

    #[test]
    fn folded_text_with_a_line_that_is_no_stack_is_refused_and_the_line_is_named() {
        for (line, fault) in [
            ("main;work", "does not end with a number"),
            ("main;work many", "does not end with a number"),
            ("main;work 5,0", "does not end with a number"),
            ("main;work NaN", "does not end with a number"),
            ("main;work Infinity", "does not end with a number"),
            ("main;work -1", "ends with a negative number"),
            ("5", "has no frame"),
            (" ; ; 5", "has no frame"),
        ] {
            // The empty line counts, as it does in an editor.
            let text = format!("main 4\n\n{line}\nmain 1\n");
            let refusal = format!("{NOT_FOLDED_MESSAGE} Line 3 {fault}.");
            assert_eq!(counts_of("folded", &text), Err(refusal), "{line}");
            // The same text that does not say what it is.
            assert_eq!(
                counts_of("", &text),
                Err(NOT_A_PROFILE_MESSAGE.to_string()),
                "{line}"
            );
        }
    }

    #[test]
    fn a_pprof_with_every_part_is_read() {
        let now = Utc::now();
        assert!(decode_pyroscope_payload_to_otlp("svc", "gospy", "", &[], b"", 1024, now).is_err());

        // Build full pprof protobuf with mappings, functions, locations, labels (str & num), period_type, default_sample_type
        let mut pp = ProtoWriter::new();
        for s in [
            "",
            "cpu",
            "nanoseconds",
            "/bin/app",
            "main.work",
            "main_work",
            "main.go",
            "thread",
            "worker-1",
            "pid",
        ] {
            pp.write_string_field(6, s);
        }
        // sample_type (field 1): cpu / nanoseconds
        let mut st = ProtoWriter::new();
        st.write_varint_field(1, 1);
        st.write_varint_field(2, 2);
        st.write_varint_field(99, 0);
        pp.write_bytes_field(1, &st.into_bytes());
        // period_type (field 11)
        let mut pt = ProtoWriter::new();
        pt.write_varint_field(1, 1);
        pt.write_varint_field(2, 2);
        pp.write_bytes_field(11, &pt.into_bytes());
        pp.write_varint_field(9, 1_700_000_000_000_000_000);
        pp.write_varint_field(10, 10_000_000_000);
        pp.write_varint_field(12, 10_000_000);
        pp.write_varint_field(15, 1); // default_sample_type = "cpu" (index 1)
                                      // mapping (field 3)
        let mut m = ProtoWriter::new();
        m.write_varint_field(1, 1);
        m.write_varint_field(2, 0x1000);
        m.write_varint_field(3, 0x2000);
        m.write_varint_field(4, 0);
        m.write_varint_field(5, 3);
        m.write_varint_field(99, 0);
        pp.write_bytes_field(3, &m.into_bytes());
        // function (field 5)
        let mut f = ProtoWriter::new();
        f.write_varint_field(1, 1);
        f.write_varint_field(2, 4);
        f.write_varint_field(3, 5);
        f.write_varint_field(4, 6);
        f.write_varint_field(5, 42);
        f.write_varint_field(99, 0);
        pp.write_bytes_field(5, &f.into_bytes());
        // location (field 4)
        let mut loc = ProtoWriter::new();
        loc.write_varint_field(1, 10);
        loc.write_varint_field(2, 1);
        loc.write_varint_field(3, 0x1040);
        let mut line = ProtoWriter::new();
        line.write_varint_field(1, 1);
        line.write_varint_field(2, 44);
        line.write_varint_field(99, 0);
        loc.write_bytes_field(4, &line.into_bytes());
        loc.write_varint_field(99, 0);
        pp.write_bytes_field(4, &loc.into_bytes());
        // sample (field 2) with packed location_ids, packed values, string label, numeric label, empty-key label
        let mut samp = ProtoWriter::new();
        let mut loc_ids = ProtoWriter::new();
        loc_ids.write_raw_varint(10);
        samp.write_bytes_field(1, &loc_ids.into_bytes());
        let mut vals = ProtoWriter::new();
        vals.write_raw_varint(500);
        samp.write_bytes_field(2, &vals.into_bytes());
        let mut lbl_str = ProtoWriter::new();
        lbl_str.write_varint_field(1, 7);
        lbl_str.write_varint_field(2, 8);
        lbl_str.write_varint_field(99, 0);
        samp.write_bytes_field(3, &lbl_str.into_bytes());
        let mut lbl_num = ProtoWriter::new();
        lbl_num.write_varint_field(1, 9);
        lbl_num.write_varint_field(3, 1234);
        samp.write_bytes_field(3, &lbl_num.into_bytes());
        let mut lbl_empty = ProtoWriter::new();
        lbl_empty.write_varint_field(1, 0);
        samp.write_bytes_field(3, &lbl_empty.into_bytes());
        samp.write_varint_field(99, 0);
        pp.write_bytes_field(2, &samp.into_bytes());
        pp.write_varint_field(99, 0);

        let res = decode_pyroscope_payload_to_otlp(
            "billing",
            "gospy",
            "pprof",
            &[("env".to_string(), "prod".to_string())],
            &pp.into_bytes(),
            1024 * 1024,
            now,
        );
        assert!(res.is_ok());
        if let Ok((req, count)) = res {
            assert_eq!(count, 1);
            assert_eq!(req.resource_profiles.len(), 1);
        }
    }

    #[test]
    fn a_profile_is_read_in_a_time_that_grows_with_its_length() -> Result<(), String> {
        const PARTS: u64 = 20_000;
        let long = "n".repeat(1024 * 1024);
        let mut profile = ProtoWriter::new();
        for text in ["", &long] {
            profile.write_string_field(6, text);
        }
        for id in 1..=PARTS {
            let mut mapping = ProtoWriter::new();
            mapping.write_varint_field(1, id);
            mapping.write_varint_field(5, 1);
            profile.write_bytes_field(3, &mapping.into_bytes());
            let mut function = ProtoWriter::new();
            function.write_varint_field(1, id);
            for name in [2, 3, 4] {
                function.write_varint_field(name, 1);
            }
            profile.write_bytes_field(5, &function.into_bytes());
            let mut label = ProtoWriter::new();
            label.write_varint_field(1, 1);
            label.write_varint_field(3, id);
            let mut sample = ProtoWriter::new();
            sample.write_varint_field(2, 7);
            sample.write_bytes_field(3, &label.into_bytes());
            profile.write_bytes_field(2, &sample.into_bytes());
        }
        let raw = profile.into_bytes();
        let started = Instant::now();
        let (request, samples) =
            decode_pyroscope_payload_to_otlp("svc", "gospy", "", &[], &raw, raw.len(), Utc::now())?;
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(samples as u64, PARTS);
        let read = request.dictionary;
        assert!(read.string_table == ["", &long]);
        let functions = read.function_table[1..].iter();
        let names = functions.flat_map(|function| {
            [
                function.name_strindex,
                function.system_name_strindex,
                function.filename_strindex,
            ]
        });
        let files = read.mapping_table[1..].iter();
        let keys = read.attribute_table.iter();
        let named: Vec<i32> = names
            .chain(files.map(|mapping| mapping.filename_strindex))
            .chain(keys.map(|attribute| attribute.key_strindex))
            .collect();
        assert!(named == vec![1; 5 * PARTS as usize]);
        Ok(())
    }

    #[test]
    fn pyroscope_decompression_ceiling_arithmetic_matches_ghsa_cp58_wc9q_qv53(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let gzip_bytes = |data: &[u8]| -> Result<Vec<u8>, std::io::Error> {
            let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(data)?;
            enc.finish()
        };

        assert_eq!(MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES, 32 * 1024 * 1024);
        assert_eq!(MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES, 64 * 1024 * 1024);

        // 1. Ample budget inflates normally and reports exact spent bytes.
        let gz_small = gzip_bytes(b"profile bytes")?;
        let mut budget = MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES;
        let out = decompress_pyroscope_if_needed(
            &gz_small,
            MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
            &mut budget,
        )?;
        assert_eq!(out, b"profile bytes");
        assert_eq!(budget, MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES - 13);

        // 2. Payload exactly AT remaining budget is allowed; 1 byte over is refused as TooLarge.
        let gz_1024 = gzip_bytes(&vec![0_u8; 1024])?;
        let mut budget = 1024;
        let exact = decompress_pyroscope_if_needed(
            &gz_1024,
            MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
            &mut budget,
        )?;
        assert_eq!(exact.len(), 1024);
        assert_eq!(budget, 0);

        let gz_1025 = gzip_bytes(&vec![0_u8; 1025])?;
        assert_eq!(
            decompress_pyroscope_if_needed(
                &gz_1025,
                MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                &mut 1024,
            ),
            Err(PyroscopeDecodeError::TooLarge)
        );

        // 3. Per-profile ceiling still applies when remaining request budget is larger.
        assert_eq!(
            decompress_pyroscope_if_needed(&gz_1025, 1024, &mut (64 * 1024)),
            Err(PyroscopeDecodeError::TooLarge)
        );

        // 4. Exhausted (0) budget refuses gzip payloads immediately instead of treating 0 as unlimited.
        assert_eq!(
            decompress_pyroscope_if_needed(
                &gz_small,
                MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                &mut 0,
            ),
            Err(PyroscopeDecodeError::TooLarge)
        );

        // 5. Identity bytes pass through untouched spending 0 budget even when budget is 0.
        let plain = decompress_pyroscope_if_needed(b"not gzip", 1024, &mut 0)?;
        assert_eq!(plain, b"not gzip");

        // 6. Corrupt gzip stream surfaces as Invalid (400), never TooLarge (413).
        let mut corrupt = vec![0x1f_u8, 0x8b];
        corrupt.extend_from_slice(b"garbage");
        assert!(matches!(
            decompress_pyroscope_if_needed(
                &corrupt,
                MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
                &mut 1024,
            ),
            Err(PyroscopeDecodeError::Invalid(_))
        ));
        Ok(())
    }
}
