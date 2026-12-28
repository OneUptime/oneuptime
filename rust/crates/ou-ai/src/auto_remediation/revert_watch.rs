//! What a kubectl fix changed on the one object it named, and whether the object still says so
//! (Node's `Utils/AiRemediation/KubectlRevertWatch.ts`).
//!
//! The object is read just before the fix and just after it: the fields that differ are the fix.
//! Verification reads it again, and a field back at its value from before is a fix put back - by
//! a GitOps controller, a Helm upgrade, an operator or an autoscaler.
//!
//! Fields are compared as JSON text. A list whose items each have a name of their own
//! (containers, env, ports) is read by those names, so an added variable is one field and not a
//! shifted list; any other list is one value. A long value is kept as its start and a hash.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ou_kubectl_policy::NamedObject;
use ou_model_hooks::js;
use serde_json::{Map, Value};

use super::git_ops::{
    RevertWatch, WatchedField, MAX_WATCHED_FIELDS, MAX_WATCHED_PATH_CHARS, MAX_WATCHED_VALUE_CHARS,
};
use super::iso_time;

/// What an object says of itself, not what anyone declared.
const IGNORED_KEYS: [&str; 4] = ["apiVersion", "kind", "status", "metadata"];
/// Annotations that change with every rollout, or are a controller's bookkeeping.
const IGNORED_ANNOTATIONS: [&str; 2] = [
    "deployment.kubernetes.io/revision",
    "kubectl.kubernetes.io/last-applied-configuration",
];
/// When a restart last ran: one is done once its pods are replaced, so it leaves nothing to
/// watch.
const RESTARTED_AT: &str = "spec.template.metadata.annotations.kubectl.kubernetes.io/restartedAt";
/// Deep enough for any pod template; a deeper path is one value.
const MAX_DEPTH: usize = 12;
/// How much of a long value is kept beside its hash.
const LONG_VALUE_HEAD_CHARS: usize = 200;
/// The most fields a note names.
const MAX_TOLD_FIELDS: usize = 5;

/// A value as it is kept and compared (`toWatchedValue`).
fn watched_value(value: &Value) -> String {
    let text = value.to_string();
    if js::length(&text) <= MAX_WATCHED_VALUE_CHARS {
        return text;
    }
    format!(
        "{}… #{}",
        js::slice(&text, LONG_VALUE_HEAD_CHARS),
        hash(&text)
    )
}

/// 64 bits that tell two texts apart, as two halves of FNV-1a (`hashText`).
fn hash(text: &str) -> String {
    let (mut first, mut second): (u32, u32) = (0x811c_9dc5, 0x0100_0193);
    for unit in text.encode_utf16() {
        first = (first ^ u32::from(unit)).wrapping_mul(0x0100_0193);
        second = (second ^ u32::from(unit)).wrapping_mul(0x811c_9dc5);
    }
    format!("{first:08x}{second:08x}")
}

/// The items of a list each by its name, when every one has a name of its own.
fn named_items(list: &[Value]) -> Option<BTreeMap<&str, &Map<String, Value>>> {
    let mut items = BTreeMap::new();
    for item in list {
        let item = item.as_object()?;
        items.insert(item.get("name")?.as_str()?, item);
    }
    (!items.is_empty() && items.len() == list.len()).then_some(items)
}

fn flatten(value: &Value, path: String, depth: usize, into: &mut BTreeMap<String, String>) {
    let items = value
        .as_array()
        .filter(|_| depth < MAX_DEPTH)
        .and_then(|list| named_items(list));
    if let (Some(object), true) = (value.as_object(), depth < MAX_DEPTH) {
        for (key, item) in object {
            flatten(item, format!("{path}.{key}"), depth + 1, into);
        }
    } else if let Some(items) = items {
        for (name, item) in items {
            let path = format!("{path}[{name}]");
            let rest: Map<String, Value> = item
                .iter()
                .filter(|(key, _)| *key != "name")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if rest.is_empty() {
                into.insert(path, watched_value(&Value::Object(item.clone())));
            } else {
                flatten(&Value::Object(rest), path, depth + 1, into);
            }
        }
    } else {
        into.insert(path, watched_value(value));
    }
}

/// Every field of `object` anyone may have declared, by its path (`flattenObjectFields`).
fn fields_of(object: &Value) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for (key, value) in object.as_object().into_iter().flatten() {
        if !IGNORED_KEYS.contains(&key.as_str()) {
            flatten(value, key.clone(), 1, &mut fields);
        }
    }
    fields.remove(RESTARTED_AT);
    for kind in ["labels", "annotations"] {
        for (key, value) in object["metadata"][kind].as_object().into_iter().flatten() {
            if kind == "annotations" && IGNORED_ANNOTATIONS.contains(&key.as_str()) {
                continue;
            }
            fields.insert(format!("metadata.{kind}.{key}"), watched_value(value));
        }
    }
    fields
}

/// What `target`'s change did to its object, read as `before` just before it ran and as `after`
/// just after - none once it is gone; none when there is nothing to watch (`buildRevertWatch`).
pub fn watch_of(
    target: &NamedObject,
    namespace: &str,
    before: &Value,
    after: Option<&Value>,
    now: DateTime<Utc>,
) -> Option<RevertWatch> {
    let mut watch = RevertWatch {
        kind: target.raw_kind.clone(),
        name: target.name.clone(),
        namespace: namespace.to_string(),
        deleted: after.is_none(),
        fields: Vec::new(),
        more_fields: false,
        captured_at: iso_time(now),
        last_checked_at: None,
        put_back_at: None,
        put_back_fields: Vec::new(),
    };
    let Some(after) = after else {
        return Some(watch);
    };
    let (before, after) = (fields_of(before), fields_of(after));
    let mut paths: Vec<&String> = before.keys().chain(after.keys()).collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        let (was, is) = (before.get(path), after.get(path));
        // An autoscaler may change the count between the two reads: only a scale, or a patch of
        // the object, changes it on purpose.
        let is_the_fixs =
            path != "spec.replicas" || matches!(target.verb.as_str(), "scale" | "patch");
        if was == is || !is_the_fixs {
            continue;
        }
        if watch.fields.len() >= MAX_WATCHED_FIELDS {
            watch.more_fields = true;
            break;
        }
        watch.fields.push(WatchedField {
            path: js::slice(path, MAX_WATCHED_PATH_CHARS).to_string(),
            before: was.cloned(),
            after: is.cloned(),
        });
    }
    (!watch.fields.is_empty()).then_some(watch)
}

impl RevertWatch {
    /// The watched fields back at their values from before the fix on `current`, the object as it
    /// is now - or the object itself, when the fix deleted it and it is there again
    /// (`findPutBackFields`). An object that is gone tells nothing of any other change.
    pub fn put_back(&self, current: Option<&Value>) -> Vec<String> {
        let Some(current) = current else {
            return Vec::new();
        };
        if self.deleted {
            return vec![format!("{}/{}", self.kind, self.name)];
        }
        let now = fields_of(current);
        self.fields
            .iter()
            .filter(|field| {
                field.before != field.after && now.get(&field.path) == field.before.as_ref()
            })
            .map(|field| field.path.clone())
            .collect()
    }

    /// What was put back, for a note: "spec.replicas (4 → back to 2)" (`describePutBackFields`).
    pub fn describe_put_back(&self) -> String {
        if self.deleted {
            return format!("{}/{} exists again", self.kind, self.name);
        }
        let paths = &self.put_back_fields;
        let told: Vec<String> = paths
            .iter()
            .take(MAX_TOLD_FIELDS)
            .map(
                |path| match self.fields.iter().find(|field| field.path == *path) {
                    Some(field) => format!(
                        "{path} ({} → back to {})",
                        field.after.as_deref().unwrap_or("removed"),
                        field.before.as_deref().unwrap_or("not set")
                    ),
                    None => path.clone(),
                },
            )
            .collect();
        let more = paths.len().saturating_sub(MAX_TOLD_FIELDS);
        if more > 0 {
            format!("{} and {more} more", told.join(", "))
        } else {
            told.join(", ")
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn deployment(replicas: i64, image: &str) -> Value {
        json!({
            "kind": "Deployment",
            "metadata": {
                "name": "api",
                "resourceVersion": replicas.to_string(),
                "labels": { "app": "api" },
                "annotations": { "deployment.kubernetes.io/revision": image }
            },
            "spec": {
                "replicas": replicas,
                "template": { "spec": { "containers": [
                    { "name": "app", "image": image, "args": ["-v"] },
                    { "name": "proxy", "image": "proxy:1" }
                ] } }
            },
            "status": { "replicas": replicas }
        })
    }

    fn target(command: &str) -> Option<NamedObject> {
        ou_kubectl_policy::named_object(&ou_kubectl_policy::tokenize(command).ok()?)
    }

    fn watch(command: &str, before: &Value, after: Option<&Value>) -> Option<RevertWatch> {
        watch_of(&target(command)?, "shop", before, after, Utc::now())
    }

    #[test]
    fn the_fields_a_fix_changed_are_watched_by_their_names() {
        let command = "kubectl set image deployment/api app=shop:2 -n shop";
        let before = deployment(2, "shop:1");
        // The autoscaler moved the count between the two reads: that is not the fix.
        let after = deployment(3, "shop:2");
        let watch = watch(command, &before, Some(&after));
        let fields = watch.as_ref().map(|watch| watch.fields.clone());
        assert_eq!(
            fields,
            Some(vec![WatchedField {
                path: "spec.template.spec.containers[app].image".to_string(),
                before: Some("\"shop:1\"".to_string()),
                after: Some("\"shop:2\"".to_string()),
            }])
        );
        let put_back = watch.map(|watch| {
            let paths = watch.put_back(Some(&deployment(4, "shop:1")));
            let held = watch.put_back(Some(&deployment(4, "shop:2")));
            (
                RevertWatch {
                    put_back_fields: paths,
                    ..watch
                }
                .describe_put_back(),
                held,
            )
        });
        assert_eq!(
            put_back,
            Some((
                "spec.template.spec.containers[app].image (\"shop:2\" → back to \"shop:1\")"
                    .to_string(),
                Vec::new()
            ))
        );
    }

    #[test]
    fn an_object_a_fix_deleted_is_back_once_it_exists() {
        let before = deployment(2, "shop:1");
        let watch = watch("kubectl delete deployment api -n shop", &before, None);
        assert_eq!(
            watch.map(|watch| (watch.put_back(None), watch.put_back(Some(&before)))),
            Some((Vec::new(), vec!["deployment/api".to_string()]))
        );
    }

    #[test]
    fn a_restart_leaves_nothing_to_watch() {
        let mut after = deployment(2, "shop:1");
        after["spec"]["template"]["metadata"] = json!({
            "annotations": { "kubectl.kubernetes.io/restartedAt": "2026-12-17T08:00:00Z" }
        });
        let before = deployment(2, "shop:1");
        let command = "kubectl rollout restart deployment/api -n shop";
        assert_eq!(watch(command, &before, Some(&after)), None);
    }

    #[test]
    fn two_long_values_still_compare() {
        let long = |end: &str| json!(format!("{}{end}", "x".repeat(400)));
        let (one, other) = (watched_value(&long("a")), watched_value(&long("b")));
        assert_ne!(one, other);
        assert_eq!(one, watched_value(&long("a")));
        assert!(one.starts_with("\"xxx") && js::length(&one) < 300);
    }
}
