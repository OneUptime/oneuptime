use super::series_pass::About;
use super::series_rollup::SeriesRollup;
use super::*;

/// The words of a record a monitor opens.
pub(super) struct RecordWords {
    pub(super) title: String,
    pub(super) description: String,
    /// None when the template has none.
    pub(super) notes: Option<String>,
    pub(super) root_cause: String,
}

/// What a template can place in a record: the check, and the series the record is about.
fn placeable(opening: &Opening<'_>, series: Option<&SeriesToOpen<'_>>) -> Json {
    let mut map = storage_map(opening.monitor, opening.check);
    let monitor_type = &opening.monitor.monitor_type;
    if let Some(labels) = series.and_then(|series| series.labels) {
        inject_series_labels_into_storage_map(&mut map, monitor_type, labels);
    }
    if let Some(context) = series.and_then(|series| series.context) {
        inject_flat_map_into_storage_map(&mut map, context);
    }
    map
}

/// `template` rendered for what the record is `about`. `None` when its title would be blank,
/// which is logged: no record opens without a title.
pub(super) fn words_of_record(
    kind: RecordKind,
    opening: &Opening<'_>,
    template: &Map<String, Value>,
    about: &About<'_>,
) -> Option<RecordWords> {
    let text = |key: &str| {
        template
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let markdown = |key: &str, map: &Json| render_markdown(Some(text(key)), map).text;
    let map = match about {
        About::One(series) => placeable(opening, Some(series)),
        // The record of many series reads as one of the whole monitor.
        About::Rest(_) | About::AllSilent(_) => placeable(opening, None),
    };
    let title_map = title_storage_map(&opening.monitor.monitor_type, &map);
    let title = render_title(text("title"), &title_map).text;
    if js_trim(&title).is_empty() {
        let (monitor_id, noun) = (opening.monitor_id, kind.noun());
        let criteria_name = opening.criteria_name();
        tracing::error!(
            "{monitor_id} - Cannot create {noun}: rendered {noun} title is blank for criteria \"{criteria_name}\". Skipping {noun} creation."
        );
        return None;
    }
    let description = markdown("description", &map);
    let has_notes = !text("remediationNotes").is_empty();
    let notes = has_notes.then(|| markdown("remediationNotes", &map));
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
    let of_the_first = placeable(opening, rollup.series.first());
    let criteria_name = opening.criteria.get("name").and_then(Value::as_str);
    let names = [criteria_name, opening.monitor.name.as_deref()];
    Some(RecordWords {
        title: rollup.title(text("title"), &title, names),
        description: rollup.description(text("description"), &description, || {
            markdown("description", &of_the_first)
        }),
        notes: notes.map(|notes| {
            rollup.notes(text("remediationNotes"), &notes, || {
                markdown("remediationNotes", &of_the_first)
            })
        }),
        root_cause: rollup.root_cause(opening.root_cause),
    })
}

pub(super) fn upsert_json_object_entry(entries: &mut Vec<(String, Json)>, key: String, val: Json) {
    if let Some(existing) = entries.iter_mut().find(|(ek, _)| *ek == key) {
        existing.1 = val;
    } else {
        entries.push((key, val));
    }
}

pub(super) fn upsert_nested_json_path(
    entries: &mut Vec<(String, Json)>,
    segments: &[&str],
    val: Json,
) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        upsert_json_object_entry(entries, (*first).to_string(), val);
        return;
    }
    if let Some((_, existing)) = entries.iter_mut().find(|(ek, _)| ek == first) {
        if let Json::Object(child_entries) = existing {
            upsert_nested_json_path(child_entries, rest, val);
            return;
        }
        let mut child_entries = Vec::new();
        upsert_nested_json_path(&mut child_entries, rest, val);
        *existing = Json::Object(child_entries);
    } else {
        let mut child_entries = Vec::new();
        upsert_nested_json_path(&mut child_entries, rest, val);
        entries.push(((*first).to_string(), Json::Object(child_entries)));
    }
}

/// Injects per-series labels into a template storage map both flat AND nested
/// along `.` segments (so `{{resource.host.name}}`, `{{resource.k8s.pod.name}}`,
/// and `{{diskPath}}` all resolve cleanly), along with `seriesLabels`,
/// `seriesResourceSummary`, `seriesResourceSuffix`, and `seriesResourceBlock`.
pub(super) fn inject_series_labels_into_storage_map(
    map: &mut Json,
    monitor_type: &str,
    labels: &Map<String, Value>,
) {
    let Json::Object(entries) = map else {
        return;
    };
    if labels.is_empty() {
        return;
    }
    let mut keys: Vec<&String> = labels.keys().collect();
    keys.sort();

    let mut summary_parts = Vec::with_capacity(keys.len());
    let mut block_lines = Vec::with_capacity(keys.len());
    let mut label_obj_entries = Vec::with_capacity(keys.len());

    for k in &keys {
        if let Some(v) = labels.get(*k) {
            let converted = Json::from(v);
            upsert_json_object_entry(entries, (*k).clone(), converted.clone());
            if k.contains('.') {
                let segs: Vec<&str> = k.split('.').filter(|s| !s.is_empty()).collect();
                if segs.len() > 1 {
                    upsert_nested_json_path(entries, &segs, converted.clone());
                }
            }
            if let Some(stripped) = k.strip_prefix("resource.") {
                upsert_json_object_entry(entries, stripped.to_string(), converted.clone());
                if stripped.contains('.') {
                    let segs: Vec<&str> = stripped.split('.').filter(|s| !s.is_empty()).collect();
                    if segs.len() > 1 {
                        upsert_nested_json_path(entries, &segs, converted.clone());
                    }
                }
            }
            label_obj_entries.push(((*k).clone(), converted));
            let val_text = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            let display_k = k.strip_prefix("resource.").unwrap_or(k.as_str());
            summary_parts.push(format!("{display_k}={val_text}"));
            block_lines.push(format!("- **{display_k}**: `{val_text}`"));
        }
    }

    let summary = summary_parts.join(", ");
    let suffix = format!(" ({summary})");
    let block = block_lines.join("\n");

    upsert_json_object_entry(
        entries,
        "seriesLabels".to_string(),
        Json::Object(label_obj_entries),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceSummary".to_string(),
        Json::String(summary),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceSuffix".to_string(),
        Json::String(suffix),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceBlock".to_string(),
        Json::String(block),
    );
    let debug_commands = build_series_debug_commands(monitor_type, labels);
    upsert_json_object_entry(
        entries,
        "seriesDebugCommands".to_string(),
        Json::String(debug_commands.clone()),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceDebugCommands".to_string(),
        Json::String(debug_commands),
    );
}

pub(super) fn inject_flat_map_into_storage_map(map: &mut Json, ctx: &Map<String, Value>) {
    let Json::Object(entries) = map else {
        return;
    };
    for (k, v) in ctx {
        upsert_json_object_entry(entries, k.clone(), Json::from(v));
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

/// Removes synthetic screenshots from `createdStateLog` / `stateChangeLog`
/// (`StateChangeLogScreenshots`), keeping the stored row small and matching Node.
pub(super) fn strip_screenshots_from_state_log(mut value: Value) -> Value {
    if let Some(synth) = value
        .as_object_mut()
        .and_then(|obj| obj.get_mut("syntheticMonitorResponse"))
        .and_then(Value::as_array_mut)
    {
        for item in synth {
            if let Some(item_obj) = item.as_object_mut() {
                item_obj.remove("screenshots");
            }
        }
    }
    value
}

/// Computes the canonical `email:<sha256>` fingerprint for an RFC 5322 `Message-ID`.
pub fn email_message_fingerprint(raw_message_id: &str) -> Option<String> {
    let cleaned = raw_message_id
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(cleaned.as_bytes());
    let digest = HEXLOWER.encode(&hasher.finalize());
    Some(format!("email:{digest}"))
}

/// Extracts `(self_message_fingerprint, ancestor_thread_fingerprints)` from
/// an incoming email's `emailHeaders` (supporting both object maps and `{name, value}` arrays).
pub fn extract_email_thread_fingerprints(headers: Option<&Value>) -> (Option<String>, Vec<String>) {
    let Some(headers) = headers else {
        return (None, Vec::new());
    };
    let message_id = header_value_ci(headers, "message-id");
    let self_fp = message_id.as_deref().and_then(email_message_fingerprint);

    let mut ancestors = Vec::new();
    let mut seen = HashSet::new();
    for header_name in ["in-reply-to", "references"] {
        if let Some(raw) = header_value_ci(headers, header_name) {
            for token in parse_message_id_tokens(&raw) {
                if let Some(fp) = email_message_fingerprint(&token) {
                    if self_fp.as_deref() != Some(fp.as_str()) && seen.insert(fp.clone()) {
                        ancestors.push(fp);
                    }
                }
            }
        }
    }
    (self_fp, ancestors)
}

/// Detects automated replies / bounces / out-of-office messages so `openForEveryEmail`
/// does not open incidents from mail loops (`IncomingEmailOpenForEveryEmail`).
pub fn is_auto_reply_email(headers: Option<&Value>) -> bool {
    let Some(headers) = headers else {
        return false;
    };
    if let Some(v) = header_value_ci(headers, "auto-submitted") {
        let lower = v.trim().to_ascii_lowercase();
        if !lower.is_empty() && lower != "no" {
            return true;
        }
    }
    if let Some(v) = header_value_ci(headers, "precedence") {
        let lower = v.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "auto_reply" | "auto-reply" | "bulk" | "junk" | "list"
        ) {
            return true;
        }
    }
    for name in [
        "x-auto-response-suppress",
        "x-autoreply",
        "x-autorespond",
        "x-autoreply-from",
    ] {
        if let Some(v) = header_value_ci(headers, name) {
            let lower = v.trim().to_ascii_lowercase();
            if !lower.is_empty() && lower != "none" && lower != "no" && lower != "false" {
                return true;
            }
        }
    }
    if let Some(v) = header_value_ci(headers, "return-path") {
        let trimmed = v.trim();
        if trimmed == "<>" {
            return true;
        }
    }
    false
}

pub(super) fn header_value_ci(headers: &Value, target_lower: &str) -> Option<String> {
    match headers {
        Value::Object(map) => {
            for (k, v) in map {
                if k.eq_ignore_ascii_case(target_lower) {
                    return match v {
                        Value::String(s) => Some(s.clone()),
                        Value::Array(arr) => {
                            let joined: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                            (!joined.is_empty()).then(|| joined.join(" "))
                        }
                        _ => None,
                    };
                }
            }
            None
        }
        Value::Array(items) => {
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let name = obj
                    .get("name")
                    .or_else(|| obj.get("key"))
                    .and_then(Value::as_str);
                if name.is_some_and(|n| n.eq_ignore_ascii_case(target_lower)) {
                    if let Some(val) = obj.get("value").and_then(Value::as_str) {
                        return Some(val.to_string());
                    }
                }
            }
            None
        }
        _ => None,
    }
}

pub(super) fn parse_message_id_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        if let Some(end) = after.find('>') {
            let candidate = after[..end].trim();
            if !candidate.is_empty() {
                tokens.push(candidate.to_string());
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    if tokens.is_empty() {
        for part in raw.split_whitespace() {
            let cleaned = part.trim_matches(|c| c == '<' || c == '>' || c == ',');
            if cleaned.contains('@') {
                tokens.push(cleaned.to_string());
            }
        }
    }
    tokens
}

#[cfg(test)]
mod formatting_unit_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_json_injection_owner_merge_and_email_headers_cover_all_branches() {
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
        inject_series_labels_into_storage_map(&mut non_obj, "Metrics", &Map::new());
        inject_flat_map_into_storage_map(&mut non_obj, &Map::new());

        let mut map = Json::Object(Vec::new());
        inject_series_labels_into_storage_map(&mut map, "Metrics", &Map::new());
        let mut labels = Map::new();
        labels.insert("resource.host.name".to_string(), json!("web-1"));
        labels.insert("null_label".to_string(), Value::Null);
        labels.insert("count".to_string(), json!(3));
        inject_series_labels_into_storage_map(&mut map, "Metrics", &labels);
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
            "syntheticMonitorResponse": [{ "screenshots": ["img"], "ok": true }]
        }));
        assert!(stripped["syntheticMonitorResponse"][0]
            .get("screenshots")
            .is_none());

        assert!(is_auto_reply_email(Some(
            &json!({ "X-Auto-Response-Suppress": "All" })
        )));
        assert!(is_auto_reply_email(Some(&json!({ "Return-Path": "<>" }))));
        assert!(is_auto_reply_email(Some(&json!({ "Precedence": "junk" }))));
        assert!(!is_auto_reply_email(Some(
            &json!({ "X-Auto-Response-Suppress": "None" })
        )));
        assert!(!is_auto_reply_email(None));

        assert_eq!(
            header_value_ci(&json!({ "References": ["<a@x>", "<b@x>"] }), "references").as_deref(),
            Some("<a@x> <b@x>")
        );
        assert!(header_value_ci(&json!({ "References": 42 }), "references").is_none());
        assert_eq!(
            header_value_ci(
                &json!([
                    "skip-non-obj",
                    { "name": "In-Reply-To", "value": "<r1@x>" },
                    { "key": "Message-Id", "value": "<m1@x>" }
                ]),
                "message-id"
            )
            .as_deref(),
            Some("<m1@x>")
        );
        assert!(header_value_ci(&json!(123), "message-id").is_none());

        assert_eq!(parse_message_id_tokens("unclosed <abc@x"), vec!["abc@x"]);
        assert_eq!(
            parse_message_id_tokens("plain1@x, <plain2@x>"),
            vec!["plain2@x"]
        );
        assert_eq!(
            parse_message_id_tokens("bare@x.com, other@y.com"),
            vec!["bare@x.com", "other@y.com"]
        );
    }
}
