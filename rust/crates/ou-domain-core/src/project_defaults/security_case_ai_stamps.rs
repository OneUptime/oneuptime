//! Who let OneUptime AI contain on its own. Setting Block addresses, Contain accounts or Contain
//! hosts to On its own takes the authority of a Security Admin, which Project Owners and Admins
//! hold too, and the project keeps who did it and when, as a playbook does for a step saved with
//! Needs Approval off. Block addresses counts as On its own only once somebody is kept for it.

use super::*;
use chrono::{DateTime, SecondsFormat};
use ou_model_hooks::security_playbook::may_turn_off_containment_approval;

/// Who let each kind of containment run on its own, and when.
const STAMPS_COLUMN: &str = "securityCaseAiOnItsOwnStamps";

/// The kinds of containment, as the stamps name them, each with the column that says what
/// OneUptime AI may do of it.
const CONTAINMENT_MODES: [(&str, &str); 3] = [
    ("Edge", "securityCaseAiEdgeMode"),
    ("Accounts", "securityCaseAiAccountsMode"),
    ("Hosts", "securityCaseAiHostsMode"),
];

/// Whether a mode is On its own.
fn is_on_its_own(mode: Option<&Value>) -> bool {
    mode.and_then(Value::as_str) == Some("OnItsOwn")
}

/// The stamps a project has, those that say when (`readSecurityCaseAiOnItsOwnStamps`).
fn stored_stamps(value: Option<&Value>) -> Map<String, Value> {
    CONTAINMENT_MODES
        .iter()
        .filter_map(|(kind, _)| {
            let stamp = value?.get(*kind)?;
            DateTime::parse_from_rfc3339(stamp.get("at")?.as_str()?).ok()?;
            Some(((*kind).to_string(), stamp.clone()))
        })
        .collect()
}

/// Keeps who sets a kind of containment to On its own, and when, in the update that does, and
/// takes it away in one that sets it to anything else
/// (`ProjectService.stampSecurityCaseAiOnItsOwn`). On its own sent again changes nothing, since
/// Terraform sends every value on each apply, unless nobody is kept for it: then it is the
/// confirmation. Asked once the caller may write every column of the update.
pub async fn keep_who_lets_security_case_ai_contain(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let set: Vec<(&str, &str)> = CONTAINMENT_MODES
        .into_iter()
        .filter(|(_, column)| update_by.data.contains_key(*column))
        .collect();
    if set.is_empty() {
        return Ok(());
    }
    let select: Map<String, Value> = ["_id", STAMPS_COLUMN]
        .into_iter()
        .chain(set.iter().map(|(_, column)| *column))
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;
    let project = match projects.as_slice() {
        [] => return Ok(()),
        [project] => project,
        // One project's stamps are written with its own update.
        _ => {
            return Err(DbError::BadData(
                "Change what OneUptime AI may do on security cases one project at a time."
                    .to_string(),
            ))
        }
    };

    let stored = stored_stamps(project.get(STAMPS_COLUMN));
    let mut stamps = stored.clone();
    for (kind, column) in set {
        if !is_on_its_own(update_by.data.get(column)) {
            stamps.remove(kind);
            continue;
        }
        if is_on_its_own(project.get(column)) && stamps.contains_key(kind) {
            continue;
        }
        if !may_turn_off_containment_approval(&update_by.props) {
            return Err(DbError::NotAuthorized(
                "Letting OneUptime AI block addresses, suspend users or isolate hosts without asking takes a Security Admin, a Project Admin or a Project Owner."
                    .to_string(),
            ));
        }
        let mut stamp = Map::new();
        if let Some(user) = update_by.props.user_id.as_deref() {
            stamp.insert("byUserId".to_string(), json!(user));
        }
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        stamp.insert("at".to_string(), json!(now));
        stamps.insert(kind.to_string(), Value::Object(stamp));
    }
    if stamps != stored {
        update_by
            .server_set_columns
            .insert(STAMPS_COLUMN.to_string(), Value::Object(stamps));
    }
    Ok(())
}
