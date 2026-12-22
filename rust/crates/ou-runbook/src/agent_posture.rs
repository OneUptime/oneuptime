//! What a resource AI agent says it can do, kept on its row for its resource's page and for
//! what may be handed to it (Node's `parseResourceAiAgentPosture` in
//! `Common/Types/ResourceAiAgent/ResourceAiAccess.ts` and `buildStoredPosture` in
//! `ResourceAiAgentService.ts`, at `9d77202ce4e`).
//!
//! Read strictly, never trusted as sent: writes are allowed only by a literal `true` with target
//! lists that read whole, display text is trimmed and capped, details keep scalars only, and
//! which resource the agent serves is the server's to say, whatever the body claims.

use ou_database_agent::work::read_database_agent_posture;
use serde_json::{json, Map, Value};

use crate::pg_store::DATABASE_SERVER_RESOURCE_TYPE;

/// The most entries a list, or the details, of a posture keep.
const MAX_POSTURE_LIST_ENTRIES: usize = 64;
/// The longest text a posture keeps, in UTF-16 units.
const MAX_POSTURE_STRING_LENGTH: usize = 256;

const UNSAFE_OBJECT_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];
const FIXES_MODES: [&str; 4] = ["Disabled", "RequireApproval", "Automatic", "BypassApproval"];

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn capped(text: &str) -> &str {
    ou_database_agent::js::utf16_prefix(text, MAX_POSTURE_STRING_LENGTH)
}

/// `readDisplayString`: trimmed and capped, or none.
fn display_string(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| capped(text).to_string())
}

/// `readTargetList`: the entries, each once; `Err` for a list that does not read whole, which
/// no write may be held to.
fn target_list(value: Option<&Value>) -> Result<Vec<String>, ()> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= MAX_POSTURE_LIST_ENTRIES => items,
        Some(_) => return Err(()),
    };
    let mut list: Vec<String> = Vec::new();
    for item in items {
        let entry = item.as_str().ok_or(())?.trim();
        if entry.is_empty() || utf16_len(entry) > MAX_POSTURE_STRING_LENGTH {
            return Err(());
        }
        if !list.iter().any(|known| known == entry) {
            list.push(entry.to_string());
        }
    }
    Ok(list)
}

/// `readDetails`: the scalars, at most [`MAX_POSTURE_LIST_ENTRIES`] of them.
fn details(value: Option<&Value>) -> Map<String, Value> {
    let Some(Value::Object(raw)) = value else {
        return Map::new();
    };
    raw.iter()
        .filter(|(key, _)| {
            !key.is_empty()
                && utf16_len(key) <= MAX_POSTURE_STRING_LENGTH
                && !UNSAFE_OBJECT_KEYS.contains(&key.as_str())
        })
        .filter_map(|(key, entry)| {
            let kept = match entry {
                Value::String(text) => json!(capped(text)),
                Value::Number(_) | Value::Bool(_) | Value::Null => entry.clone(),
                _ => return None,
            };
            Some((key.clone(), kept))
        })
        .take(MAX_POSTURE_LIST_ENTRIES)
        .collect()
}

/// `parseReportedAgentAiSettings`: none when absent, and nothing allowed when unreadable.
fn ai_settings(value: Option<&Value>) -> Option<Value> {
    let raw = match value? {
        Value::Null => return None,
        Value::Object(raw) => raw,
        _ => {
            return Some(json!({
                "investigation": false,
                "fixes": "Disabled",
                "isConfigured": false,
            }))
        }
    };
    let fixes = raw
        .get("fixes")
        .and_then(Value::as_str)
        .filter(|mode| FIXES_MODES.contains(mode))
        .unwrap_or("Disabled");
    Some(json!({
        "investigation": raw.get("investigation") == Some(&Value::Bool(true)),
        "fixes": fixes,
        "isConfigured": raw.get("isConfigured") == Some(&Value::Bool(true)),
    }))
}

/// `buildStoredPosture`: what the agent of `resource_type` called `resource_identifier` reported,
/// as its row keeps it. Whether it reaches its resource is kept only when it says so: one that
/// does not is not shown as unable to.
pub(crate) fn stored_posture(
    reported: &Value,
    resource_type: &str,
    resource_identifier: &str,
) -> Value {
    let empty = Map::new();
    let raw = reported.as_object().unwrap_or(&empty);
    let write_targets = target_list(raw.get("writeTargets"));
    let protected_targets = target_list(raw.get("protectedTargets"));
    let allow_writes = raw.get("allowWrites") == Some(&Value::Bool(true))
        && write_targets.is_ok()
        && protected_targets.is_ok();
    let mut posture = json!({
        "resourceType": resource_type,
        "resourceIdentifier": capped(resource_identifier.trim()),
        "agentVersion": display_string(raw.get("agentVersion")),
        "allowWrites": allow_writes,
        "allowWritesSetting": display_string(raw.get("allowWritesSetting")),
        "writeTargets": write_targets.unwrap_or_default(),
        "protectedTargets": protected_targets.unwrap_or_default(),
        "toolVersion": display_string(raw.get("toolVersion")),
        "reachError": display_string(raw.get("reachError")),
        "details": details(raw.get("details")),
    });
    if let Some(reachable) = raw.get("reachable").filter(|value| !value.is_null()) {
        posture["reachable"] = json!(reachable == &Value::Bool(true));
    }
    if let Some(reason) = display_string(raw.get("writesOffReason")) {
        posture["writesOffReason"] = json!(reason);
    }
    if let Some(reported_at) = raw
        .get("reportedAt")
        .and_then(Value::as_str)
        .filter(|at| utf16_len(at) <= 64 && ou_database_agent::rows::js_date_parse(at).is_some())
    {
        posture["reportedAt"] = json!(reported_at);
    }
    if let Some(settings) = ai_settings(raw.get("aiSettings")) {
        posture["aiSettings"] = settings;
    }
    // On only for the boolean true (`readDatabaseAgentDataObservabilityPosture`).
    if resource_type == DATABASE_SERVER_RESOURCE_TYPE {
        if let Some(data_observability) = raw
            .get("dataObservability")
            .and_then(read_database_agent_posture)
            .and_then(|posture| serde_json::to_value(posture).ok())
        {
            posture["dataObservability"] = data_observability;
        }
    }
    posture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_agent_says_is_kept_as_read_never_as_sent() {
        let posture = stored_posture(
            &json!({
                "resourceType": "Host",
                "resourceIdentifier": "someone-elses",
                "allowWrites": true,
                "allowWritesSetting": " true ",
                "writeTargets": ["web-*", " web-* ", "api"],
                "protectedTargets": ["oneuptime-*"],
                "reachable": true,
                "toolVersion": "x".repeat(400),
                "details": { "databaseSystem": "postgresql", "nested": {}, "__proto__": 1, "port": 5432 },
                "reportedAt": "2026-12-17T08:00:00.000Z",
                "aiSettings": { "investigation": true, "fixes": "Automatic", "isConfigured": true },
                "dataObservability": { "isOn": true, "engine": "postgresql", "workVersion": 2 }
            }),
            "DatabaseServer",
            "postgresql|db.internal:5432",
        );
        assert_eq!(posture["resourceType"], "DatabaseServer");
        assert_eq!(posture["resourceIdentifier"], "postgresql|db.internal:5432");
        assert_eq!(posture["allowWrites"], true);
        assert_eq!(posture["allowWritesSetting"], "true");
        assert_eq!(posture["writeTargets"], json!(["web-*", "api"]));
        assert_eq!(
            posture["toolVersion"].as_str().map(str::len),
            Some(MAX_POSTURE_STRING_LENGTH)
        );
        assert_eq!(
            posture["details"],
            json!({ "databaseSystem": "postgresql", "port": 5432 })
        );
        assert_eq!(posture["reachable"], true);
        assert_eq!(posture["reportedAt"], "2026-12-17T08:00:00.000Z");
        assert_eq!(posture["aiSettings"]["fixes"], "Automatic");
        assert_eq!(posture["dataObservability"]["isOn"], true);
    }

    #[test]
    fn writes_need_a_literal_true_and_target_lists_that_read_whole() {
        for reported in [
            json!({ "allowWrites": "true" }),
            json!({ "allowWrites": true, "writeTargets": "web" }),
            json!({ "allowWrites": true, "protectedTargets": ["a", ""] }),
            json!({ "allowWrites": true, "writeTargets": vec!["a"; 65] }),
            json!("nothing"),
        ] {
            let posture = stored_posture(&reported, "Host", "web-1");
            assert_eq!(posture["allowWrites"], false, "{reported}");
        }
        // An agent that does not say whether it reaches its resource is not shown as unable to.
        let quiet = stored_posture(&json!({ "aiSettings": "on" }), "Host", "web-1");
        assert_eq!(quiet.get("reachable"), None);
        assert_eq!(
            quiet["aiSettings"],
            json!({ "investigation": false, "fixes": "Disabled", "isConfigured": false })
        );
        // Only a Database Agent speaks of Data Observability.
        let host = stored_posture(
            &json!({ "dataObservability": { "isOn": true } }),
            "Host",
            "web-1",
        );
        assert_eq!(host.get("dataObservability"), None);
    }
}
