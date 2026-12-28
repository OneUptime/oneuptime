//! Sentry's profiles as OpenTelemetry's: how long each thread was seen in each of its stacks.

use super::envelope::{origin_resource_of, Translation, SCOPE_NAME};
use super::values::{hex_id, list_of, string_of, trimmed_text_of, whole_number};
use super::*;
use crate::otlp_fields::{first_text, named_scope, stated_unix_nano};
use ou_telemetry::otlp_codec::{
    OtlpProfile, OtlpProfileSample, OtlpProfilesRequest, ProfileFunction, ProfileKeyValueAndUnit,
    ProfileLine, ProfileLink, ProfileLocation, ProfileStack, ProfileValueType, ProfilesDictionary,
    ResourceProfiles, ScopeProfiles,
};

/// The nanoseconds between two samples when a profile does not tell: Sentry's SDKs take 100 a
/// second.
const USUAL_INTERVAL: u64 = 10_000_000;

/// The intervals an SDK samples at, 100 microseconds to a second.
const INTERVALS: std::ops::RangeInclusive<u64> = 100_000..=1_000_000_000;

/// A thread's stack at a moment.
struct Sample {
    thread: String,
    stack: usize,
    time: u64,
}

impl Translation {
    /// The profile of a transaction, or a part of the profile of a whole process, whose samples
    /// say their own time. `None` for one without samples: Android sends a trace file.
    pub(super) fn profile(
        &mut self,
        item: &Value,
        is_part: bool,
    ) -> Result<Option<OtlpProfilesRequest>, UnpackedTooLarge> {
        let profile = &item["profile"];
        let stacks = list_of(&profile["stacks"]);
        let started = stated_unix_nano(&item["timestamp"]).unwrap_or(self.now_ns);
        let samples: Vec<Sample> = list_of(&profile["samples"])
            .iter()
            .filter_map(|sample| {
                Some(Sample {
                    thread: trimmed_text_of(&sample["thread_id"]),
                    stack: usize::try_from(whole_number(&sample["stack_id"])?)
                        .ok()
                        .filter(|stack| *stack < stacks.len())?,
                    time: if is_part {
                        stated_unix_nano(&sample["timestamp"])?
                    } else {
                        started.checked_add(whole_number(&sample["elapsed_since_start_ns"])?)?
                    },
                })
            })
            .collect();
        let times = || samples.iter().map(|sample| sample.time);
        let (Some(start), Some(end)) = (times().min(), times().max()) else {
            return Ok(None);
        };
        let interval = interval_of(&samples);
        let platform = string_of(&item["platform"]).to_lowercase();
        let mut tables = Tables::of(&profile["frames"], stacks, &platform);

        // A transaction's profile belongs to its trace, and to its span when that was sent too.
        let transaction = match &item["transactions"] {
            Value::Array(transactions) if item["transaction"].is_null() => transactions.first(),
            _ => Some(&item["transaction"]),
        };
        let transaction = transaction.unwrap_or(&Value::Null);
        let transaction_id = hex_id(&transaction["id"], 32).unwrap_or_default();
        let root = self.transactions.get(&transaction_id);
        let trace_id = hex_id(&transaction["trace_id"], 32)
            .or_else(|| root.map(|(trace_id, _)| trace_id.clone()));
        let link = trace_id.map(|trace_id| ProfileLink {
            span_id: root
                .filter(|(root_trace, _)| *root_trace == trace_id)
                .map_or_else(String::new, |(_, span_id)| span_id.clone()),
            trace_id,
        });
        let is_linked = link.is_some();
        tables.0.link_table.extend(link);
        let active_thread = trimmed_text_of(&transaction["active_thread_id"]);

        let mut seen: BTreeMap<(&str, usize), (u64, u64)> = BTreeMap::new();
        for sample in &samples {
            let (count, first) = seen
                .entry((&sample.thread, sample.stack))
                .or_insert((0, sample.time));
            *count += 1;
            *first = sample.time.min(*first);
        }
        let threads = &profile["thread_metadata"];
        let mut thread_attributes: BTreeMap<&str, Vec<i32>> = BTreeMap::new();
        let samples = seen
            .into_iter()
            .map(|((thread, stack), (count, first))| OtlpProfileSample {
                stack_index: index_of(stack),
                values: vec![i64::try_from(count.saturating_mul(interval)).unwrap_or(i64::MAX)],
                timestamps_unix_nano: vec![first],
                attribute_indices: thread_attributes
                    .entry(thread)
                    .or_insert_with(|| {
                        let name = string_of(&threads[thread]["name"]);
                        tables.attributes([("thread.id", thread), ("thread.name", name)])
                    })
                    .clone(),
                link_index: i32::from(
                    is_linked && (active_thread.is_empty() || active_thread == thread),
                ),
            })
            .collect();
        let wall_time = ProfileValueType {
            type_strindex: tables.string("wall"),
            unit_strindex: tables.string("nanoseconds"),
        };
        let (own_id, format) = if is_part {
            ("chunk_id", "sentry.profile_chunk")
        } else {
            ("event_id", "sentry.profile")
        };
        let profile = OtlpProfile {
            sample_type: Some(wall_time.clone()),
            samples,
            time_unix_nano: start,
            duration_nano: end - start + interval,
            period_type: Some(wall_time),
            period: i64::try_from(interval).unwrap_or(i64::MAX),
            profile_id: hex_id(&item[own_id], 32)
                .unwrap_or_else(|| Uuid::new_v4().simple().to_string()),
            dropped_attributes_count: 0,
            original_payload_format: format.to_string(),
            attribute_indices: tables.attributes([
                ("sentry.transaction.name", string_of(&transaction["name"])),
                ("sentry.transaction.id", &transaction_id),
                (
                    "sentry.profiler_id",
                    &hex_id(&item["profiler_id"], 32).unwrap_or_default(),
                ),
                ("sentry.platform", &platform),
            ]),
        };
        let sdk = &item["client_sdk"];
        let origin = self.origin(
            [
                "",
                string_of(&item["release"]),
                string_of(&item["environment"]),
                "",
                string_of(&sdk["name"]),
                string_of(&sdk["version"]),
            ],
            &platform,
        );
        self.count_record_of(&origin)?;
        Ok(Some(OtlpProfilesRequest {
            resource_profiles: vec![ResourceProfiles {
                resource: Some(origin_resource_of(&origin)),
                scope_profiles: vec![ScopeProfiles {
                    scope: named_scope(SCOPE_NAME),
                    profiles: vec![profile],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
            dictionary: tables.0,
        }))
    }
}

/// What a profile's samples point into. The frames and the stacks have the places Sentry gave
/// them; the first text and the first link stand for none.
struct Tables(ProfilesDictionary);

impl Tables {
    fn of(frames: &Value, stacks: &[Value], platform: &str) -> Self {
        let mut tables = Self(ProfilesDictionary {
            string_table: vec![String::new()],
            link_table: vec![ProfileLink::default()],
            ..ProfilesDictionary::default()
        });
        let frames = list_of(frames);
        for (index, frame) in frames.iter().enumerate() {
            let named = |names: [&str; 3]| first_text(names.map(|name| string_of(&frame[name])));
            let function = first_text([&*named(["function", "instruction_addr", ""]), "<unknown>"]);
            let function = ProfileFunction {
                name_strindex: tables.string(&function),
                filename_strindex: tables.string(&named(["filename", "abs_path", "module"])),
                ..ProfileFunction::default()
            };
            let own_platform = string_of(&frame["platform"]).to_lowercase();
            let frame_type = frame_type_of(&first_text([own_platform.as_str(), platform]));
            let location = ProfileLocation {
                lines: vec![ProfileLine {
                    function_index: index_of(index),
                    line: whole_number(&frame["lineno"])
                        .and_then(|line| i64::try_from(line).ok())
                        .unwrap_or(0),
                    column: 0,
                }],
                attribute_indices: tables.attributes([("profile.frame.type", frame_type)]),
                ..ProfileLocation::default()
            };
            tables.0.function_table.push(function);
            tables.0.location_table.push(location);
        }
        tables.0.stack_table = stacks
            .iter()
            .map(|stack| ProfileStack {
                location_indices: list_of(stack)
                    .iter()
                    .filter_map(|frame| usize::try_from(whole_number(frame)?).ok())
                    .filter(|frame| *frame < frames.len())
                    .map(index_of)
                    .collect(),
            })
            .collect();
        tables
    }

    fn string(&mut self, text: &str) -> i32 {
        let strings = &mut self.0.string_table;
        strings.push(text.to_string());
        index_of(strings.len() - 1)
    }

    /// The places of attributes with these names and texts, but for the empty ones.
    fn attributes<const N: usize>(&mut self, attributes: [(&str, &str); N]) -> Vec<i32> {
        let mut indices = Vec::new();
        for (name, text) in attributes {
            if text.is_empty() {
                continue;
            }
            let attribute = ProfileKeyValueAndUnit {
                key_strindex: self.string(name),
                value: Some(AnyValue::String(text.to_string())),
                unit_strindex: 0,
            };
            self.0.attribute_table.push(attribute);
            indices.push(index_of(self.0.attribute_table.len() - 1));
        }
        indices
    }
}

fn index_of(place: usize) -> i32 {
    i32::try_from(place).unwrap_or(i32::MAX)
}

/// The nanoseconds between two samples of a thread: the middle one of all of them.
fn interval_of(samples: &[Sample]) -> u64 {
    let mut times: Vec<(&str, u64)> = samples
        .iter()
        .map(|sample| (sample.thread.as_str(), sample.time))
        .collect();
    times.sort_unstable();
    let mut gaps: Vec<u64> = times
        .iter()
        .zip(times.iter().skip(1))
        .filter(|(a, b)| a.0 == b.0 && a.1 < b.1)
        .map(|(a, b)| b.1 - a.1)
        .collect();
    gaps.sort_unstable();
    gaps.get(gaps.len() / 2)
        .copied()
        .filter(|gap| INTERVALS.contains(gap))
        .unwrap_or(USUAL_INTERVAL)
}

/// OpenTelemetry's name of the frames of a platform, "" for one it has none for.
fn frame_type_of(platform: &str) -> &'static str {
    match platform {
        "python" => "cpython",
        "node" | "javascript" => "v8js",
        "java" | "android" | "kotlin" => "jvm",
        "cocoa" | "native" | "objc" | "rust" => "native",
        "ruby" => "ruby",
        "php" => "php",
        "go" => "go",
        "csharp" | "dotnet" => "dotnet",
        "elixir" => "beam",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_type_of_maps_every_supported_platform() {
        for (platform, expected) in [
            ("python", "cpython"),
            ("node", "v8js"),
            ("javascript", "v8js"),
            ("java", "jvm"),
            ("android", "jvm"),
            ("kotlin", "jvm"),
            ("cocoa", "native"),
            ("native", "native"),
            ("objc", "native"),
            ("rust", "native"),
            ("ruby", "ruby"),
            ("php", "php"),
            ("go", "go"),
            ("csharp", "dotnet"),
            ("dotnet", "dotnet"),
            ("elixir", "beam"),
            ("unknown", ""),
        ] {
            assert_eq!(frame_type_of(platform), expected, "{platform}");
        }
    }
}
