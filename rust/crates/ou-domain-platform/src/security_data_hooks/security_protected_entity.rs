//! `SecurityProtectedEntity` model hooks (`SecurityProtectedEntityService.ts`): what a project
//! protects is a user, a host, a container, an address, a domain or a file's hash, written one
//! way, and listed once.

use super::common::{id_of, object, select, table, text_of};
use crate::security_protected_entities::{
    normalize_address, normalize_domain, normalize_file_hash, normalize_value,
    PROTECTED_ENTITY_TYPES, PROTECTED_ENTITY_VALUE_MAX_LENGTH,
};
use crate::security_signals::entities::{
    ENTITY_CONTAINER, ENTITY_DOMAIN, ENTITY_FILE_HASH, ENTITY_IP_ADDRESS,
};
use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, PgRow,
    UpdateBy,
};
use ou_model_hooks::js;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// The most entries of a project read.
const LIMIT_PER_PROJECT: u32 = 10_000;

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// What an entry protects (`readType`).
fn read_type(value: Option<&Value>) -> Result<&'static str, DbError> {
    value
        .and_then(Value::as_str)
        .and_then(|kind| PROTECTED_ENTITY_TYPES.into_iter().find(|known| *known == kind))
        .ok_or_else(|| {
            bad_data("Choose what to protect: a User, a Host, a Container, an IP Address, a Domain or a File Hash. Containment acts on nothing else.")
        })
}

/// The value of an entry of the kind `entity_type`, as the list keeps it (`readValue`).
fn read_value(value: Option<&Value>, entity_type: &str) -> Result<String, DbError> {
    let text = normalize_value(value.and_then(Value::as_str).unwrap_or_default());
    match entity_type {
        ENTITY_IP_ADDRESS => normalize_address(&text).ok_or_else(|| {
            bad_data("Enter an IPv4 or IPv6 address to protect, such as 203.0.113.7, or a range written as an address and a length, such as 203.0.113.0/24.")
        }),
        ENTITY_DOMAIN => normalize_domain(&text).ok_or_else(|| {
            bad_data("Enter a domain to protect, such as example.com, or *. and a domain, such as *.example.com, to protect every name under it.")
        }),
        ENTITY_FILE_HASH => normalize_file_hash(&text).ok_or_else(|| {
            bad_data("Enter the file's MD5, SHA-1 or SHA-256 hash to protect it.")
        }),
        ENTITY_CONTAINER if text.is_empty() => Err(bad_data(
            "Enter the container or pod name to protect, such as kube-system/*.",
        )),
        _ if text.is_empty() => Err(bad_data(
            "Enter the user's sign-in name or the host's name to protect.",
        )),
        _ if js::length(&text) > PROTECTED_ENTITY_VALUE_MAX_LENGTH => Err(bad_data(format!(
            "A protected value is at most {PROTECTED_ENTITY_VALUE_MAX_LENGTH} characters."
        ))),
        _ => Ok(text),
    }
}

/// Refuses a value the project protects already, whatever its case (`assertNotListed`).
async fn assert_not_listed(
    ctx: HookContext<'_>,
    project_id: &str,
    entity_type: &str,
    value: &str,
    except_id: Option<&str>,
) -> Result<(), DbError> {
    let listed = ctx
        .service
        .find_by(
            table("SecurityProtectedEntity")?,
            object([
                ("projectId", json!(project_id)),
                ("entityType", json!(entity_type)),
            ]),
            Some(&select(&["_id", "value"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let wanted = value.to_lowercase();
    let is_listed = listed.rows.iter().any(|row| {
        text_of(row, "value").unwrap_or_default().to_lowercase() == wanted
            && id_of(row, "_id").as_deref() != except_id
    });
    if is_listed {
        return Err(bad_data(format!(
            "{entity_type} \"{value}\" is already protected."
        )));
    }
    Ok(())
}

/// An entry as an update leaves it.
struct Written {
    id: Option<String>,
    project_id: String,
    entity_type: &'static str,
    value: String,
    is_respelled: bool,
}

/// Model hooks for `SecurityProtectedEntity` (`SecurityProtectedEntityService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityProtectedEntityHooks;

#[async_trait]
impl ModelHooks for SecurityProtectedEntityHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let project_id = id_of(data, "projectId")
            .ok_or_else(|| bad_data("A protected entity needs a project."))?;
        let entity_type = read_type(data.get("entityType"))?;
        let value = read_value(data.get("value"), entity_type)?;
        assert_not_listed(ctx, &project_id, entity_type, &value, None).await?;
        data.insert("entityType".to_string(), json!(entity_type));
        data.insert("value".to_string(), json!(value));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let writes = |data: &PgRow, column: &str| data.contains_key(column);
        if !writes(&update_by.data, "entityType") && !writes(&update_by.data, "value") {
            return Ok(OnUpdate::new(update_by));
        }
        let new_type = match update_by.data.get("entityType") {
            Some(kind) => Some(read_type(Some(kind))?),
            None => None,
        };
        let new_value = update_by.data.get("value").cloned();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "projectId", "entityType", "value"]),
            )
            .await?;
        let mut written = Vec::new();
        for row in &rows {
            let Some(project_id) = id_of(row, "projectId") else {
                continue;
            };
            let entity_type = match new_type {
                Some(entity_type) => entity_type,
                None => read_type(row.get("entityType"))?,
            };
            let value = read_value(new_value.as_ref().or_else(|| row.get("value")), entity_type)?;
            written.push(Written {
                id: id_of(row, "_id"),
                project_id,
                entity_type,
                is_respelled: text_of(row, "value") != Some(value.as_str()),
                value,
            });
        }
        if new_value.is_some() {
            let values: BTreeSet<&str> = written.iter().map(|entry| entry.value.as_str()).collect();
            if values.len() > 1 {
                return Err(bad_data("Change the value of one protected entity at a time: it reads differently as a user, a host and an IP address."));
            }
            let kinds: BTreeSet<&str> = written.iter().map(|entry| entry.entity_type).collect();
            if let Some(first) = written.first() {
                if kinds.len() < written.len() {
                    return Err(bad_data(format!(
                        "{} \"{}\" can be protected only once. Change one protected entity's value at a time.",
                        first.entity_type, first.value
                    )));
                }
                update_by
                    .data
                    .insert("value".to_string(), json!(first.value));
            }
        } else {
            let mut respelled = written.iter().filter(|entry| entry.is_respelled);
            if let Some(entry) = respelled.next() {
                if written.len() > 1 {
                    return Err(bad_data(
                        "Change the kind of one protected entity at a time.",
                    ));
                }
                update_by
                    .data
                    .insert("value".to_string(), json!(entry.value));
            }
        }
        for entry in &written {
            assert_not_listed(
                ctx,
                &entry.project_id,
                entry.entity_type,
                &entry.value,
                entry.id.as_deref(),
            )
            .await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(kind: &str, text: &str) -> Result<String, String> {
        read_value(Some(&json!(text)), kind).map_err(|error| error.to_string())
    }

    #[test]
    fn a_value_is_read_as_its_kind() {
        assert_eq!(value("User", " svc-** "), Ok("svc-*".to_string()));
        assert_eq!(
            value("IP Address", "203.0.113.9/24"),
            Ok("203.0.113.0/24".to_string())
        );
        assert_eq!(
            value("Domain", "Example.com"),
            Ok("example.com".to_string())
        );
        for (kind, text, says) in [
            ("User", " ", "Enter the user's sign-in name"),
            ("Container", "", "Enter the container or pod name"),
            ("IP Address", "office", "Enter an IPv4 or IPv6 address"),
            ("Domain", "a b", "Enter a domain to protect"),
            ("File Hash", "abc", "MD5, SHA-1 or SHA-256"),
            ("Host", &"h".repeat(501), "at most 500 characters"),
        ] {
            let refused = value(kind, text).err().unwrap_or_default();
            assert!(refused.contains(says), "{kind}: {refused}");
        }
        assert!(read_type(Some(&json!("Process"))).is_err());
        assert!(matches!(read_type(Some(&json!("Host"))), Ok("Host")));
    }
}
