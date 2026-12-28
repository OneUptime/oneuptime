//! A name held unique in a project, refused in the words of the table that holds it (Node's
//! `Server/Utils/Database/UniqueNameInProject.ts` and `Types/Database/UniqueName.ts`).
//!
//! Two names are one when they read the same once each run of white space is one space, the
//! ends are trimmed and the case is let go ([`name_key`]). A create or a rename onto a name
//! another record of the project has is refused with the table's own sentence, or with where to
//! unarchive the archived one that has it; several records renamed to one name at once are
//! refused too. OneUptime's own writes are trusted. A record given its own name again is no
//! rename.
//!
//! [`register_unique_name_hooks`] holds teams, on-call policies and on-call schedules to it,
//! beside the hooks their own crates register.

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    PgHookRegistry, PgRow, TakenBy, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// One of the white space characters a run of is one space (`NAME_WHITE_SPACE_CHARACTERS`):
/// JavaScript's own white space and line ends.
fn is_name_white_space(c: char) -> bool {
    matches!(
        c as u32,
        0x09..=0x0d
            | 0x20
            | 0xa0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
            | 0xfeff
    )
}

/// `normalizeName`: each run of white space one space, the ends trimmed.
pub fn normalize_name(name: &str) -> String {
    let mut normalized = String::with_capacity(name.len());
    let mut in_run = false;
    for c in name.chars() {
        if is_name_white_space(c) {
            if !in_run {
                normalized.push(' ');
            }
            in_run = true;
        } else {
            normalized.push(c);
            in_run = false;
        }
    }
    js::trim(&normalized).to_string()
}

/// `getNameKey`: what two names that are one share.
pub fn name_key(name: &str) -> String {
    normalize_name(name).to_lowercase()
}

/// How a table refuses a name taken in its project (`UniqueNameRules`).
#[derive(Debug, Clone, Copy)]
pub struct UniqueNameRules {
    /// The table's sentence for a name taken, given the name as it reads
    /// (`getNameTakenRefusalText(takenRefusal, name)`).
    pub taken: fn(&str) -> String,
    /// The sentence for a name only an archived record has, of a table that archives: where to
    /// unarchive it (`describeClash`).
    pub taken_by_archived: Option<fn(&str) -> String>,
    /// Why several records cannot be renamed to one name at once (`renamedTogetherRefusal`).
    pub renamed_together: &'static str,
}

/// `TeamService`'s rules.
const TEAM_NAME_RULES: UniqueNameRules = UniqueNameRules {
    taken: |name| {
        format!("There is already a team called {name} in this project. Pick another name.")
    },
    taken_by_archived: None,
    renamed_together: "Several teams cannot be given one name. Rename one team at a time.",
};

/// `OnCallDutyPolicyService`'s rules.
const ON_CALL_POLICY_NAME_RULES: UniqueNameRules = UniqueNameRules {
    taken: |name| {
        format!(
            "There is already an on-call policy called {name} in this project. Pick another name."
        )
    },
    taken_by_archived: Some(|name| {
        format!("There is already an archived on-call policy called {name} in this project. Unarchive it from On-Call > Advanced > Archived Policies, or pick another name.")
    }),
    renamed_together:
        "Several on-call policies cannot be given one name. Rename one policy at a time.",
};

/// `OnCallDutyPolicyScheduleService`'s rules.
const ON_CALL_SCHEDULE_NAME_RULES: UniqueNameRules = UniqueNameRules {
    taken: |name| {
        format!("There is already an on-call schedule called {name} in this project. Pick another name.")
    },
    taken_by_archived: None,
    renamed_together:
        "Several on-call schedules cannot be given one name. Rename one schedule at a time.",
};

/// The tables whose names are held unique by hooks of this module alone.
pub(crate) const UNIQUE_NAME_TABLES: [(&str, UniqueNameRules); 3] = [
    ("Team", TEAM_NAME_RULES),
    ("OnCallDutyPolicy", ON_CALL_POLICY_NAME_RULES),
    ("OnCallDutyPolicySchedule", ON_CALL_SCHEDULE_NAME_RULES),
];

/// Registers the hooks of [`UNIQUE_NAME_TABLES`].
pub fn register_unique_name_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    for (table, rules) in UNIQUE_NAME_TABLES {
        registry.register_additional(table, Arc::new(UniqueNameHooks { rules }))?;
    }
    Ok(())
}

/// Holds a table's name unique in its project, once the caller may make the write.
struct UniqueNameHooks {
    rules: UniqueNameRules,
}

#[async_trait]
impl ModelHooks for UniqueNameHooks {
    async fn on_before_create_unique_check(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        refuse_create_clash(&ctx, create_by, &self.rules).await
    }

    async fn on_before_update_unique_check(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        refuse_rename_clash(&ctx, update_by, &self.rules).await
    }
}

fn text<'a>(row: &'a PgRow, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

fn is_archived(row: &PgRow) -> bool {
    row.get("isArchived")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn columns(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// The project's record that has `name` (`QueryHelper.findWithSameName`), other than
/// `except_id`: one in service before one archived when the table archives
/// (`clashSort: { isArchived: Ascending }`). Read as OneUptime itself.
pub async fn find_namesake(
    ctx: &HookContext<'_>,
    project_id: &str,
    name: &str,
    except_id: Option<&str>,
    archives: bool,
) -> Result<Option<PgRow>, DbError> {
    let key = name_key(name);
    if key.is_empty() {
        return Ok(None);
    }
    let mut select = columns(&["_id", "name"]);
    if archives {
        select.insert("isArchived".to_string(), Value::Bool(true));
    }
    let found = ctx
        .service
        .find_by(
            ctx.table,
            Map::from_iter([("projectId".to_string(), json!(project_id))]),
            Some(&select),
            None,
            0,
            ou_wire::LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let mut namesakes: Vec<PgRow> = found
        .rows
        .into_iter()
        .filter(|row| except_id != Some(text(row, "_id")) && name_key(text(row, "name")) == key)
        .collect();
    namesakes.sort_by_key(is_archived);
    Ok(namesakes.into_iter().next())
}

/// `NameTakenBy.getHolder` of a namesake: whether it is archived, and its id where the caller
/// may read it.
pub async fn holder_of(
    ctx: &HookContext<'_>,
    namesake: &PgRow,
    props: &InteractionProps,
) -> TakenBy {
    ctx.service
        .taken_by(
            ctx.table,
            Some(text(namesake, "_id")).filter(|id| !id.is_empty()),
            is_archived(namesake),
            props,
        )
        .await
}

/// `UniqueNameInProject.refuseCreateClash`: a new record is refused a name another record of its
/// project has, in the table's words. OneUptime's own writes are trusted.
async fn refuse_create_clash(
    ctx: &HookContext<'_>,
    create_by: &CreateBy,
    rules: &UniqueNameRules,
) -> Result<(), DbError> {
    if create_by.props.is_root {
        return Ok(());
    }
    let project_id =
        relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?
            .or_else(|| create_by.props.normalized_tenant_id());
    match project_id {
        Some(project_id) => {
            let name = text(&create_by.data, "name");
            refuse_if_taken(ctx, rules, &project_id, name, None, &create_by.props).await
        }
        None => Ok(()),
    }
}

/// Refuses `name` when another record of the project has it, `except_id` aside
/// (`UniqueNameInProject.refuseIfTaken`).
async fn refuse_if_taken(
    ctx: &HookContext<'_>,
    rules: &UniqueNameRules,
    project_id: &str,
    name: &str,
    except_id: Option<&str>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let archives = rules.taken_by_archived.is_some();
    let Some(namesake) = find_namesake(ctx, project_id, name, except_id, archives).await? else {
        return Ok(());
    };
    let sentence = rules
        .taken_by_archived
        .filter(|_| is_archived(&namesake))
        .unwrap_or(rules.taken);
    Err(DbError::NameTaken {
        message: sentence(&normalize_name(name)),
        key_columns: vec!["projectId".to_string(), "name".to_string()],
        constraint: None,
        taken_by: Some(Box::new(holder_of(ctx, &namesake, props).await)),
    })
}

/// `UniqueNameInProject.refuseRenameClash`: an update that renames one record onto a name
/// another record of its project has is refused in the table's words; one that renames several
/// to one name is refused too. Only the rows the caller may write are read, and the update is
/// held to them. OneUptime's own writes are trusted.
pub async fn refuse_rename_clash(
    ctx: &HookContext<'_>,
    update_by: &mut UpdateBy,
    rules: &UniqueNameRules,
) -> Result<(), DbError> {
    if update_by.props.is_root {
        return Ok(());
    }
    let Some(name) = update_by
        .data
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(());
    };
    let key = name_key(&name);
    if key.is_empty() {
        return Ok(());
    }
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(
            ctx.table,
            update_by,
            &columns(&["_id", "projectId", "name"]),
        )
        .await?;
    let renamed: Vec<&PgRow> = rows
        .iter()
        .filter(|row| name_key(text(row, "name")) != key)
        .collect();
    let row = match renamed.as_slice() {
        [] => return Ok(()),
        [row] => *row,
        _ => return Err(DbError::BadData(rules.renamed_together.to_string())),
    };
    let Some(project_id) = row.get("projectId").and_then(relation_id::read) else {
        return Ok(());
    };
    let row_id = text(row, "_id");
    refuse_if_taken(
        ctx,
        rules,
        &project_id,
        &name,
        Some(row_id),
        &update_by.props,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_one_once_their_white_space_and_case_are_let_go() {
        assert_eq!(
            normalize_name("  Prod \t\n  West\u{a0}\u{2003}1 "),
            "Prod West 1"
        );
        assert_eq!(name_key("PROD  west"), name_key("prod west"));
        assert_ne!(name_key("prod-west"), name_key("prod west"));
        assert_eq!(name_key(" \u{feff} "), "");
    }
}
