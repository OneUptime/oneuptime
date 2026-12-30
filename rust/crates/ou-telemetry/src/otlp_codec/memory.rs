//! What a request takes in memory once it is decoded, counted over its bytes before it is.
//!
//! A record takes its place in memory however little it says, so how long a request is does not
//! tell what it takes.

use super::json_tree::JsonSize;
use super::*;
use crate::auth::BudgetSignal;
use ou_config::js_json;

/// The most a request may take once it is decoded. Records with all their fields take five to
/// eight times their own size, so a request of real ones may be as large as any.
pub(crate) const MAX_DECODED_BYTES: usize = 512 * 1024 * 1024;

/// What an allocation takes beside what is put in it.
const ALLOCATION_BYTES: usize = 32;
/// How many entries a list has room for as soon as it has one.
const FIRST_ENTRIES: usize = 4;
/// How many messages deep the first value of a request lies at most.
const LEVELS_ABOVE_A_VALUE: u32 = 10;
/// How many kinds of lists one message has at most.
const MAX_LISTS: usize = 7;

/// What a request of `signal` takes once it is decoded. Counting ends where it is past
/// [`MAX_DECODED_BYTES`].
pub fn decoded_bytes(
    signal: BudgetSignal,
    is_protobuf: bool,
    body: &[u8],
) -> Result<usize, CodecError> {
    if !is_protobuf {
        let size: JsonSize =
            js_json::from_slice(body).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
        return Ok(size.bytes);
    }
    let message = match signal {
        BudgetSignal::Logs => &LOGS,
        BudgetSignal::Traces => &TRACES,
        BudgetSignal::Metrics => &METRICS,
        BudgetSignal::Profiles => &PROFILES,
        BudgetSignal::SecurityEvents => return Ok(0),
    };
    let mut taken = 0;
    // What is no OTLP ends the counting where the decoder refuses it, with no more taken by then.
    let _ = message.count(body, 0, &mut taken);
    Ok(taken)
}

/// What a text of `length` bytes takes.
pub(super) fn text_bytes(length: usize) -> usize {
    ALLOCATION_BYTES + length
}

/// What the text `sent` takes once it is read. A byte that is no UTF-8 is read as a letter of
/// three.
fn sent_text_bytes(sent: &[u8]) -> usize {
    text_bytes(match std::str::from_utf8(sent) {
        Ok(text) => text.len(),
        Err(_) => 3 * sent.len(),
    })
}

/// What a list of `entries` takes, which grows to twice its room when that is full.
pub(super) fn list_bytes(entries: usize, entry: usize) -> usize {
    let room = match entries {
        0 => 0,
        _ => entries.next_power_of_two().max(FIRST_ENTRIES),
    };
    room.saturating_mul(entry)
}

/// A message of OTLP, as the decoders read it.
struct Message {
    /// What one takes in the list it is kept in, 0 for a part of the message around it.
    size: usize,
    /// The fields that take memory of their own. Any other is a text at most.
    fields: &'static [(u32, Field)],
}

enum Field {
    Message(&'static Message),
    /// A list of numbers of this size, each some bytes of which the last is below 128.
    Numbers(usize),
    Texts,
}

const fn listed<T>(fields: &'static [(u32, Field)]) -> Message {
    assert!(fields.len() <= MAX_LISTS);
    Message {
        size: size_of::<T>(),
        fields,
    }
}

const fn part(fields: &'static [(u32, Field)]) -> Message {
    assert!(fields.len() <= MAX_LISTS);
    Message { size: 0, fields }
}

impl Message {
    /// Adds to `taken` what `bytes`, a message of this kind, takes beside its own place. `None`
    /// where the reading ends before the message does.
    fn count(&self, bytes: &[u8], level: u32, taken: &mut usize) -> Option<()> {
        if level > MAX_NESTING_DEPTH + LEVELS_ABOVE_A_VALUE {
            return None;
        }
        let mut reader = ProtoReader::new(bytes);
        let mut entries = [0usize; MAX_LISTS];
        while let Some((number, wire_type)) = reader.next_tag().ok()? {
            let mut lists = self.fields.iter().zip(&mut entries);
            let list = lists.find(|((of, _), _)| *of == number);
            if wire_type != 2 {
                reader.skip_field(wire_type).ok()?;
                if let Some(((_, Field::Numbers(size)), entries)) = list {
                    *entries += 1;
                    *taken += size;
                }
                continue;
            }
            let bytes = reader.read_bytes().ok()?;
            match list {
                Some(((_, Field::Message(message)), entries)) => {
                    *entries += 1;
                    *taken += message.size;
                    message.count(bytes, level + 1, taken)?;
                }
                Some(((_, Field::Numbers(size)), entries)) => {
                    let numbers = bytes.iter().filter(|byte| **byte < 128).count();
                    *entries += numbers;
                    *taken += numbers * size;
                }
                Some(((_, Field::Texts), entries)) => {
                    *entries += 1;
                    *taken += size_of::<String>() + sent_text_bytes(bytes);
                }
                None => *taken += sent_text_bytes(bytes),
            }
            if *taken > MAX_DECODED_BYTES {
                return None;
            }
        }
        for ((_, field), entries) in self.fields.iter().zip(entries) {
            let size = match field {
                Field::Message(message) => message.size,
                Field::Numbers(size) => *size,
                Field::Texts => size_of::<String>(),
            };
            *taken += list_bytes(entries, size) - entries * size;
        }
        Some(())
    }
}

static IN_A_VALUE: &[(u32, Field)] = &[(5, Field::Message(&ARRAY)), (6, Field::Message(&MAP))];
static VALUE: Message = part(IN_A_VALUE);
static LISTED_VALUE: Message = listed::<AnyValue>(IN_A_VALUE);
static ARRAY: Message = part(&[(1, Field::Message(&LISTED_VALUE))]);
static MAP: Message = part(&[(1, Field::Message(&KEY_VALUE))]);
static KEY_VALUE: Message = listed::<KeyValue>(&[(2, Field::Message(&VALUE))]);
static RESOURCE: Message = part(&[(1, Field::Message(&KEY_VALUE))]);
static SCOPE: Message = part(&[(3, Field::Message(&KEY_VALUE))]);

static LOGS: Message = part(&[(1, Field::Message(&RESOURCE_LOGS))]);
static RESOURCE_LOGS: Message = listed::<ResourceLogs>(&[
    (1, Field::Message(&RESOURCE)),
    (2, Field::Message(&SCOPE_LOGS)),
]);
static SCOPE_LOGS: Message =
    listed::<ScopeLogs>(&[(1, Field::Message(&SCOPE)), (2, Field::Message(&LOG))]);
static LOG: Message =
    listed::<OtlpLogRecord>(&[(5, Field::Message(&VALUE)), (6, Field::Message(&KEY_VALUE))]);

static TRACES: Message = part(&[(1, Field::Message(&RESOURCE_SPANS))]);
static RESOURCE_SPANS: Message = listed::<ResourceSpans>(&[
    (1, Field::Message(&RESOURCE)),
    (2, Field::Message(&SCOPE_SPANS)),
]);
static SCOPE_SPANS: Message =
    listed::<ScopeSpans>(&[(1, Field::Message(&SCOPE)), (2, Field::Message(&SPAN))]);
static SPAN: Message = listed::<OtlpSpan>(&[
    (9, Field::Message(&KEY_VALUE)),
    (11, Field::Message(&SPAN_EVENT)),
    (13, Field::Message(&SPAN_LINK)),
]);
static SPAN_EVENT: Message = listed::<OtlpSpanEvent>(&[(3, Field::Message(&KEY_VALUE))]);
static SPAN_LINK: Message = listed::<OtlpSpanLink>(&[(4, Field::Message(&KEY_VALUE))]);

static METRICS: Message = part(&[(1, Field::Message(&RESOURCE_METRICS))]);
static RESOURCE_METRICS: Message = listed::<ResourceMetrics>(&[
    (1, Field::Message(&RESOURCE)),
    (2, Field::Message(&SCOPE_METRICS)),
]);
static SCOPE_METRICS: Message =
    listed::<ScopeMetrics>(&[(1, Field::Message(&SCOPE)), (2, Field::Message(&METRIC))]);
static METRIC: Message = listed::<OtlpMetric>(&[
    (5, Field::Message(&NUMBERS)),
    (7, Field::Message(&NUMBERS)),
    (9, Field::Message(&HISTOGRAM)),
    (10, Field::Message(&EXPONENTIAL_HISTOGRAM)),
    (11, Field::Message(&SUMMARY)),
]);
static NUMBERS: Message = part(&[(1, Field::Message(&NUMBER_POINT))]);
static NUMBER_POINT: Message = listed::<NumberDataPoint>(&[
    (5, Field::Message(&EXEMPLAR)),
    (7, Field::Message(&KEY_VALUE)),
]);
static EXEMPLAR: Message = listed::<OtlpExemplar>(&[(7, Field::Message(&KEY_VALUE))]);
static HISTOGRAM: Message = part(&[(1, Field::Message(&HISTOGRAM_POINT))]);
static HISTOGRAM_POINT: Message = listed::<HistogramDataPoint>(&[
    (8, Field::Message(&EXEMPLAR)),
    (9, Field::Message(&KEY_VALUE)),
]);
static EXPONENTIAL_HISTOGRAM: Message = part(&[(1, Field::Message(&EXPONENTIAL_POINT))]);
static EXPONENTIAL_POINT: Message = listed::<ExponentialHistogramDataPoint>(&[
    (1, Field::Message(&KEY_VALUE)),
    (8, Field::Message(&BUCKETS)),
    (9, Field::Message(&BUCKETS)),
    (11, Field::Message(&EXEMPLAR)),
]);
static BUCKETS: Message = part(&[(2, Field::Numbers(size_of::<u64>()))]);
static SUMMARY: Message = part(&[(1, Field::Message(&SUMMARY_POINT))]);
static SUMMARY_POINT: Message = listed::<SummaryDataPoint>(&[
    (6, Field::Message(&QUANTILE)),
    (7, Field::Message(&KEY_VALUE)),
]);
static QUANTILE: Message = listed::<QuantileValue>(&[]);

static PROFILES: Message = part(&[
    (1, Field::Message(&RESOURCE_PROFILES)),
    (2, Field::Message(&DICTIONARY)),
]);
static RESOURCE_PROFILES: Message = listed::<ResourceProfiles>(&[
    (1, Field::Message(&RESOURCE)),
    (2, Field::Message(&SCOPE_PROFILES)),
]);
static SCOPE_PROFILES: Message =
    listed::<ScopeProfiles>(&[(1, Field::Message(&SCOPE)), (2, Field::Message(&PROFILE))]);
static PROFILE: Message = listed::<OtlpProfile>(&[
    (2, Field::Message(&SAMPLE)),
    (11, Field::Numbers(size_of::<i32>())),
]);
static SAMPLE: Message = listed::<OtlpProfileSample>(&[
    (2, Field::Numbers(size_of::<i32>())),
    (4, Field::Numbers(size_of::<i64>())),
]);
static DICTIONARY: Message = part(&[
    (1, Field::Message(&MAPPING)),
    (2, Field::Message(&LOCATION)),
    (3, Field::Message(&FUNCTION)),
    (4, Field::Message(&LINK)),
    (5, Field::Texts),
    (6, Field::Message(&ATTRIBUTE)),
    (7, Field::Message(&STACK)),
]);
static MAPPING: Message = listed::<ProfileMapping>(&[(5, Field::Numbers(size_of::<i32>()))]);
static LOCATION: Message = listed::<ProfileLocation>(&[
    (3, Field::Message(&LINE)),
    (4, Field::Numbers(size_of::<i32>())),
]);
static LINE: Message = listed::<ProfileLine>(&[]);
static FUNCTION: Message = listed::<ProfileFunction>(&[]);
static LINK: Message = listed::<ProfileLink>(&[]);
static ATTRIBUTE: Message = listed::<ProfileKeyValueAndUnit>(&[(2, Field::Message(&VALUE))]);
static STACK: Message = listed::<ProfileStack>(&[(1, Field::Numbers(size_of::<i32>()))]);

#[cfg(test)]
mod tests {
    use super::*;
    use std::any::type_name;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    /// A list of OTLP: the numbers of the fields that lead to it, how one of its entries is
    /// written by `Debug`, and what it takes.
    type List = (&'static [u32], &'static str, usize);

    const ENTRIES: usize = 100;

    fn of<T>(fields: &'static [u32]) -> List {
        let name = type_name::<T>();
        let name = match name.rsplit("::").next() {
            Some("AnyValue") => "Empty",
            Some("String") => "\"\"",
            Some(name) => name,
            None => name,
        };
        (fields, name, size_of::<T>())
    }

    fn lists() -> [(BudgetSignal, Vec<List>); 4] {
        [
            (
                BudgetSignal::Logs,
                vec![
                    of::<ResourceLogs>(&[1]),
                    of::<KeyValue>(&[1, 1, 1]),
                    of::<ScopeLogs>(&[1, 2]),
                    of::<KeyValue>(&[1, 2, 1, 3]),
                    of::<OtlpLogRecord>(&[1, 2, 2]),
                    of::<KeyValue>(&[1, 2, 2, 6]),
                    of::<AnyValue>(&[1, 2, 2, 5, 5, 1]),
                    of::<KeyValue>(&[1, 2, 2, 5, 6, 1]),
                    of::<AnyValue>(&[1, 2, 2, 6, 2, 5, 1]),
                ],
            ),
            (
                BudgetSignal::Traces,
                vec![
                    of::<ResourceSpans>(&[1]),
                    of::<KeyValue>(&[1, 1, 1]),
                    of::<ScopeSpans>(&[1, 2]),
                    of::<KeyValue>(&[1, 2, 1, 3]),
                    of::<OtlpSpan>(&[1, 2, 2]),
                    of::<KeyValue>(&[1, 2, 2, 9]),
                    of::<OtlpSpanEvent>(&[1, 2, 2, 11]),
                    of::<KeyValue>(&[1, 2, 2, 11, 3]),
                    of::<OtlpSpanLink>(&[1, 2, 2, 13]),
                    of::<KeyValue>(&[1, 2, 2, 13, 4]),
                ],
            ),
            (
                BudgetSignal::Metrics,
                vec![
                    of::<ResourceMetrics>(&[1]),
                    of::<KeyValue>(&[1, 1, 1]),
                    of::<ScopeMetrics>(&[1, 2]),
                    of::<KeyValue>(&[1, 2, 1, 3]),
                    of::<OtlpMetric>(&[1, 2, 2]),
                    of::<NumberDataPoint>(&[1, 2, 2, 5, 1]),
                    of::<OtlpExemplar>(&[1, 2, 2, 5, 1, 5]),
                    of::<KeyValue>(&[1, 2, 2, 5, 1, 5, 7]),
                    of::<KeyValue>(&[1, 2, 2, 5, 1, 7]),
                    of::<NumberDataPoint>(&[1, 2, 2, 7, 1]),
                    of::<HistogramDataPoint>(&[1, 2, 2, 9, 1]),
                    of::<OtlpExemplar>(&[1, 2, 2, 9, 1, 8]),
                    of::<KeyValue>(&[1, 2, 2, 9, 1, 9]),
                    of::<ExponentialHistogramDataPoint>(&[1, 2, 2, 10, 1]),
                    of::<KeyValue>(&[1, 2, 2, 10, 1, 1]),
                    of::<OtlpExemplar>(&[1, 2, 2, 10, 1, 11]),
                    of::<SummaryDataPoint>(&[1, 2, 2, 11, 1]),
                    of::<QuantileValue>(&[1, 2, 2, 11, 1, 6]),
                    of::<KeyValue>(&[1, 2, 2, 11, 1, 7]),
                ],
            ),
            (
                BudgetSignal::Profiles,
                vec![
                    of::<ResourceProfiles>(&[1]),
                    of::<KeyValue>(&[1, 1, 1]),
                    of::<ScopeProfiles>(&[1, 2]),
                    of::<KeyValue>(&[1, 2, 1, 3]),
                    of::<OtlpProfile>(&[1, 2, 2]),
                    of::<OtlpProfileSample>(&[1, 2, 2, 2]),
                    of::<ProfileMapping>(&[2, 1]),
                    of::<ProfileLocation>(&[2, 2]),
                    of::<ProfileLine>(&[2, 2, 3]),
                    of::<ProfileFunction>(&[2, 3]),
                    of::<ProfileLink>(&[2, 4]),
                    of::<String>(&[2, 5]),
                    of::<ProfileKeyValueAndUnit>(&[2, 6]),
                    of::<AnyValue>(&[2, 6, 2, 5, 1]),
                    of::<ProfileStack>(&[2, 7]),
                ],
            ),
        ]
    }

    /// `entries` empty entries of the list that `fields` lead to.
    fn empty(fields: &[u32], entries: usize) -> Vec<u8> {
        let message = |number: u32, body: &[u8]| {
            let mut writer = ProtoWriter::new();
            writer.write_bytes(number, body);
            writer.into_bytes()
        };
        let mut fields = fields.iter().rev();
        let list = fields
            .next()
            .map_or_else(Vec::new, |number| message(*number, &[]).repeat(entries));
        fields.fold(list, |body, number| message(*number, &body))
    }

    fn decoded(signal: BudgetSignal, body: &[u8]) -> Result<String, CodecError> {
        Ok(match signal {
            BudgetSignal::Logs => format!("{:?}", decode_logs_protobuf(body)?),
            BudgetSignal::Traces => format!("{:?}", decode_traces_protobuf(body)?),
            BudgetSignal::Metrics => format!("{:?}", decode_metrics_protobuf(body)?),
            BudgetSignal::Profiles => format!("{:?}", decode_profiles_protobuf(body)?),
            BudgetSignal::SecurityEvents => String::new(),
        })
    }

    /// The decoder is asked how many entries it made, so that the numbers of the fields here are
    /// the ones that it reads.
    #[test]
    fn every_list_that_the_decoders_read_is_counted() -> TestResult {
        for (signal, lists) in lists() {
            for (fields, name, size) in lists {
                let body = empty(fields, ENTRIES);
                let read = decoded(signal, &body)?;
                let entries = match name {
                    "Empty" | "\"\"" => read.matches(name).count(),
                    _ => read.matches(&format!("{name} {{")).count(),
                };
                assert_eq!(
                    entries, ENTRIES,
                    "{signal:?} {fields:?} {name}: {read:.400}"
                );
                let taken = decoded_bytes(signal, true, &body)?;
                let least = ENTRIES * size;
                assert!(
                    taken >= least && taken < 2 * least + 16_384,
                    "{signal:?} {fields:?} {name}: {taken} of {least}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn numbers_are_counted_packed_and_one_by_one() -> TestResult {
        let packed = {
            let mut writer = ProtoWriter::new();
            writer.write_bytes(1, &[7; ENTRIES]);
            writer.into_bytes()
        };
        let one_by_one = [0x08, 7].repeat(ENTRIES);
        for indices in [packed, one_by_one] {
            let mut body = ProtoWriter::new();
            body.write_bytes(7, &indices);
            let mut request = ProtoWriter::new();
            request.write_bytes(2, &body.into_bytes());
            let request = request.into_bytes();
            let read = decode_profiles_protobuf(&request)?;
            let stack = read.dictionary.stack_table.first().ok_or("no stack")?;
            assert_eq!(stack.location_indices, vec![7; ENTRIES]);
            let taken = decoded_bytes(BudgetSignal::Profiles, true, &request)?;
            assert!(taken >= ENTRIES * size_of::<i32>(), "{taken}");
        }
        Ok(())
    }

    /// Requests as large as any are taken when their records are real ones.
    #[test]
    fn a_request_of_real_records_may_be_as_large_as_any() -> TestResult {
        const LARGEST_BODY: usize = 64 * 1024 * 1024;
        let attribute = |name: &str, value: &str| {
            format!(r#"{{"key":"{name}","value":{{"stringValue":"{value}"}}}}"#)
        };
        let attributes = [
            attribute("http.request.method", "GET"),
            attribute("url.full", "https://shop.example.com/api/v1/orders?page=2"),
            attribute("server.address", "shop.example.com"),
            attribute("user_agent.original", "Mozilla/5.0 (X11; Linux x86_64)"),
            attribute("network.protocol.version", "1.1"),
        ]
        .join(",");
        let span = format!(
            r#"{{"traceId":"5b8efff798038103d269b633813fc60c","spanId":"eee19b7ec3c1b174","parentSpanId":"eee19b7ec3c1b173","name":"GET /api/v1/orders","kind":2,"startTimeUnixNano":"1766500000123000000","endTimeUnixNano":"1766500000456000000","attributes":[{attributes}],"status":{{"code":1}}}}"#
        );
        let spans = vec![span; 200].join(",");
        let json = format!(
            r#"{{"resourceSpans":[{{"resource":{{"attributes":[{attributes}]}},"scopeSpans":[{{"scope":{{"name":"http"}},"spans":[{spans}]}}]}}]}}"#
        );
        let protobuf = encode_traces_protobuf(&decode_traces_json(json.as_bytes())?);
        for (is_protobuf, body) in [(true, protobuf), (false, json.into_bytes())] {
            let taken = decoded_bytes(BudgetSignal::Traces, is_protobuf, &body)?;
            let of_the_largest = taken as f64 * LARGEST_BODY as f64 / body.len() as f64;
            assert!(
                of_the_largest < MAX_DECODED_BYTES as f64,
                "protobuf {is_protobuf}: {taken} of {}",
                body.len()
            );
        }
        Ok(())
    }

    #[test]
    fn a_text_is_counted_for_what_it_is_read_as() -> TestResult {
        // The body of a log: in Latin-1, and the same letters in UTF-8.
        for text in [
            [0xe9_u8; 3_000].as_slice(),
            "\u{fffd}".repeat(3_000).as_bytes(),
        ] {
            let mut message = text.to_vec();
            for number in [1, 5, 2, 2, 1] {
                let mut writer = ProtoWriter::new();
                writer.write_bytes(number, &message);
                message = writer.into_bytes();
            }
            let read = decode_logs_protobuf(&message)?;
            let log = &read.resource_logs[0].scope_logs[0].log_records[0];
            let body = AnyValue::String("\u{fffd}".repeat(3_000));
            assert_eq!(log.body.as_ref(), Some(&body));
            let taken = decoded_bytes(BudgetSignal::Logs, true, &message)?;
            assert!((9_000..16_000).contains(&taken), "{taken}");
        }
        Ok(())
    }

    #[test]
    fn what_the_decoder_refuses_is_counted_no_further() -> TestResult {
        let mut broken = empty(&[1, 2, 2], ENTRIES);
        broken.extend_from_slice(&[0x0a, 0xff, 0xff, 0x03]);
        assert!(decode_traces_protobuf(&broken).is_err());
        let taken = decoded_bytes(BudgetSignal::Traces, true, &broken)?;
        assert!(taken < 300 * size_of::<OtlpSpan>(), "{taken}");
        assert!(decoded_bytes(BudgetSignal::Traces, false, b"{\"resourceSpans\":[").is_err());
        Ok(())
    }
}
