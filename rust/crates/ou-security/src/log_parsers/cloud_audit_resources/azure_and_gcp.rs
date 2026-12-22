//! Azure Activity/Resource Log and Google Cloud Audit Log resource ID extractors.

use std::collections::BTreeMap;

use super::super::helpers::get_azure_resource_id_key;
use super::super::js::{js_len, js_lower, js_trim};
use super::super::json::{JsObject, JsValue};

use super::*;

// ---------------------------------------------------------------------------
// Azure: the Activity Log (CloudAuditResources.ts)
// ---------------------------------------------------------------------------

/// `normalizeAzureResourceId`: trimmed, without a trailing slash, in lower case; `None` for
/// anything that is not a resource ID under a subscription.
pub fn normalize_azure_resource_id(value: &str) -> Option<String> {
    get_azure_resource_id_key(value)
}

/// `getAzureTopLevelResourceId`: the resource an Azure resource ID is a part of, or an extension
/// of (the first type and name after its first `providers`); `None` when the ID is that resource
/// itself, or names none (a subscription, a resource group).
pub fn get_azure_top_level_resource_id(id: &str) -> Option<String> {
    // ["", "subscriptions", <id>, ("resourceGroups", <name>,) "providers", ...]
    let segments: Vec<&str> = id.split('/').collect();
    let providers = if segments
        .get(3)
        .is_some_and(|s| s.eq_ignore_ascii_case("resourcegroups"))
    {
        5
    } else {
        3
    };

    // providers/<namespace>/<type>/<name>
    if !segments
        .get(providers)
        .is_some_and(|s| s.eq_ignore_ascii_case("providers"))
        || segments.get(providers + 1).is_none_or(|s| s.is_empty())
        || segments.get(providers + 2).is_none_or(|s| s.is_empty())
        || segments.get(providers + 3).is_none_or(|s| s.is_empty())
    {
        return None;
    }

    let top = segments[..providers + 4].join("/");

    (top.len() < id.len()).then_some(top)
}

/// `readAzureActivityResourceIds`: the cloud resources an Activity Log record is about, as Azure
/// resource IDs in lower case: its `resourceId`, the resource that is a part of, and — for a
/// Defender for Cloud alert — the resource it was raised on, when the alert names it by its ID.
pub fn read_azure_activity_resource_ids(record: &JsObject) -> Vec<String> {
    let mut ids = ResourceIds::default();
    let properties = match record.get("properties") {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => None,
    };
    let mut candidates = vec![text(record.get("resourceId"))];
    if let Some(props) = properties {
        candidates.push(text(props.get("resourceId")));
        candidates.push(text(props.get("ResourceId")));
        candidates.push(text(props.get("compromisedEntity")));
    }

    for candidate in candidates {
        if candidate.is_empty() {
            continue;
        }
        if let Some(id) = normalize_azure_resource_id(&candidate) {
            let top = get_azure_top_level_resource_id(&id);
            ids.add(Some(id));
            ids.add(top);
        }
    }

    ids.ids
}

/// `readAzureResourceLogResourceIds`: the cloud resource an Azure resource audit log record is
/// about (`resourceId`) and the top-level resource it belongs to (storage account for blob service,
/// SQL server for database).
pub fn read_azure_resource_log_resource_ids(record: &JsObject) -> Vec<String> {
    let mut ids = ResourceIds::default();
    let raw = record.get("resourceId").or_else(|| {
        record
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("resourceId"))
            .map(|(_, v)| v)
    });
    if let Some(id) = normalize_azure_resource_id(&text(raw)) {
        let top = get_azure_top_level_resource_id(&id);
        ids.add(Some(id));
        ids.add(top);
    }
    ids.ids
}

// ---------------------------------------------------------------------------
// Google Cloud: the audit logs (CloudAuditResources.ts)
// ---------------------------------------------------------------------------

/// `isGoogleApiServiceName`: letters, digits, dots and hyphens, ending in `.googleapis.com`.
pub fn is_google_api_service_name(value: &str) -> bool {
    let suffix = ".googleapis.com";
    if !value.ends_with(suffix) || value.len() <= suffix.len() || value.len() > 253 {
        return false;
    }

    value
        .bytes()
        .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-' || b == b'.')
}

/// `normalizeGoogleResourceName`: a resource name as the API's full resource name would write it,
/// substituting project ID for project number, `locations` for GKE `zones`, and expanding Knative
/// `namespaces/<project>/services/<name>` under `run.googleapis.com`.
pub fn normalize_google_resource_name(
    service_name: &str,
    resource_name: &str,
    labels: &BTreeMap<String, String>,
) -> Option<String> {
    let mut segments: Vec<String> = resource_name
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();

    if segments.len() < 2 || segments[1] == "-" {
        return None;
    }

    let project_id = labels.get("project_id").map(String::as_str).unwrap_or("");

    // The project by its id, where the API wrote its number.
    if (segments[0] == "projects" || segments[0] == "namespaces")
        && is_digits(&segments[1])
        && !project_id.is_empty()
        && !is_digits(project_id)
    {
        segments[1] = project_id.to_owned();
    }

    if segments[0] == "projects"
        && service_name == "container.googleapis.com"
        && segments.get(2).is_some_and(|s| s == "zones")
    {
        segments[2] = "locations".to_owned();
    }

    // Knative's namespace is the project: no other API writes one.
    if segments[0] == "namespaces" {
        let location = labels.get("location").map(String::as_str).unwrap_or("");
        if service_name != "run.googleapis.com" || location.is_empty() {
            return None;
        }
        let mut out = vec![
            "projects".to_owned(),
            segments[1].clone(),
            "locations".to_owned(),
            location.to_owned(),
        ];
        out.extend(segments.into_iter().skip(2));
        return Some(out.join("/"));
    }

    Some(segments.join("/"))
}

const GOOGLE_LOCATION_COLLECTIONS: [&str; 3] = ["locations", "zones", "regions"];

/// `getGoogleTopLevelResourceName`: the resource a Google Cloud resource name is a part of
/// (a BigQuery table's dataset, a Spanner database's instance, a Cloud Storage object's bucket,
/// an App Engine version's service); `None` when the name is that resource itself or names none.
pub fn get_google_top_level_resource_name(name: &str) -> Option<String> {
    let segments: Vec<&str> = name.split('/').collect();

    if !segments
        .first()
        .is_some_and(|s| *s == "projects" || *s == "apps")
        || segments.get(1).is_none_or(|s| s.is_empty())
    {
        return None;
    }

    let mut index = 2;

    if segments
        .get(index)
        .is_some_and(|s| GOOGLE_LOCATION_COLLECTIONS.contains(s))
        && segments.get(index + 1).is_some_and(|s| !s.is_empty())
    {
        index += 2;
    } else if segments.get(index).is_some_and(|s| *s == "global") {
        index += 1;
    }

    if segments.get(index).is_none_or(|s| s.is_empty())
        || segments.get(index + 1).is_none_or(|s| s.is_empty())
    {
        return None;
    }

    let top = segments[..index + 2].join("/");

    (top.len() < name.len()).then_some(top)
}

fn read_google_labels(value: Option<&JsValue>) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::new();
    let Some(JsValue::Object(obj)) = value else {
        return labels;
    };

    for (key, val) in obj.iter().take(50) {
        let item = text(Some(val));
        if !item.is_empty() && js_len(&key) <= 256 {
            labels.insert(key, item);
        }
    }

    labels
}

struct GoogleMonitoredRule {
    resource_type: &'static str,
    identity: &'static [&'static str],
    full_name: &'static str,
}

/// `GCP_MONITORED_RESOURCE_RULES` entries that have a full resource name template.
const GOOGLE_MONITORED_RULES: &[GoogleMonitoredRule] = &[
    GoogleMonitoredRule {
        resource_type: "gce_instance",
        identity: &["project_id", "zone", "instance_id"],
        full_name: "//compute.googleapis.com/projects/{project_id}/zones/{zone}/instances/{name|instance_id}",
    },
    GoogleMonitoredRule {
        resource_type: "gcs_bucket",
        identity: &["project_id", "bucket_name"],
        full_name: "//storage.googleapis.com/projects/_/buckets/{bucket_name}",
    },
    GoogleMonitoredRule {
        resource_type: "filestore_instance",
        identity: &["project_id", "location", "instance_name"],
        full_name: "//file.googleapis.com/projects/{project_id}/locations/{location}/instances/{instance_name}",
    },
    GoogleMonitoredRule {
        resource_type: "https_lb_rule",
        identity: &["project_id", "url_map_name"],
        full_name: "//compute.googleapis.com/projects/{project_id}/global/urlMaps/{url_map_name}",
    },
    GoogleMonitoredRule {
        resource_type: "internal_http_lb_rule",
        identity: &["project_id", "region", "url_map_name"],
        full_name: "//compute.googleapis.com/projects/{project_id}/regions/{region}/urlMaps/{url_map_name}",
    },
    GoogleMonitoredRule {
        resource_type: "cloudsql_database",
        identity: &["project_id", "database_id"],
        full_name: "//cloudsql.googleapis.com/projects/{database_id:before_colon}/instances/{database_id:after_colon}",
    },
    GoogleMonitoredRule {
        resource_type: "alloydb.googleapis.com/Instance",
        identity: &["resource_container", "location", "cluster_id", "instance_id"],
        full_name: "//alloydb.googleapis.com/projects/{resource_container:project}/locations/{location}/clusters/{cluster_id}/instances/{instance_id}",
    },
    GoogleMonitoredRule {
        resource_type: "redis_instance",
        identity: &["project_id", "region", "instance_id"],
        full_name: "//redis.googleapis.com/{instance_id:path}",
    },
    GoogleMonitoredRule {
        resource_type: "spanner_instance",
        identity: &["project_id", "instance_id"],
        full_name: "//spanner.googleapis.com/projects/{project_id}/instances/{instance_id}",
    },
    GoogleMonitoredRule {
        resource_type: "bigtable_table",
        identity: &["project_id", "instance"],
        full_name: "//bigtableadmin.googleapis.com/projects/{project_id}/instances/{instance}",
    },
    GoogleMonitoredRule {
        resource_type: "bigquery_dataset",
        identity: &["project_id", "dataset_id"],
        full_name: "//bigquery.googleapis.com/projects/{project_id}/datasets/{dataset_id}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_function",
        identity: &["project_id", "region", "function_name"],
        full_name: "//cloudfunctions.googleapis.com/projects/{project_id}/locations/{region}/functions/{function_name}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_run_revision",
        identity: &["project_id", "location", "service_name"],
        full_name: "//run.googleapis.com/projects/{project_id}/locations/{location}/services/{service_name}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_run_job",
        identity: &["project_id", "location", "job_name"],
        full_name: "//run.googleapis.com/projects/{project_id}/locations/{location}/jobs/{job_name}",
    },
    GoogleMonitoredRule {
        resource_type: "gae_app",
        identity: &["project_id", "module_id"],
        full_name: "//appengine.googleapis.com/apps/{project_id}/services/{module_id}",
    },
    GoogleMonitoredRule {
        resource_type: "pubsub_topic",
        identity: &["project_id", "topic_id"],
        full_name: "//pubsub.googleapis.com/projects/{project_id}/topics/{topic_id}",
    },
    GoogleMonitoredRule {
        resource_type: "pubsub_subscription",
        identity: &["project_id", "subscription_id"],
        full_name: "//pubsub.googleapis.com/projects/{project_id}/subscriptions/{subscription_id}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_tasks_queue",
        identity: &["project_id", "location", "queue_id"],
        full_name: "//cloudtasks.googleapis.com/projects/{project_id}/locations/{location}/queues/{queue_id}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_composer_environment",
        identity: &["project_id", "location", "environment_name"],
        full_name: "//composer.googleapis.com/projects/{project_id}/locations/{location}/environments/{environment_name}",
    },
    GoogleMonitoredRule {
        resource_type: "dataproc_cluster",
        identity: &["project_id", "region", "cluster_name"],
        full_name: "//dataproc.googleapis.com/projects/{project_id}/regions/{region}/clusters/{cluster_name}",
    },
    GoogleMonitoredRule {
        resource_type: "aiplatform.googleapis.com/Endpoint",
        identity: &["resource_container", "location", "endpoint_id"],
        full_name: "//aiplatform.googleapis.com/projects/{resource_container:project}/locations/{location}/endpoints/{endpoint_id}",
    },
];

fn google_label_value(value: &str) -> String {
    let quoted = value
        .strip_prefix("string_value:")
        .map(js_trim)
        .and_then(|rest| rest.strip_prefix('"')?.strip_suffix('"'));
    let Some(quoted) = quoted else {
        return value.to_owned();
    };
    let mut plain = String::with_capacity(quoted.len());
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped) => plain.push(escaped),
                None => return value.to_owned(),
            },
            '"' => return value.to_owned(),
            other => plain.push(other),
        }
    }
    plain
}

fn fill_google_slot(slot: &str, of: &dyn Fn(&str) -> String) -> Option<String> {
    let said = |label: &str| {
        let v = of(label);
        (!v.is_empty()).then_some(v)
    };
    if let Some((label, other)) = slot.split_once('|') {
        return said(label).or_else(|| said(other));
    }
    let Some((label, part)) = slot.split_once(':') else {
        return said(slot);
    };
    let value = said(label)?;
    match part {
        "after_colon" => Some(
            value
                .rsplit_once(':')
                .map(|(_, tail)| tail)
                .filter(|tail| !tail.is_empty())
                .unwrap_or(&value)
                .to_owned(),
        ),
        "before_colon" => value
            .rsplit_once(':')
            .filter(|(project, instance)| !project.is_empty() && !instance.is_empty())
            .map(|(project, _)| project.to_owned()),
        "project" => Some(value.strip_prefix("projects/").unwrap_or(&value).to_owned()),
        "path" if value.starts_with("projects/") => Some(value),
        _ => None,
    }
}

fn fill_google_template(template: &str, of: &dyn Fn(&str) -> String) -> Option<String> {
    let mut filled = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        let (slot, after) = after.split_once('}')?;
        filled.push_str(before);
        filled.push_str(&fill_google_slot(slot, of)?);
        rest = after;
    }
    filled.push_str(rest);
    Some(filled)
}

/// `getGoogleMonitoredResourceName`: the full resource name the cloud catalog gives the monitored
/// resource an entry is filed under, or `None` for a type the catalog has no full name for.
pub fn get_google_monitored_resource_name(
    resource_type: &str,
    labels: &BTreeMap<String, String>,
) -> Option<String> {
    if resource_type.is_empty() {
        return None;
    }
    let rule = GOOGLE_MONITORED_RULES
        .iter()
        .find(|rule| rule.resource_type.eq_ignore_ascii_case(resource_type))?;
    let of = |label: &str| {
        labels
            .get(label)
            .map(|v| google_label_value(js_trim(v)))
            .unwrap_or_default()
    };
    if !rule.identity.iter().all(|label| {
        let v = of(label);
        !v.is_empty() && js_len(&v) <= MAX_DIMENSION_VALUE_LENGTH
    }) {
        return None;
    }
    let full = fill_google_template(rule.full_name, &of)?;
    (full.starts_with("//") && !full.contains(' ')).then_some(full)
}

/// `readGoogleCloudAuditResourceIds`: the cloud resources a Google Cloud audit entry is about,
/// as full resource names (`//<service>/<name>`), the resource that is a part of, and the
/// monitored resource the entry is filed under, as the catalog names it.
pub fn read_google_cloud_audit_resource_ids(entry: &JsObject, payload: &JsObject) -> Vec<String> {
    let mut ids = ResourceIds::default();
    let service_name = js_lower(&text(payload.get("serviceName")));
    let resource_name = text(payload.get("resourceName"));
    let monitored = match entry.get("resource") {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => None,
    };
    let labels = read_google_labels(monitored.and_then(|m| m.get("labels")));

    if resource_name.starts_with("//") {
        ids.add(Some(resource_name));
    } else if !resource_name.is_empty() && is_google_api_service_name(&service_name) {
        if let Some(name) = normalize_google_resource_name(&service_name, &resource_name, &labels) {
            ids.add(Some(format!("//{service_name}/{name}")));
            if let Some(top) = get_google_top_level_resource_name(&name) {
                ids.add(Some(format!("//{service_name}/{top}")));
            }
        }
    }

    let monitored_type = text(monitored.and_then(|m| m.get("type")));
    ids.add(get_google_monitored_resource_name(&monitored_type, &labels));

    ids.ids
}
