//! Address Names (Network > Settings, and "Name this address" on a Traffic page), as Node's
//! `NetworkAddressNameService` checks them when they are saved, so what is stored is what a
//! page can match:
//!
//! - the address is one IP address or a subnet, kept as `NetworkAddressBlockUtil` writes it
//!   ("2001:DB8::5" is "2001:db8::5", "10.18.167.35/24" is "10.18.167.0/24"); anything else - a
//!   host name, a range with a dash, a port - is refused with what to write instead;
//! - the name is one line of text (`NetworkAddressNameUtil.cleanName`);
//! - each address or subnet is named once in a project; a second name for it says which name
//!   it already has.

use crate::security_data_hooks::network_address_block;
use async_trait::async_trait;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    OnUpdate, PgHookRegistry, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// `ADDRESS_NAME_ADDRESS_REQUIRED_MESSAGE`.
pub const ADDRESS_NAME_ADDRESS_REQUIRED_MESSAGE: &str =
    "Enter the IP address or subnet to name, like 10.0.0.5 or 10.18.167.0/24.";
/// `ADDRESS_NAME_ADDRESS_INVALID_MESSAGE`.
pub const ADDRESS_NAME_ADDRESS_INVALID_MESSAGE: &str = "That is not an IP address or a subnet. Enter one address, like 10.0.0.5 or 2001:db8::5, or a subnet, like 10.18.167.0/24.";
/// `ADDRESS_NAME_NAME_REQUIRED_MESSAGE`.
pub const ADDRESS_NAME_NAME_REQUIRED_MESSAGE: &str = "Enter a name for the address.";
/// `ADDRESS_NAME_ONE_ROW_MESSAGE`.
pub const ADDRESS_NAME_ONE_ROW_MESSAGE: &str =
    "An address or subnet has one name. Change the address of one Address Name at a time.";

/// `MAX_NETWORK_ADDRESS_NAME_LENGTH`, in characters.
const MAX_NETWORK_ADDRESS_NAME_LENGTH: usize = 100;

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// `readAddress`: an address or subnet as it is kept, or the refusal that says what to write.
pub fn read_address(value: Option<&Value>) -> Result<String, DbError> {
    match value {
        None | Some(Value::Null) => Err(DbError::BadData(
            ADDRESS_NAME_ADDRESS_REQUIRED_MESSAGE.to_string(),
        )),
        Some(Value::String(text)) if text.is_empty() => Err(DbError::BadData(
            ADDRESS_NAME_ADDRESS_REQUIRED_MESSAGE.to_string(),
        )),
        Some(Value::String(text)) => network_address_block::parse(text)
            .map(|block| block.text)
            .ok_or_else(|| DbError::BadData(ADDRESS_NAME_ADDRESS_INVALID_MESSAGE.to_string())),
        Some(_) => Err(DbError::BadData(
            ADDRESS_NAME_ADDRESS_INVALID_MESSAGE.to_string(),
        )),
    }
}

/// `isUnwantedCharacter`: control characters, zero-width ones and those that reorder text.
fn is_unwanted(c: char) -> bool {
    let code = u32::from(c);
    code < 0x20
        || (0x7f..=0x9f).contains(&code)
        || (0x200b..=0x200f).contains(&code)
        || (0x202a..=0x202e).contains(&code)
        || (0x2066..=0x2069).contains(&code)
        || code == 0xfeff
}

/// `NetworkAddressNameUtil.cleanName`: one line, trimmed, runs of white space as one space,
/// nothing that is not text, at most 100 characters; `None` when nothing is left.
pub fn clean_name(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let mut cleaned = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{a0}') {
            pending_space = !cleaned.is_empty();
            continue;
        }
        if is_unwanted(c) {
            continue;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        cleaned.push(c);
    }
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.chars().count() > MAX_NETWORK_ADDRESS_NAME_LENGTH {
        let cut: String = cleaned
            .chars()
            .take(MAX_NETWORK_ADDRESS_NAME_LENGTH)
            .collect();
        return Some(ou_model_hooks::js::trim(&cut).to_string());
    }
    Some(cleaned)
}

/// `readName`.
fn read_name(value: Option<&Value>) -> Result<String, DbError> {
    clean_name(value)
        .ok_or_else(|| DbError::BadData(ADDRESS_NAME_NAME_REQUIRED_MESSAGE.to_string()))
}

/// `assertNotNamedYet`: a second name for an address the project already named is refused with
/// the name it has - read as OneUptime, so the answer is the same whoever asks - with the code a
/// program tells a taken value by.
async fn assert_not_named_yet(
    ctx: HookContext<'_>,
    project: Option<&str>,
    address: &str,
    except: Option<&str>,
) -> Result<(), DbError> {
    let Some(project) = project else {
        return Ok(());
    };
    let query = json!({ "projectId": project, "address": address });
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("name".to_string(), Value::Bool(true)),
    ]);
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    let Some(existing) = found.rows.first() else {
        return Ok(());
    };
    let existing_id = existing.get("_id").and_then(relation_id::read);
    let is_the_row_itself = except.is_some_and(|except| {
        existing_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(except))
    });
    if is_the_row_itself {
        return Ok(());
    }
    let name = existing
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Err(DbError::ValueTaken {
        message: format!("{address} already has a name: {name}. Change that one instead."),
        key_columns: Vec::new(),
        constraint: None,
        field: Some("address".to_string()),
        taken_by: None,
    })
}

/// The hooks of `NetworkAddressName`.
#[derive(Debug, Default)]
pub struct NetworkAddressNameHooks;

#[async_trait]
impl ModelHooks for NetworkAddressNameHooks {
    /// An address is named once here, in these words (`getUniqueColumnsCheckedOnUpdate`).
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        vec!["address"]
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let address = read_address(create_by.data.get("address"))?;
        let name = read_name(create_by.data.get("name"))?;
        create_by
            .data
            .insert("address".to_string(), Value::String(address.clone()));
        create_by
            .data
            .insert("name".to_string(), Value::String(name));
        let project = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());
        assert_not_named_yet(ctx, project.as_deref(), &address, None).await?;
        Ok(OnCreate::new(create_by))
    }

    /// An edit is checked the way a new name is, and only what it changes: the address it
    /// moves to must not be named already, and two rows moved to one address would name it twice.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("name") {
            let name = read_name(update_by.data.get("name"))?;
            update_by
                .data
                .insert("name".to_string(), Value::String(name));
        }
        if update_by.data.contains_key("address") {
            let address = read_address(update_by.data.get("address"))?;
            update_by
                .data
                .insert("address".to_string(), Value::String(address.clone()));
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
            ]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if rows.len() > 1 {
                return Err(DbError::BadData(ADDRESS_NAME_ONE_ROW_MESSAGE.to_string()));
            }
            if let Some(row) = rows.first() {
                let project = row
                    .get("projectId")
                    .and_then(relation_id::read)
                    .or_else(|| update_by.props.normalized_tenant_id());
                let id = row.get("_id").and_then(relation_id::read);
                assert_not_named_yet(ctx, project.as_deref(), &address, id.as_deref()).await?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers the Address Names' hooks.
pub fn register_network_address_name_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register("NetworkAddressName", Arc::new(NetworkAddressNameHooks))
}
