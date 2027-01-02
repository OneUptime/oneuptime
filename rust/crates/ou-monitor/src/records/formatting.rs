use super::series_pass::About;
use super::series_rollup::SeriesRollup;
use super::*;
use crate::evidence_redaction::without_screenshots;

/// The words of a record a monitor opens.
pub(super) struct RecordWords {
    pub(super) title: String,
    pub(super) description: String,
    /// None when the template has none.
    pub(super) notes: Option<String>,
    pub(super) root_cause: String,
}

impl RecordWords {
    /// These, with all that is known of why the record opens. One that stands for many series has
    /// a reason of its own.
    pub(super) fn explained(
        self,
        about: &About<'_>,
        evidence: Option<&RecordEvidence<'_>>,
    ) -> Self {
        let whole = evidence.and_then(|evidence| evidence.root_cause.clone());
        match (about, whole) {
            (About::One(_), Some(root_cause)) => Self { root_cause, ..self },
            _ => self,
        }
    }
}

/// What the `texts` of a template can place in a record: the check, and the series or the
/// exceptions the record is about. The words that name the series come with it.
fn placeable(
    opening: &Opening<'_>,
    texts: &[&str],
    series: Option<&SeriesToOpen<'_>>,
) -> (Json, SeriesWords) {
    let labels = series.and_then(|series| series.labels);
    let context = series.and_then(|series| series.context);
    let monitor_type = &opening.monitor.monitor_type;
    let words = SeriesWords::new(monitor_type, opening.check, labels, context);
    let mut map = storage_map(opening.monitor, opening.check, texts);
    let exceptions = opening.resources.exceptions();
    if let (Json::Object(entries), false) = (&mut map, exceptions.is_empty()) {
        upsert_json_object_entry(entries, "exceptions".to_string(), Json::Array(exceptions));
    }
    if let Some(labels) = labels {
        inject_series_labels_into_storage_map(&mut map, labels);
    }
    if let Some(context) = context {
        inject_flat_map_into_storage_map(&mut map, context);
    }
    if let Json::Object(entries) = &mut map {
        for (key, text) in words.renderings() {
            upsert_json_object_entry(entries, key.to_string(), Json::String(text));
        }
    }
    (map, words)
}

/// `template` rendered for what the record is `about`, as much of it as there is `memory` for.
/// `None` when its title would be blank, which is logged: no record opens without a title.
pub(super) fn words_of_record(
    kind: RecordKind,
    opening: &Opening<'_>,
    template: &Map<String, Value>,
    about: &About<'_>,
    memory: &mut TextMemory,
) -> Option<RecordWords> {
    let text = |key: &str| {
        template
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let markdown = |key: &str, map: &Json, memory: &mut TextMemory| {
        memory.fill(|room| render_markdown_in(text(key), map, room))
    };
    let texts = ["title", "description", "remediationNotes"].map(text);
    let (map, series) = match about {
        About::One(series) => placeable(opening, &texts, Some(series)),
        // The record of many series reads as one of the whole monitor.
        About::Rest(_) | About::AllSilent(_) => placeable(opening, &texts, None),
    };
    let title = {
        let title_map = title_storage_map(&opening.monitor.monitor_type, &map);
        series.in_title(&memory.fill(|room| render_text_in(text("title"), &title_map, room)))
    };
    let title = kept_title(&title);
    memory.keep(&[&title]);
    if js_trim(&title).is_empty() {
        let (monitor_id, noun) = (opening.monitor_id, kind.noun());
        let criteria_name = opening.criteria_name();
        tracing::error!(
            "{monitor_id} - Cannot create {noun}: rendered {noun} title is blank for criteria \"{criteria_name}\". Skipping {noun} creation."
        );
        return None;
    }
    let description = series.in_description(&markdown("description", &map, memory));
    let has_notes = !text("remediationNotes").is_empty();
    let notes = has_notes.then(|| markdown("remediationNotes", &map, memory));
    drop(map);
    let rollup = match about {
        About::One(series) => {
            let root_cause = Some(series.root_cause).filter(|cause| !cause.is_empty());
            return Some(RecordWords {
                title,
                description,
                notes,
                root_cause: root_cause.unwrap_or(opening.root_cause).to_string(),
            });
        }
        About::Rest(series) => SeriesRollup {
            kind,
            series,
            are_all_silent: false,
        },
        About::AllSilent(series) => SeriesRollup {
            kind,
            series,
            are_all_silent: true,
        },
    };

    // What a template says of one series only is said of the first of them.
    let (of_the_first, _) = placeable(opening, &texts, rollup.series.first());
    let criteria_name = opening.criteria.get("name").and_then(Value::as_str);
    let names = [criteria_name, opening.monitor.name.as_deref()];
    let words = RecordWords {
        title: rollup.title(text("title"), &title, names),
        description: rollup.description(text("description"), &description, || {
            markdown("description", &of_the_first, memory)
        }),
        notes: notes.map(|notes| {
            rollup.notes(text("remediationNotes"), &notes, || {
                markdown("remediationNotes", &of_the_first, memory)
            })
        }),
        root_cause: rollup.root_cause(opening.root_cause),
    };
    let notes = words.notes.as_deref().unwrap_or_default();
    memory.keep(&[&words.title, &words.description, notes]);
    Some(words)
}

pub(super) fn upsert_json_object_entry(entries: &mut Vec<(String, Json)>, key: String, val: Json) {
    if let Some(existing) = entries.iter_mut().find(|(ek, _)| *ek == key) {
        existing.1 = val;
    } else {
        entries.push((key, val));
    }
}

/// The most parts a label's name is taken apart in: each is an object in an object, read and freed
/// a step of the stack deeper. A name of more is placed only as it is written.
const MAX_LABEL_NAME_PARTS: usize = 64;

/// Places `val` under a label's name taken apart at its dots, when it has some.
fn upsert_by_name_parts(entries: &mut Vec<(String, Json)>, name: &str, val: &Json) {
    let parts: Vec<&str> = name.split('.').filter(|part| !part.is_empty()).collect();
    if (2..=MAX_LABEL_NAME_PARTS).contains(&parts.len()) {
        upsert_nested_json_path(entries, &parts, val.clone());
    }
}

pub(super) fn upsert_nested_json_path(
    entries: &mut Vec<(String, Json)>,
    segments: &[&str],
    val: Json,
) {
    let Some((last, parents)) = segments.split_last() else {
        return;
    };
    let mut entries = entries;
    for parent in parents {
        let at = entries.iter().position(|(key, _)| key == parent);
        let at = at.unwrap_or_else(|| {
            entries.push(((*parent).to_string(), Json::Null));
            entries.len() - 1
        });
        let child = &mut entries[at].1;
        if !matches!(child, Json::Object(_)) {
            *child = Json::Object(Vec::new());
        }
        let Json::Object(child_entries) = child else {
            return;
        };
        entries = child_entries;
    }
    upsert_json_object_entry(entries, (*last).to_string(), val);
}

/// Injects per-series labels into a template storage map both flat AND nested
/// along `.` segments (so `{{resource.host.name}}`, `{{resource.k8s.pod.name}}`,
/// and `{{diskPath}}` all resolve cleanly), along with `seriesLabels`.
pub(super) fn inject_series_labels_into_storage_map(map: &mut Json, labels: &Map<String, Value>) {
    let Json::Object(entries) = map else {
        return;
    };
    if labels.is_empty() {
        return;
    }
    let mut keys: Vec<&String> = labels.keys().collect();
    keys.sort();

    let mut label_obj_entries = Vec::with_capacity(keys.len());
    for k in &keys {
        if let Some(v) = labels.get(*k) {
            let converted = Json::from(v);
            upsert_json_object_entry(entries, (*k).clone(), converted.clone());
            upsert_by_name_parts(entries, k, &converted);
            if let Some(stripped) = k.strip_prefix("resource.") {
                upsert_json_object_entry(entries, stripped.to_string(), converted.clone());
                upsert_by_name_parts(entries, stripped, &converted);
            }
            label_obj_entries.push(((*k).clone(), converted));
        }
    }
    upsert_json_object_entry(
        entries,
        "seriesLabels".to_string(),
        Json::Object(label_obj_entries),
    );
}

pub(super) fn inject_flat_map_into_storage_map(map: &mut Json, ctx: &Map<String, Value>) {
    let Json::Object(entries) = map else {
        return;
    };
    for (k, v) in ctx {
        upsert_json_object_entry(entries, k.clone(), Json::from(v));
    }
    if !ctx.is_empty() {
        let context = ctx.iter().map(|(k, v)| (k.clone(), Json::from(v)));
        let context = Json::Object(context.collect());
        upsert_json_object_entry(entries, "seriesContext".to_string(), context);
    }
}

pub(super) fn merge_owner_ids(mut existing: Vec<Value>, extra: &[Uuid]) -> Vec<Value> {
    let mut seen: HashSet<String> = existing
        .iter()
        .filter_map(id_text)
        .map(|id| id.to_lowercase())
        .collect();
    for id in extra {
        let lower = id.to_string().to_lowercase();
        if seen.insert(lower) {
            existing.push(json!({"_type": "ObjectID", "value": id.to_string()}));
        }
    }
    existing
}

/// The check in the log of a new record: without the screenshots of a Synthetic Monitor's runs,
/// each of which says that it had some.
pub(super) fn strip_screenshots_from_state_log(check: Value) -> Value {
    without_screenshots(&check).unwrap_or(check)
}

#[cfg(test)]
mod formatting_unit_tests {
    use super::*;
    use serde_json::json;

    /// A label's name is the key of an attribute, whose length nothing limits where it comes in.
    #[test]
    fn a_label_of_a_hundred_thousand_parts_is_placed() -> std::io::Result<()> {
        let is_placed = ou_testkit::on_a_server_thread(|| {
            let name = format!("a{}", ".b".repeat(100_000));
            let mut labels = Map::new();
            labels.insert(name.clone(), json!("web-1"));
            let mut map = Json::Object(Vec::new());
            inject_series_labels_into_storage_map(&mut map, &labels);
            matches!(&map, Json::Object(entries) if entries.iter().any(|(key, value)| {
                *key == name && matches!(value, Json::String(host) if host == "web-1")
            }))
        })?;
        assert!(is_placed);
        Ok(())
    }

    #[test]
    fn nested_json_injection_and_owner_merge_cover_all_branches() {
        let mut entries = vec![("a".to_string(), Json::String("scalar".to_string()))];
        upsert_nested_json_path(&mut entries, &[], Json::Null);
        upsert_nested_json_path(
            &mut entries,
            &["a", "b", "c"],
            Json::String("v".to_string()),
        );
        upsert_nested_json_path(&mut entries, &["x", "y"], Json::Number(7.0));
        assert!(entries.len() == 2);

        let mut non_obj = Json::Null;
        inject_series_labels_into_storage_map(&mut non_obj, &Map::new());
        inject_flat_map_into_storage_map(&mut non_obj, &Map::new());

        let mut map = Json::Object(Vec::new());
        inject_series_labels_into_storage_map(&mut map, &Map::new());
        let mut labels = Map::new();
        labels.insert("resource.host.name".to_string(), json!("web-1"));
        labels.insert("null_label".to_string(), Value::Null);
        labels.insert("count".to_string(), json!(3));
        inject_series_labels_into_storage_map(&mut map, &labels);
        let mut ctx = Map::new();
        ctx.insert("customKey".to_string(), json!("customVal"));
        inject_flat_map_into_storage_map(&mut map, &ctx);

        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        let merged = merge_owner_ids(
            vec![json!({"_type": "ObjectID", "value": u1.to_string()})],
            &[u1, u2],
        );
        assert_eq!(merged.len(), 2);

        let stripped = strip_screenshots_from_state_log(json!({
            "syntheticMonitorResponse": [{ "screenshots": { "home": "img" }, "ok": true }]
        }));
        assert_eq!(
            stripped,
            json!({ "syntheticMonitorResponse": [{ "areScreenshotsOmitted": true, "ok": true }] })
        );
    }
}
