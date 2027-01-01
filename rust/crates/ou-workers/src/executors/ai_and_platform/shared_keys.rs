//! Telling the people concerned of the keys that records share, as releases before this one let them
//! (`ou_db_pg::presented_keys`). What is sent with such a key goes to one of its records, and nobody
//! but their owners knows whether that is the right one, so nothing is changed for them.

use super::*;
use crate::owed_notices::{Notice as _, ProjectOwnersEmail};
use ou_db_pg::metadata::find_table;
use ou_db_pg::owed_notices::take_reader;
use ou_db_pg::presented_keys::{SharedKey, SharingRecord};
use ou_notifications::project_messaging::project_name;
use std::collections::{BTreeMap, BTreeSet};

/// How many keys an email is about. What there are more is in the next one.
const KEYS_IN_AN_EMAIL: usize = 50;

/// How many of a project's records with one key an email names.
const RECORDS_NAMED: usize = 20;

/// Names the records of each of the `shared` keys in the log, and emails the owners of their
/// projects, once for each key: however often the job comes to it, and on however many servers.
pub(super) async fn tell_of_shared_keys(
    deps: &ExecutorDeps,
    shared: &[SharedKey],
) -> Result<(), HandlerError> {
    let mut keys_of: BTreeMap<Uuid, Vec<&SharedKey>> = BTreeMap::new();
    for key in shared {
        log(key);
        let projects: BTreeSet<Uuid> = key.records.iter().map(|one| one.project_id).collect();
        for project_id in projects {
            keys_of.entry(project_id).or_default().push(key);
        }
    }
    let server = deps.public_base_url();
    for (project_id, keys) in keys_of {
        email_owners(&deps.pool, &server, project_id, &keys)
            .await
            .map_err(failed)?;
    }
    Ok(())
}

fn log(key: &SharedKey) {
    let record = |one: &SharingRecord| format!("{} of project {}", one.id, one.project_id);
    let gets_what_is_sent = key.records.iter().find(|one| one.gets_what_is_sent);
    tracing::warn!(
        table = key.column.table,
        column = key.column.column,
        records = ?key.records.iter().map(record).collect::<Vec<_>>(),
        gets_what_is_sent = gets_what_is_sent.map_or_else(|| "none of them".to_string(), record),
        "These records have the same key, as an older release let them. What is sent with it goes to one of them only. The owners of their projects are emailed what to do"
    );
}

/// Writes down what the owners of `project_id` are owed of those `keys` that they were not told of.
async fn email_owners(
    pool: &sqlx::PgPool,
    server: &str,
    project_id: Uuid,
    keys: &[&SharedKey],
) -> Result<(), sqlx::Error> {
    let Some(project) = project_name(pool, project_id).await? else {
        return Ok(());
    };
    let mut transaction = pool.begin().await?;
    let mut untold = Vec::new();
    for key in keys {
        let notice = format!("shared-key:{}", key.key_hash);
        let owners = format!("project:{project_id}");
        if take_reader(&mut *transaction, &notice, &owners).await? {
            untold.push(*key);
        }
    }
    for keys in untold.chunks(KEYS_IN_AN_EMAIL) {
        let first = keys.first().map_or("", |key| key.key_hash.as_str());
        let email = ProjectOwnersEmail {
            project_id,
            subject: format!("Some keys in {project} are used by more than one record"),
            html: text(&project, project_id, server, keys),
        };
        let owed = email.owed(format!("shared-keys:{project_id}:{first}"));
        owed.write_on(&mut transaction).await?;
    }
    transaction.commit().await
}

/// What the owners of `project` are told of the `keys`.
fn text(project: &str, project_id: Uuid, server: &str, keys: &[&SharedKey]) -> String {
    let mut lines = vec![format!(
        "Some monitors, workflows or telemetry ingestion keys in your project \"{project}\" have the same key as another one. Earlier releases of OneUptime allowed that. What is sent with such a key goes to one of them only. Nobody's key was changed, but from now on OneUptime does not let a record take a key that another one has."
    )];
    for key in keys {
        lines.push(String::new());
        lines.extend(lines_of_key(key, project_id, server));
    }
    lines.join("\n")
}

/// The same of one key. Of another project's records it says no more than that there are some.
fn lines_of_key(key: &SharedKey, project_id: Uuid, server: &str) -> Vec<String> {
    let table = find_table(key.column.table);
    let title = table
        .and_then(|table| table.find_column(key.column.column)?.title)
        .unwrap_or(key.column.column);
    let kind = table.map_or(key.column.table, |table| table.singular_name);
    let (ours, others): (Vec<_>, Vec<_>) = key
        .records
        .iter()
        .partition(|record| record.project_id == project_id);

    let mut lines = vec![format!("{title}:")];
    for record in ours.iter().take(RECORDS_NAMED) {
        let archived = if record.is_archived {
            " (archived)"
        } else {
            ""
        };
        let gets = match record.gets_what_is_sent {
            true => "gets what is sent with this key",
            false => "gets nothing that is sent with this key",
        };
        let link = link_to(key.column.table, record, server);
        lines.push(format!(
            "- {kind} \"{}\"{archived} {gets}: {link}",
            record.name
        ));
    }
    let unnamed = ours.len().saturating_sub(RECORDS_NAMED);
    if unnamed > 0 {
        lines.push(format!(
            "- {unnamed} more get nothing that is sent with it."
        ));
    }
    let gets = |records: &[&SharingRecord]| records.iter().any(|record| record.gets_what_is_sent);
    let of_others = match (gets(&ours), gets(&others), others.is_empty()) {
        (true, _, true) => None,
        (true, _, false) => Some(
            "Another project has this key too. Whoever knows it from there can send to you as well.",
        ),
        (false, true, _) => Some(
            "Another project has this key too, and gets what is sent with it: also what your senders send.",
        ),
        (false, false, _) => Some("This key belongs to another project."),
    };
    let what_to_do = match of_others {
        None => "delete those that you do not use, or reset their key. If you use more than one of them, reset the key of each that gets nothing, and give its senders the new one.",
        Some(_) => "reset the key of each record named here, and give its senders the new one.",
    };
    lines.extend(of_others.map(ToString::to_string));
    lines.push(format!("What to do: {what_to_do}"));
    lines
}

/// The page of the Dashboard on which the key of `record` is reset.
fn link_to(table: &str, record: &SharingRecord, server: &str) -> String {
    let SharingRecord { id, project_id, .. } = record;
    match table {
        "Monitor" => format!("{server}/dashboard/{project_id}/monitors/{id}/settings"),
        "Workflow" => format!("{server}/dashboard/{project_id}/workflows/{id}/builder"),
        "Form" => format!("{server}/dashboard/{project_id}/forms/{id}/share"),
        _ => format!("{server}/dashboard/{project_id}/settings/telemetry-ingestion-keys/{id}"),
    }
}
