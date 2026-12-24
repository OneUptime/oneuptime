//! The normalizers' shared helpers (`NormalizerHelpers.ts`), and the cloud resource ID rules
//! they compare observables by (`SecurityConnectionMatch.ts`, `SecurityRecordReading.ts`).

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

use super::js::{date_from_millis, js_date_parse, js_len, js_lower, js_string_to_number, js_trim};
use super::json::{js_to_string, stringify, write_string, JsObject, JsValue};
use crate::normalized_event::StoredTimeRange;

/// The longest name whose fields are listed one by one: each of them has a copy of it.
const LONGEST_NAME: usize = 512;

/// `flattenPayload(payload, maxDepth)`: dot-notation keys with text values. Arrays of
/// scalars become one comma-joined text, arrays of objects recurse with the index in the key;
/// an object past `max_depth`, or under a name longer than [`LONGEST_NAME`], is kept as its JSON
/// text.
pub fn flatten_payload(payload: &JsObject, max_depth: usize) -> JsObject {
    let mut result = JsObject::new();

    for (key, child) in payload.iter() {
        visit(child, &key, 1, max_depth, &mut result);
    }

    result
}

fn visit(value: &JsValue, prefix: &str, depth: usize, max_depth: usize, result: &mut JsObject) {
    match value {
        JsValue::Null => {}
        JsValue::Array(items) => {
            if items.iter().all(|item| !item.is_object_like()) {
                if !items.is_empty() {
                    let joined = items.iter().map(js_to_string).collect::<Vec<_>>().join(",");
                    result.insert(prefix.to_owned(), JsValue::String(joined));
                }

                return;
            }
            if prefix.len() > LONGEST_NAME {
                result.insert(prefix.to_owned(), JsValue::String(stringify(value)));
                return;
            }

            for (index, item) in items.iter().enumerate() {
                visit(
                    item,
                    &format!("{prefix}.{index}"),
                    depth + 1,
                    max_depth,
                    result,
                );
            }
        }
        JsValue::Object(object) => {
            if depth >= max_depth || prefix.len() > LONGEST_NAME {
                result.insert(prefix.to_owned(), JsValue::String(stringify(value)));
                return;
            }

            for (key, child) in object.iter() {
                let path = if prefix.is_empty() {
                    key
                } else {
                    format!("{prefix}.{key}")
                };

                visit(child, &path, depth + 1, max_depth, result);
            }
        }
        scalar => result.insert(prefix.to_owned(), JsValue::String(js_to_string(scalar))),
    }
}

/// `readValue(payload, path)`: the value at a dot path, the first element of an array on the way.
pub fn read_value<'a>(payload: &'a JsObject, path: &str) -> Option<&'a JsValue> {
    let mut parts = path.split('.');
    let first = parts.next()?;
    let mut current: &JsValue = payload.get(first)?;

    for part in parts {
        if let JsValue::Array(items) = current {
            current = items.first()?;
        }

        match current {
            JsValue::Object(object) => current = object.get(part)?,
            _ => return None,
        }
    }

    match current {
        JsValue::Null => None,
        value => Some(value),
    }
}

/// `readValue` on any value: a value that is no object has no fields.
pub fn read_value_of<'a>(value: &'a JsValue, path: &str) -> Option<&'a JsValue> {
    match value {
        JsValue::Object(object) => read_value(object, path),
        JsValue::Array(items) => match items.first() {
            Some(JsValue::Object(object)) => read_value(object, path),
            _ => None,
        },
        _ => None,
    }
}

/// `readString(payload, path)`: a scalar as text, the first scalar of an array; empty otherwise.
pub fn read_string(payload: &JsObject, path: &str) -> String {
    value_as_string(read_value(payload, path))
}

/// What `readString` makes of a value it read.
pub fn value_as_string(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Null) | Some(JsValue::Object(_)) => String::new(),
        Some(JsValue::Array(items)) => items
            .iter()
            .find(|item| !matches!(item, JsValue::Null) && !item.is_object_like())
            .map(js_to_string)
            .unwrap_or_default(),
        Some(scalar) => js_to_string(scalar),
    }
}

/// `readNumber(payload, path)`: a finite number, or a text that is one.
pub fn read_number(payload: &JsObject, path: &str) -> Option<f64> {
    value_as_number(read_value(payload, path))
}

/// What `readNumber` makes of a value it read.
pub fn value_as_number(value: Option<&JsValue>) -> Option<f64> {
    match value {
        Some(JsValue::Number(number)) if number.is_finite() => Some(*number),
        Some(JsValue::String(text)) if !js_trim(text).is_empty() => {
            let parsed = js_string_to_number(text);

            parsed.is_finite().then_some(parsed)
        }
        _ => None,
    }
}

/// `readStringArray(payload, path)`.
pub fn read_string_array(payload: &JsObject, path: &str) -> Vec<String> {
    match read_value(payload, path) {
        None | Some(JsValue::Null) | Some(JsValue::Object(_)) => Vec::new(),
        Some(JsValue::Array(items)) => items
            .iter()
            .filter(|item| !matches!(item, JsValue::Null) && !item.is_object_like())
            .map(js_to_string)
            .collect(),
        Some(scalar) => vec![js_to_string(scalar)],
    }
}

/// `parseEventTime(value)`: RFC 3339 texts and epoch seconds, millis, micros or nanos.
pub fn parse_event_time(value: Option<&JsValue>) -> Option<DateTime<Utc>> {
    match value? {
        JsValue::String(text) if !js_trim(text).is_empty() => {
            let numeric = js_string_to_number(text);

            if numeric.is_finite() {
                parse_event_time(Some(&JsValue::Number(numeric)))
            } else {
                js_date_parse(text)
            }
        }
        JsValue::Number(number) if number.is_finite() && *number > 0.0 => {
            let value = *number;
            let millis = if value >= 1e17 {
                value / 1e6
            } else if value >= 1e14 {
                value / 1e3
            } else if value < 1e11 {
                value * 1000.0
            } else {
                value
            };

            date_from_millis(millis.trunc())
        }
        _ => None,
    }
}

/// One process as a source describes it (`ProcessReading`); empty for what it does not say.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessReading {
    /// The file name.
    pub name: String,
    /// The full path of its executable.
    pub path: String,
    /// Its command line.
    pub command_line: String,
}

/// The six process fields of an event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessFields {
    /// `processName`.
    pub process_name: String,
    /// `processPath`.
    pub process_path: String,
    /// `processCommandLine`.
    pub process_command_line: String,
    /// `parentProcessName`.
    pub parent_process_name: String,
    /// `parentProcessPath`.
    pub parent_process_path: String,
    /// `parentProcessCommandLine`.
    pub parent_process_command_line: String,
}

fn is_path_separator(byte: u8) -> bool {
    byte == b'/' || byte == b'\\'
}

/// `fileNameOfPath`: the last segment of a path, on either separator.
pub fn file_name_of_path(path: &str) -> String {
    let trimmed = js_trim(path);
    let bytes = trimmed.as_bytes();
    let mut end = bytes.len();

    while end > 0 && is_path_separator(bytes[end - 1]) {
        end -= 1;
    }

    let mut start = end;

    while start > 0 && !is_path_separator(bytes[start - 1]) {
        start -= 1;
    }

    trimmed.get(start..end).unwrap_or("").to_owned()
}

/// `buildProcessFields`: a path without a name gives the path's file name.
pub fn build_process_fields(
    process: Option<&ProcessReading>,
    parent: Option<&ProcessReading>,
) -> ProcessFields {
    let empty = ProcessReading::default();
    let process = process.unwrap_or(&empty);
    let parent = parent.unwrap_or(&empty);
    let process_path = js_trim(&process.path).to_owned();
    let parent_process_path = js_trim(&parent.path).to_owned();
    let process_name = js_trim(&process.name);
    let parent_process_name = js_trim(&parent.name);

    ProcessFields {
        process_name: if process_name.is_empty() {
            file_name_of_path(&process_path)
        } else {
            process_name.to_owned()
        },
        process_command_line: js_trim(&process.command_line).to_owned(),
        parent_process_name: if parent_process_name.is_empty() {
            file_name_of_path(&parent_process_path)
        } else {
            parent_process_name.to_owned()
        },
        parent_process_command_line: js_trim(&parent.command_line).to_owned(),
        process_path,
        parent_process_path,
    }
}

/// A cloud resource's ID is at most this long.
pub const MAX_RESOURCE_ID_LENGTH: usize = 2048;

const AZURE_RESOURCE_ID_PREFIX: &str = "/subscriptions/";

/// `isCloudResourceIdLike`: an ARN, an Azure resource ID or a Google Cloud full resource name.
pub fn is_cloud_resource_id_like(value: &str) -> bool {
    let text = js_trim(value);
    let length = js_len(text);

    if !(8..=MAX_RESOURCE_ID_LENGTH).contains(&length) {
        return false;
    }

    if text.chars().any(|c| (c as u32) <= 32 || c as u32 == 127) {
        return false;
    }

    let folded = js_lower(text);

    if folded.starts_with("arn:") {
        let colons = folded.bytes().filter(|byte| *byte == b':').count();

        return colons >= 5 && !folded.ends_with(':');
    }

    if folded.starts_with(AZURE_RESOURCE_ID_PREFIX) {
        return folded.len() > AZURE_RESOURCE_ID_PREFIX.len();
    }

    if folded.starts_with("//") {
        if let Some(service) = folded.find(".googleapis.com/") {
            return service > 2 && service + ".googleapis.com/".len() < folded.len();
        }
    }

    false
}

/// `getAzureResourceIdKey`: an Azure resource ID trimmed, without a trailing slash and in lower
/// case; `None` for anything that is none.
pub fn get_azure_resource_id_key(value: &str) -> Option<String> {
    let text = js_trim(value);
    let prefix = text.get(..AZURE_RESOURCE_ID_PREFIX.len())?;

    if js_lower(prefix) != AZURE_RESOURCE_ID_PREFIX {
        return None;
    }

    let mut end = text.len();

    while end > AZURE_RESOURCE_ID_PREFIX.len() && text.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }

    let key = js_lower(&text[..end]);

    is_cloud_resource_id_like(&key).then_some(key)
}

/// `getResourceIdMatchKey`: an Azure resource ID by its key, anything else trimmed.
pub fn get_resource_id_match_key(value: &str) -> String {
    get_azure_resource_id_key(value).unwrap_or_else(|| js_trim(value).to_owned())
}

/// `foldResourceIdObservables`: the observables with each Azure resource ID once, by its key.
pub fn fold_resource_id_observables<S: AsRef<str>>(observables: &[S]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut keys: HashSet<String> = HashSet::new();

    for observable in observables {
        let observable = observable.as_ref();
        match get_azure_resource_id_key(observable) {
            None => kept.push(observable.to_owned()),
            Some(key) => {
                if keys.insert(key.clone()) {
                    kept.push(key);
                }
            }
        }
    }

    kept
}

/// The most cloud resources one event names among its observables.
pub const MAX_EVENT_RESOURCE_IDS: usize = 10;

/// `getResourceIdObservables`: trimmed, none longer than an ID, at most ten.
pub fn get_resource_id_observables(resource_ids: &[String]) -> Vec<String> {
    resource_ids
        .iter()
        .map(|id| js_trim(id).to_owned())
        .filter(|id| !id.is_empty() && js_len(id) <= MAX_RESOURCE_ID_LENGTH)
        .take(MAX_EVENT_RESOURCE_IDS)
        .collect()
}

/// `buildObservables`: each value once, compared without case, an Azure resource ID by its
/// key and any other cloud resource ID as written.
pub fn build_observables<S: AsRef<str>>(values: &[S]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut observables: Vec<String> = Vec::new();

    for value in values {
        let trimmed = js_trim(value.as_ref());

        if trimmed.is_empty() {
            continue;
        }

        let kept = get_azure_resource_id_key(trimmed).unwrap_or_else(|| trimmed.to_owned());
        let canonical = if is_cloud_resource_id_like(&kept) {
            format!("id:{kept}")
        } else {
            js_lower(&kept)
        };

        if seen.insert(canonical) {
            observables.push(kept);
        }
    }

    observables
}

/// `flattenPayload(payload)` as an event keeps it: its attributes, the whole payload flat.
pub fn payload_attributes(payload: &JsObject) -> Map<String, Value> {
    flatten_payload(payload, 10)
        .iter()
        .map(|(key, value)| (key, Value::String(js_to_string(value))))
        .collect()
}

/// `contentHashEventUid`: the id of a record its source gives none, the same each time the
/// same record is read.
pub fn content_hash_event_uid(payload: &JsObject) -> String {
    let flattened = flatten_payload(payload, 10);
    let mut entries: Vec<(String, &JsValue)> = flattened.iter().collect();
    // Keys in the order JavaScript's sort() puts them: by UTF-16 code units.
    entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    let mut canonical = String::from("{");

    for (index, (key, value)) in entries.iter().enumerate() {
        if index > 0 {
            canonical.push(',');
        }

        write_string(&mut canonical, key);
        canonical.push(':');
        write_string(&mut canonical, &js_to_string(value));
    }

    canonical.push('}');

    format!("sha256:{}", hex::encode(Sha256::digest(canonical)))
}

/// `sourceTimeOrNow`: an event's time and where a copy of its record stored before can have
/// its own. The record's own time - or now when its source gave none, and anywhere, as a copy
/// was stamped with when it was read; `moves` says the time is one the record's source moves
/// as the record changes (an `updatedAt` read for want of a `createdAt`).
pub fn source_time_or_now(
    time: Option<DateTime<Utc>>,
    moves: bool,
) -> (DateTime<Utc>, StoredTimeRange) {
    match time {
        None => (Utc::now(), StoredTimeRange::Anywhere),
        Some(time) if moves => (time, StoredTimeRange::Anywhere),
        Some(time) => (time, StoredTimeRange::Undefined),
    }
}

/// `prettifyUdmEventType`: `NETWORK_CONNECTION` as `Network Connection`.
pub fn prettify_event_type(event_type: &str) -> String {
    event_type
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut characters = part.chars();
            let first = characters.next().map(|c| c.to_uppercase().to_string());

            format!(
                "{}{}",
                first.unwrap_or_default(),
                js_lower(characters.as_str())
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `joinPath`: a folder and a file name as one path, with the folder's own separator; the
/// folder alone when it ends in the name already, nothing when either is missing.
pub fn join_path(folder: &str, name: &str) -> String {
    let folder = js_trim(folder);
    let name = js_trim(name);

    if folder.is_empty() || name.is_empty() {
        return String::new();
    }

    if js_lower(&file_name_of_path(folder)) == js_lower(name) {
        return folder.to_owned();
    }

    let separator = if folder.contains('\\') || folder.contains(':') {
        '\\'
    } else {
        '/'
    };

    if folder
        .as_bytes()
        .last()
        .copied()
        .is_some_and(is_path_separator)
    {
        format!("{folder}{name}")
    } else {
        format!("{folder}{separator}{name}")
    }
}

impl ProcessReading {
    /// `namesProcess`: whether the source said anything about a process at all.
    pub fn names_process(&self) -> bool {
        [&self.name, &self.path, &self.command_line]
            .iter()
            .any(|text| !js_trim(text).is_empty())
    }

    fn file_name(&self) -> String {
        let name = js_trim(&self.name);

        js_lower(&if name.is_empty() {
            file_name_of_path(&self.path)
        } else {
            name.to_owned()
        })
    }

    /// `mergeProcessReadings`: one process from two readings of it, this one's fields first. Two
    /// readings that name different processes are not mixed: this one stands alone.
    pub fn merged_with(&self, other: &ProcessReading) -> ProcessReading {
        let (first, second) = (self.file_name(), other.file_name());

        if !first.is_empty() && !second.is_empty() && first != second {
            return self.clone();
        }

        let either = |mine: &str, theirs: &str| {
            let mine = js_trim(mine);

            if mine.is_empty() { theirs } else { mine }.to_owned()
        };

        ProcessReading {
            name: either(&self.name, &other.name),
            path: either(&self.path, &other.path),
            command_line: either(&self.command_line, &other.command_line),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_parsers::json::parse;

    fn object(text: &str) -> JsObject {
        parse(text)
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default()
    }

    #[test]
    fn a_payload_is_flattened_as_node_flattens_it() {
        let flattened = flatten_payload(
            &object(
                r#"{"a":{"b":1,"c":[1,"x",true,null]},"d":[{"e":2},{"f":null}],"g":null,"h":[]}"#,
            ),
            10,
        );

        assert_eq!(
            flattened
                .iter()
                .map(|(k, v)| (k, js_to_string(v)))
                .collect::<Vec<_>>(),
            vec![
                ("a.b".to_owned(), "1".to_owned()),
                ("a.c".to_owned(), "1,x,true,null".to_owned()),
                ("d.0.e".to_owned(), "2".to_owned()),
            ]
        );
    }

    #[test]
    fn an_object_past_the_depth_is_kept_as_its_json() {
        let flattened = flatten_payload(&object(r#"{"a":{"b":{"c":1}}}"#), 2);

        assert_eq!(
            flattened.get("a.b").map(js_to_string).as_deref(),
            Some(r#"{"c":1}"#)
        );
    }

    /// Each field has a copy of the names above it.
    #[test]
    fn what_a_very_long_name_holds_is_kept_as_its_json() {
        for held in [r#"{"b":{"c":1},"d":2}"#, r#"[{"b":1},{"b":2}]"#] {
            let listed = |name: &str| {
                let record = object(&format!(r#"{{"{name}":{held}}}"#));
                flatten_payload(&record, 10)
                    .iter()
                    .map(|(key, value)| (key, js_to_string(value)))
                    .collect::<Vec<_>>()
            };
            assert_eq!(listed(&"a".repeat(LONGEST_NAME)).len(), 2);
            let name = "a".repeat(LONGEST_NAME + 1);
            assert_eq!(listed(&name), [(name, held.to_owned())]);
        }
    }

    #[test]
    fn values_are_read_by_path_through_arrays() {
        let record = object(r#"{"a":[{"b":"x"}],"n":"12","s":[null,{"x":1},"y"]}"#);

        assert_eq!(read_string(&record, "a.b"), "x");
        assert_eq!(read_number(&record, "n"), Some(12.0));
        assert_eq!(read_string(&record, "s"), "y");
        assert_eq!(read_string(&record, "missing.path"), "");
    }

    #[test]
    fn observables_are_kept_once_without_case() {
        assert_eq!(
            build_observables(&[
                "Alice",
                "alice",
                " ",
                "/SUBSCRIPTIONS/ABC/RG/",
                "/subscriptions/abc/rg"
            ]),
            vec!["Alice".to_owned(), "/subscriptions/abc/rg".to_owned()]
        );
        assert_eq!(
            build_observables(&["arn:aws:s3:::Orders", "arn:aws:s3:::orders"]),
            vec![
                "arn:aws:s3:::Orders".to_owned(),
                "arn:aws:s3:::orders".to_owned()
            ]
        );
    }

    /// Compared one by one, these would take longer than a test may.
    #[test]
    fn many_observables_are_read_in_a_time_in_line_with_their_number() {
        let of = |n: usize| {
            let group = format!("/subscriptions/{n}/resourcegroups/shop");
            [format!("Host-{n}"), format!("host-{n}"), group]
        };
        let values: Vec<String> = (0..150_000).flat_map(of).collect();
        let kept = build_observables(&values);
        assert_eq!(kept.len(), 300_000);
        assert!(fold_resource_id_observables(&values).len() == 450_000);
    }

    #[test]
    fn a_path_names_its_file() {
        assert_eq!(
            file_name_of_path("C:\\Windows\\System32\\cmd.exe"),
            "cmd.exe"
        );
        assert_eq!(file_name_of_path("/usr/bin/cat/"), "cat");
        assert_eq!(file_name_of_path(""), "");
    }

    #[test]
    fn a_record_without_an_id_gets_the_hash_of_what_it_says_whatever_its_order() {
        // JSON.stringify(flattened, Object.keys(flattened).sort()), hashed by Node.
        let canonical = r#"{"a.b":"1","c":"x,y"}"#;
        let hashed = format!("sha256:{}", hex::encode(Sha256::digest(canonical)));

        assert_eq!(
            content_hash_event_uid(&object(r#"{"c":["x","y"],"a":{"b":1}}"#)),
            hashed
        );
        assert_eq!(
            content_hash_event_uid(&object(r#"{"a":{"b":1},"c":["x","y"]}"#)),
            hashed
        );
        assert_ne!(content_hash_event_uid(&object(r#"{"a":{"b":2}}"#)), hashed);
    }

    #[test]
    fn a_time_the_source_gives_is_the_records_own_unless_it_moves() {
        let time = DateTime::from_timestamp_millis(1_790_000_000_000);

        assert_eq!(
            Some(source_time_or_now(time, false)),
            time.map(|time| (time, StoredTimeRange::Undefined))
        );
        assert_eq!(
            Some(source_time_or_now(time, true)),
            time.map(|time| (time, StoredTimeRange::Anywhere))
        );
        assert_eq!(source_time_or_now(None, false).1, StoredTimeRange::Anywhere);
    }

    #[test]
    fn an_event_type_is_written_as_words() {
        assert_eq!(
            prettify_event_type("NETWORK_CONNECTION"),
            "Network Connection"
        );
        assert_eq!(prettify_event_type("__update_PASSWORD_"), "Update Password");
        assert_eq!(prettify_event_type(""), "");
    }

    #[test]
    fn a_folder_and_a_name_are_one_path_with_the_folders_separator() {
        assert_eq!(join_path("C:\\Temp", "a.exe"), "C:\\Temp\\a.exe");
        assert_eq!(join_path("/usr/bin/", "cat"), "/usr/bin/cat");
        assert_eq!(join_path("/usr/bin/cat", "CAT"), "/usr/bin/cat");
        assert_eq!(join_path("", "cat"), "");
    }

    #[test]
    fn two_readings_of_one_process_are_one_and_two_processes_are_not_mixed() {
        let named = ProcessReading {
            name: "cmd.exe".to_owned(),
            ..ProcessReading::default()
        };
        let detailed = ProcessReading {
            path: "C:\\Windows\\CMD.EXE".to_owned(),
            command_line: "cmd /c whoami".to_owned(),
            ..ProcessReading::default()
        };

        assert_eq!(
            named.merged_with(&detailed),
            ProcessReading {
                name: "cmd.exe".to_owned(),
                ..detailed.clone()
            }
        );

        let other = ProcessReading {
            name: "explorer.exe".to_owned(),
            command_line: "explorer".to_owned(),
            ..ProcessReading::default()
        };

        assert_eq!(named.merged_with(&other), named);
        assert!(detailed.names_process());
        assert!(!ProcessReading::default().names_process());
    }
}
