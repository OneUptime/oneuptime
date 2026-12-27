//! The access changes servers tell each other of (`RealtimeAccessChanges`), on the wire: how a
//! message of one is read (`receive`), split (`split`) and written (`publish`), in Node's own
//! message shapes, so that Node's servers and this app's hear each other.

use ou_db_pg::AccessChange;
use serde_json::Value;

/// The most sessions one message names (`MAX_SESSIONS_PER_MESSAGE`); more go in several.
const MAX_SESSIONS_PER_MESSAGE: usize = 500;

/// The change a `message` on [`ACCESS_CHANGES_CHANNEL`](super::ACCESS_CHANGES_CHANNEL) tells of
/// (`RealtimeAccessChanges.receive`). `None` for one the server `own_origin` announced, which
/// holds it already, and for what is no change of access, which the log says.
pub fn heard_access_change(message: &str, own_origin: Option<&str>) -> Option<AccessChange> {
    let Ok(envelope) = serde_json::from_str::<Value>(message) else {
        tracing::warn!("An access change that is not JSON is ignored.");
        return None;
    };
    if own_origin.is_some() && envelope.get("origin").and_then(Value::as_str) == own_origin {
        return None;
    }
    let change = change_of(envelope.get("change"));
    if change.is_none() {
        tracing::warn!("An access change of an unknown shape is ignored.");
    }
    change
}

/// `RealtimeAccessChanges.validate`: the change `value` is, or `None` when it is none Node
/// knows. Each kind holds to what it names, and to nothing else.
fn change_of(value: Option<&Value>) -> Option<AccessChange> {
    let change = value?.as_object()?;
    let id_text = |value: &Value| {
        value
            .as_str()
            .filter(|id| crate::session_token::is_uuid_text(id))
            .map(str::to_string)
    };
    // An id that may be left out (JSON has no `undefined`, so only a name left out is):
    // `Some(None)` when it is, `None` when what is there is no id.
    let optional_id = |name: &str| match change.get(name) {
        None => Some(None),
        Some(value) => id_text(value).map(Some),
    };
    let required_id = |name: &str| change.get(name).and_then(id_text);
    match change.get("kind")?.as_str()? {
        "PermissionsChanged" => {
            let (user_id, project_id) = (optional_id("userId")?, optional_id("projectId")?);
            (user_id.is_some() || project_id.is_some()).then_some(
                AccessChange::PermissionsChanged {
                    user_id,
                    project_id,
                },
            )
        }
        "AccountChanged" => Some(AccessChange::AccountChanged {
            user_id: required_id("userId")?,
        }),
        "SessionsEnded" => {
            let user_id = optional_id("userId")?;
            let session_ids = match change.get("sessionIds") {
                None => None,
                Some(Value::Array(ids)) => {
                    Some(ids.iter().map(id_text).collect::<Option<Vec<String>>>()?)
                }
                Some(_) => return None,
            };
            (user_id.is_some() || session_ids.is_some()).then_some(AccessChange::SessionsEnded {
                user_id,
                session_ids,
            })
        }
        "SignInRulesChanged" => Some(AccessChange::SignInRulesChanged {
            project_id: optional_id("projectId")?,
        }),
        "ProjectBlockChanged" => Some(AccessChange::ProjectBlockChanged {
            project_id: required_id("projectId")?,
        }),
        "SessionLengthsChanged" => Some(AccessChange::SessionLengthsChanged),
        "ProjectUsageChanged" => Some(AccessChange::ProjectUsageChanged {
            project_id: required_id("projectId")?,
        }),
        "MasterApiKeyChanged" => Some(AccessChange::MasterApiKeyChanged),
        "AllAccessChanged" => Some(AccessChange::AllAccessChanged),
        _ => None,
    }
}

/// `RealtimeAccessChanges.split`: a change naming more sessions than one message holds, in
/// several, each naming the same person; any other change as it is.
pub(super) fn split(change: AccessChange) -> Vec<AccessChange> {
    match change {
        AccessChange::SessionsEnded {
            user_id,
            session_ids: Some(session_ids),
        } if session_ids.len() > MAX_SESSIONS_PER_MESSAGE => session_ids
            .chunks(MAX_SESSIONS_PER_MESSAGE)
            .map(|part| AccessChange::SessionsEnded {
                user_id: user_id.clone(),
                session_ids: Some(part.to_vec()),
            })
            .collect(),
        change => vec![change],
    }
}

/// What `RealtimeAccessChanges.publish` sends for `change`, announced by the server `origin`:
/// `JSON.stringify({ origin, change })`, the change's names in the order Node's writes give
/// them, and a name with nothing in it left out.
pub(super) fn message(change: &AccessChange, origin: &str) -> String {
    let id = |id: &String| Value::from(id.as_str());
    let (kind, names): (&str, Vec<(&str, Option<Value>)>) = match change {
        AccessChange::PermissionsChanged {
            user_id,
            project_id,
        } => (
            "PermissionsChanged",
            vec![
                ("userId", user_id.as_ref().map(id)),
                ("projectId", project_id.as_ref().map(id)),
            ],
        ),
        AccessChange::AccountChanged { user_id } => {
            ("AccountChanged", vec![("userId", Some(id(user_id)))])
        }
        AccessChange::SessionsEnded {
            user_id,
            session_ids,
        } => (
            "SessionsEnded",
            vec![
                ("userId", user_id.as_ref().map(id)),
                ("sessionIds", session_ids.clone().map(Value::from)),
            ],
        ),
        AccessChange::SignInRulesChanged { project_id } => (
            "SignInRulesChanged",
            vec![("projectId", project_id.as_ref().map(id))],
        ),
        AccessChange::ProjectBlockChanged { project_id } => (
            "ProjectBlockChanged",
            vec![("projectId", Some(id(project_id)))],
        ),
        AccessChange::SessionLengthsChanged => ("SessionLengthsChanged", Vec::new()),
        AccessChange::ProjectUsageChanged { project_id } => (
            "ProjectUsageChanged",
            vec![("projectId", Some(id(project_id)))],
        ),
        AccessChange::MasterApiKeyChanged => ("MasterApiKeyChanged", Vec::new()),
        AccessChange::AllAccessChanged => ("AllAccessChanged", Vec::new()),
    };
    let mut written = format!(r#"{{"kind":"{kind}""#);
    for (name, value) in names {
        if let Some(value) = value {
            written.push_str(&format!(r#","{name}":{value}"#));
        }
    }
    format!(
        r#"{{"origin":{},"change":{written}}}}}"#,
        Value::from(origin)
    )
}
