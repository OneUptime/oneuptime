//! What a master admin changed in the server settings, for OneUptime
//! Health's change log (`InstanceChangeEvent`, kind `settings-changed`), as
//! the Node release's `InstanceChangeRecorder.rememberSettingsBefore` and
//! `recordSettingsSaved` wrote it (`Server/Utils/InstanceHealth/InstanceChangeRecorder.ts`).
//!
//! Each save by a person - a master admin, or the master API key acting as
//! one - records the names of the fields whose values it changed, and who
//! saved them. The values are read as the server stores them before the
//! save and after it and compared by their SHA-256, in memory, for the
//! length of the save: no value is kept. A save that changed nothing - a
//! form sends every field it shows - is not recorded, nor is a write by the
//! server itself, which has no person. Should either read fail, every
//! setting the save wrote is named: it was saved.
//!
//! Never fails a save, and holds nothing up: a change that cannot be written
//! is logged and left out.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ou_db_pg::instance_change_events::{write_instance_change_event, InstanceChangeEventToWrite};
use ou_db_pg::{HookContext, InteractionProps, PgRow, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tracing::warn;
use uuid::Uuid;

/// A save of the server settings (`InstanceChangeKind.SettingsChanged`).
pub const SETTINGS_CHANGED: &str = "settings-changed";

/// The most names one change keeps (`INSTANCE_CHANGE_MAX_NAMES`).
pub const INSTANCE_CHANGE_MAX_NAMES: usize = 100;

/// Columns every record has: no setting (`NOT_SETTINGS`).
const NOT_SETTINGS: [&str; 14] = [
    "_id",
    "id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "createdByUserId",
    "createdByActorType",
    "createdByActorId",
    "lastModifiedAt",
    "lastModifiedByUserId",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "deletedByUserId",
];

/// The settings a save writes, each by the SHA-256 of its value before it:
/// what the update's first hook hands on to its last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsBefore {
    /// The settings it writes.
    pub written: Vec<String>,
    /// Their values before it, compared by; `None` when they could not be read.
    pub before: Option<BTreeMap<String, String>>,
}

/// The settings a save writes (`getSettingsWritten`): the columns of
/// `table` it gives a value, every record's own columns left out.
pub fn settings_written(table: &PgTableDescriptor, data: &PgRow) -> Vec<String> {
    data.keys()
        .filter(|name| !NOT_SETTINGS.contains(&name.as_str()) && table.find_column(name).is_some())
        .cloned()
        .collect()
}

/// A value as compared (`toComparable`): the SHA-256 of its text, so two
/// values that are the same compare the same, and a secret's is never held
/// in the clear.
pub fn comparable(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => "null".to_string(),
        Some(value) => value.to_string(),
    };
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The names a change keeps (`getInstanceChangeNames`): each once, trimmed,
/// in order, at most [`INSTANCE_CHANGE_MAX_NAMES`].
pub fn instance_change_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        let trimmed = name.trim();
        if trimmed.is_empty() || kept.iter().any(|kept| kept == trimmed) {
            continue;
        }
        if kept.len() >= INSTANCE_CHANGE_MAX_NAMES {
            break;
        }
        kept.push(trimmed.to_string());
    }
    kept
}

/// The change log's sentence for a save (`getInstanceChangeSummary` for
/// `settings-changed`).
pub fn settings_changed_summary(field_names: &[String]) -> String {
    format!("Server settings saved: {}.", field_names.join(", "))
}

/// A field as the change log names it (`toField`): its name, and its title
/// as the server's settings name it, or its name.
pub fn field_of(table: &PgTableDescriptor, name: &str) -> Value {
    let title = table
        .find_column(name)
        .and_then(|column| column.title)
        .unwrap_or(name);
    json!({ "name": name, "title": title })
}

/// The settings that changed: those whose values differ, or every one
/// written when either read failed.
pub fn settings_changed(
    written: &[String],
    before: Option<&BTreeMap<String, String>>,
    after: Option<&BTreeMap<String, String>>,
) -> Vec<String> {
    instance_change_names(
        written
            .iter()
            .filter(|name| match (before, after) {
                (Some(before), Some(after)) => before.get(*name) != after.get(*name),
                _ => true,
            })
            .map(String::as_str),
    )
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn comparable_row(row: &PgRow, names: &[String]) -> BTreeMap<String, String> {
    names
        .iter()
        .map(|name| (name.clone(), comparable(row.get(name))))
        .collect()
}

fn select_of(names: &[String]) -> Map<String, Value> {
    names
        .iter()
        .map(|name| (name.clone(), Value::Bool(true)))
        .collect()
}

/// The settings `update_by` writes, as they are before it
/// (`rememberSettingsBefore`): only for a save someone made.
pub async fn remember_settings_before(
    ctx: HookContext<'_>,
    update_by: &UpdateBy,
) -> Option<SettingsBefore> {
    update_by.props.user_id.as_ref()?;
    let written = settings_written(ctx.table, &update_by.data);
    if written.is_empty() {
        return None;
    }
    let before = match ctx
        .service
        .find_by(
            ctx.table,
            update_by.query.clone(),
            Some(&select_of(&written)),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await
    {
        Ok(found) => found.rows.first().map(|row| comparable_row(row, &written)),
        Err(err) => {
            warn!("OneUptime Health could not read the server settings before a save: {err}");
            None
        }
    };
    Some(SettingsBefore { written, before })
}

/// Who saved, and what: the change to write (`recordSettingsSaved`), or
/// `None` when the save changed nothing.
pub fn settings_changed_event(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    changed: &[String],
    app_version: &str,
    now: DateTime<Utc>,
) -> Option<InstanceChangeEventToWrite> {
    if changed.is_empty() {
        return None;
    }
    let mut metadata = Map::new();
    metadata.insert(
        "fields".to_string(),
        Value::Array(changed.iter().map(|name| field_of(table, name)).collect()),
    );
    if let Some(credential) = props
        .api_key_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        metadata.insert(
            "credential".to_string(),
            Value::String(credential.to_string()),
        );
    }
    Some(InstanceChangeEventToWrite {
        kind: SETTINGS_CHANGED.to_string(),
        occurred_at: now,
        app_version: Some(app_version.to_string()),
        actor_user_id: props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
        summary: settings_changed_summary(changed),
        metadata: Some(Value::Object(metadata)),
        dedupe_key: None,
    })
}

/// Records what a save someone made changed (`recordSettingsSaved`): the
/// settings of the first row it wrote, read again and compared with
/// `remembered`.
pub async fn record_settings_saved(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    props: &InteractionProps,
    remembered: Option<SettingsBefore>,
    written_row_ids: &[Uuid],
    app_version: &str,
) {
    let (Some(remembered), Some(row_id)) = (remembered, written_row_ids.first()) else {
        return;
    };
    let after = if remembered.before.is_some() {
        match ctx
            .service
            .find_one_by_id(
                ctx.table,
                *row_id,
                Some(&select_of(&remembered.written)),
                &root_no_hooks(),
            )
            .await
        {
            Ok(row) => row.map(|row| comparable_row(&row, &remembered.written)),
            Err(err) => {
                warn!("OneUptime Health could not read the server settings after a save: {err}");
                None
            }
        }
    } else {
        None
    };
    let changed = settings_changed(
        &remembered.written,
        remembered.before.as_ref(),
        after.as_ref(),
    );
    let Some(event) = settings_changed_event(ctx.table, props, &changed, app_version, Utc::now())
    else {
        return;
    };
    let Some(pool) = pool else {
        return;
    };
    if let Err(err) = write_instance_change_event(pool, &event).await {
        warn!("OneUptime Health could not record a save of the server settings: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_schema_ir::find_pg_table;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    /// The settings a save writes, compared and named as Node's recorder
    /// compared and named them.
    #[test]
    fn a_save_is_named_by_the_settings_it_changed() -> Result<(), String> {
        let table = find_pg_table("GlobalConfig").ok_or("no GlobalConfig")?;
        let data = row(json!({
            "_id": "x", "version": 2, "updatedAt": "now",
            "smtpHost": "mail.example.com", "smtpPort": 587, "notAColumn": true,
            "smtpPassword": null,
        }));
        let mut written = settings_written(table, &data);
        written.sort();
        assert_eq!(written, ["smtpHost", "smtpPassword", "smtpPort"]);

        assert_eq!(comparable(None), comparable(Some(&Value::Null)));
        assert_ne!(comparable(Some(&json!("1"))), comparable(Some(&json!(1))));
        assert_eq!(comparable(Some(&json!("secret"))).len(), 64);

        let before = comparable_row(
            &row(json!({ "smtpHost": "old", "smtpPort": 587 })),
            &written,
        );
        let after = comparable_row(
            &row(json!({ "smtpHost": "mail.example.com", "smtpPort": 587, "smtpPassword": null })),
            &written,
        );
        assert_eq!(
            settings_changed(&written, Some(&before), Some(&after)),
            ["smtpHost"]
        );
        assert_eq!(
            settings_changed(&written, Some(&before), Some(&before)),
            Vec::<String>::new()
        );
        assert_eq!(settings_changed(&written, None, Some(&after)), written);

        assert_eq!(
            instance_change_names([" a ", "b", "a", "", "c"]),
            ["a", "b", "c"]
        );
        let many: Vec<String> = (0..150).map(|n| format!("s{n}")).collect();
        assert_eq!(
            instance_change_names(many.iter().map(String::as_str)).len(),
            INSTANCE_CHANGE_MAX_NAMES
        );

        let mut props =
            InteractionProps::master_admin(Some("33333333-3333-4333-8333-333333333333"));
        props.api_key_name = Some("Terraform".to_string());
        let now = Utc::now();
        let event = settings_changed_event(table, &props, &["smtpHost".to_string()], "18.8.0", now)
            .ok_or("expected an event")?;
        assert_eq!(event.kind, "settings-changed");
        assert_eq!(event.summary, "Server settings saved: smtpHost.");
        assert_eq!(event.app_version.as_deref(), Some("18.8.0"));
        assert_eq!(
            event.actor_user_id.map(|id| id.to_string()).as_deref(),
            Some("33333333-3333-4333-8333-333333333333")
        );
        let title = table
            .find_column("smtpHost")
            .and_then(|column| column.title)
            .unwrap_or("smtpHost");
        assert_eq!(
            event.metadata,
            Some(json!({
                "fields": [{ "name": "smtpHost", "title": title }],
                "credential": "Terraform",
            }))
        );
        assert_eq!(
            settings_changed_event(table, &props, &[], "18.8.0", now),
            None
        );
        Ok(())
    }
}
