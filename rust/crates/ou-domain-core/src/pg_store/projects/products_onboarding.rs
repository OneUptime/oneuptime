//! Product visibility keys and member onboarding JSON codecs.

use super::super::at;
use crate::state::MemberOnboardingState;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};

/// Every product, in the order the products menu lists them (Node's
/// `PRODUCT_KEYS`, `Types/Product/ProductKey.ts`).
pub const PRODUCT_KEYS: [&str; 48] = [
    "monitors",
    "incidents",
    "alerts",
    "on-call",
    "status-pages",
    "scheduled-maintenance",
    "slos",
    "logs",
    "metrics",
    "traces",
    "profiles",
    "exceptions",
    "llm",
    "data-observability",
    "topology",
    "security-events",
    "data-security",
    "ai-chat",
    "ai-insights",
    "code",
    "inventory",
    "services",
    "databases",
    "queues",
    "rum",
    "hosts",
    "kubernetes",
    "docker",
    "docker-swarm",
    "podman",
    "proxmox",
    "openstack",
    "vmware",
    "xcp-ng",
    "ceph",
    "storage-arrays",
    "network",
    "iot",
    "cloud",
    "app-platforms",
    "serverless",
    "dashboards",
    "workflows",
    "runbooks",
    "forms",
    "users",
    "teams",
    "project-settings",
];

/// The products no project can hide (Node's `ALWAYS_SHOWN_PRODUCTS`).
pub const ALWAYS_SHOWN_PRODUCTS: [&str; 3] = ["users", "teams", "project-settings"];

/// The products a project may hide, in the menu's order.
fn hideable_products() -> impl Iterator<Item = &'static str> {
    PRODUCT_KEYS
        .into_iter()
        .filter(|key| !ALWAYS_SHOWN_PRODUCTS.contains(key))
}

/// The hideable products a project shows, from its `productSettings`: all
/// of them while it holds none (Node shows everything until somebody
/// chooses).
pub fn visible_products_of(settings: Option<&Value>) -> Vec<String> {
    let hidden: Vec<&str> = settings
        .and_then(|s| s.get("hidden"))
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    hideable_products()
        .filter(|key| !hidden.contains(key))
        .map(ToString::to_string)
        .collect()
}

/// The hideable products `visible` leaves out, in the menu's order: what
/// `productSettings.hidden` holds.
pub fn hidden_products_of(visible: &[String]) -> Vec<&'static str> {
    hideable_products()
        .filter(|key| !visible.iter().any(|shown| shown == key))
        .collect()
}

/// A member's onboarding state as `ProjectUserPreference.memberOnboardingState`
/// holds it: when they completed or deferred it, as ISO timestamps, keeping
/// the moment already kept for a step they had taken before.
pub fn onboarding_state_json(state: &MemberOnboardingState, kept: Option<&Value>) -> Value {
    let moment = state
        .updated_at_ms
        .and_then(at)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let keep = |key: &str, taken: bool| -> Value {
        if !taken {
            return Value::Null;
        }
        kept.and_then(|k| k.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map_or_else(|| Value::String(moment.clone()), |s| json!(s))
    };
    json!({
        "completedAt": keep("completedAt", state.completed),
        "deferredAt": keep("deferredAt", state.deferred),
    })
}

/// A member's onboarding state from what `memberOnboardingState` holds.
pub fn onboarding_state_of(value: Option<&Value>) -> MemberOnboardingState {
    let moment = |key: &str| -> Option<i64> {
        value
            .and_then(|v| v.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                DateTime::parse_from_rfc3339(s)
                    .map_or(0, |t| t.with_timezone(&Utc).timestamp_millis())
            })
    };
    let completed = moment("completedAt");
    let deferred = moment("deferredAt");
    MemberOnboardingState {
        completed: completed.is_some(),
        deferred: deferred.is_some(),
        updated_at_ms: completed.max(deferred),
    }
}
