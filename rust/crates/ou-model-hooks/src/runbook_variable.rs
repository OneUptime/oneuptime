//! The hooks of a runbook variable (`RunbookVariableService`): what a write may hold.
//!
//! - A name steps can write, as `{{global.variables.NAME}}` reads it, unique among the
//!   project's global variables or the runbook's own, after a rename too.
//! - A secret's value is in `secretValue`, never in `value`, and a secret has one; a plain
//!   variable's is in `value`. What a variable is stays as it was made.
//! - Only a secret lists the Runners it reaches: a plain variable reaches every Runner of its
//!   project, so what a form sends for those is left out of it.
//! - A secret is never assigned to the Runner the Kubernetes agent chart registers, whose
//!   identity is issued with the project's telemetry ingestion key.

use crate::archivable_value_guard::same_text;
use crate::column_value::to_stored_boolean;
use crate::feed::{columns, is_uuid};
use crate::js;
use crate::runner::is_kubernetes_agent_runner_row;
use async_trait::async_trait;
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};

/// The longest name (`RUNBOOK_VARIABLE_NAME_MAX_LENGTH`).
const MAX_NAME_LENGTH: usize = 100;

/// `RUNBOOK_VARIABLE_NAME_RULE`.
pub const NAME_RULE: &str = "A variable's name uses letters, numbers, hyphens (-) and underscores (_) only, up to 100 characters.";
/// A secret sent as a plain value.
pub const SECRET_IN_VALUE: &str = "A secret variable keeps its value in Secret Value, which is encrypted and never read back, not in Value.";
/// A secret of nothing.
pub const SECRET_NEEDS_A_VALUE: &str = "A secret variable needs a value.";
/// A plain variable sent as a secret.
pub const NOT_A_SECRET: &str =
    "Only a secret variable has a Secret Value. Turn Secret on, or put the value in Value.";
/// A plain variable of nothing.
pub const NEEDS_A_VALUE: &str = "A variable needs a value.";

/// What only a secret says: the Runners it reaches, and whether global Runners may use it.
const WHO_MAY_USE_IT: [&str; 2] = ["runners", "isAvailableToGlobalRunners"];

fn refuse<T>(message: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(message.into()))
}

/// Nothing, or text of white space alone.
fn is_blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => js::trim(text).is_empty(),
        Some(_) => false,
    }
}

/// A name as it is kept: trimmed, and one a step can write (`isValidRunbookVariableName`).
fn read_name(name: Option<&Value>) -> Result<String, DbError> {
    let name = js::trim(name.and_then(Value::as_str).unwrap_or_default());
    let is_one = !name.is_empty()
        && name.len() <= MAX_NAME_LENGTH
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if is_one {
        Ok(name.to_string())
    } else {
        refuse(NAME_RULE)
    }
}

/// The ids a list of Runners names, however each is written (`readRunnerIds`).
fn runner_ids(runners: Option<&Value>) -> Vec<String> {
    runners
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .filter(|id| is_uuid(id))
        .collect()
}

/// Refuses a secret for the Kubernetes agent's Runner (`assertNoKubernetesAgentRunners`). The
/// Runners are read as OneUptime, so the rule holds for an id of any project.
async fn assert_no_kubernetes_agent_runners(
    ctx: &HookContext<'_>,
    runners: Option<&Value>,
) -> Result<(), DbError> {
    let ids = runner_ids(runners);
    if ids.is_empty() {
        return Ok(());
    }
    let table = find_table("Runner")
        .ok_or_else(|| DbError::Database("No table is named Runner.".to_string()))?;
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&columns(&["_id", "name", "hostInfo"])),
            None,
            0,
            limit,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let name_of = |runner: &PgRow| {
        runner
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    match found
        .rows
        .iter()
        .find(|runner| is_kubernetes_agent_runner_row(Some(&name_of(runner)), runner.get("hostInfo")))
    {
        Some(runner) => refuse(format!(
            "Runner \"{}\" is the in-cluster Runner the Kubernetes agent chart installed. It runs kubectl with its own ServiceAccount only and is never given a secret, because its identity is issued with the project's telemetry ingestion key. Assign this secret to a Runner you created under Runbooks → Runners instead.",
            name_of(runner)
        )),
        None => Ok(()),
    }
}

fn name_of(row: &PgRow) -> &str {
    row.get("name").and_then(Value::as_str).unwrap_or_default()
}

/// What a write to the value or the access of `rows` may hold, by whether each is a secret
/// (`applyKindRules`).
fn apply_kind_rules(data: &mut PgRow, rows: &[PgRow]) -> Result<(), DbError> {
    let (secrets, plain): (Vec<&PgRow>, Vec<&PgRow>) = rows
        .iter()
        .partition(|row| to_stored_boolean(row.get("isSecret")) == Some(true));

    if data.get("isSecret").is_some_and(|value| !value.is_null()) {
        let wants_secret = to_stored_boolean(data.get("isSecret")) == Some(true);
        let changing = if wants_secret { &plain } else { &secrets };
        if let Some(variable) = changing.first() {
            return refuse(format!(
                "\"{}\" {}, and whether a variable is a secret cannot be changed. Make a new variable with the same name instead: steps name variables by name, so they keep working.",
                name_of(variable),
                if wants_secret { "is not a secret" } else { "is a secret" }
            ));
        }
        data.remove("isSecret");
    }

    if data.contains_key("value") {
        let is_blank = is_blank(data.get("value"));
        if let (Some(secret), false) = (secrets.first(), is_blank) {
            return refuse(format!(
                "\"{}\" is a secret: its value goes in Secret Value, which is encrypted and never read back.",
                name_of(secret)
            ));
        }
        if !plain.is_empty() && is_blank {
            return refuse(NEEDS_A_VALUE);
        }
        if plain.is_empty() {
            data.remove("value");
        }
    }

    if data.contains_key("secretValue") {
        let is_blank = is_blank(data.get("secretValue"));
        if let (Some(variable), false) = (plain.first(), is_blank) {
            return refuse(format!(
                "\"{}\" is not a secret, so it has no Secret Value. Change its Value instead.",
                name_of(variable)
            ));
        }
        // An edit form never shows the stored secret: an empty one keeps it.
        if is_blank {
            data.remove("secretValue");
        }
    }

    if secrets.is_empty() {
        for column in WHO_MAY_USE_IT {
            data.remove(column);
        }
    }
    Ok(())
}

/// Refuses a rename onto another variable's name, among the project's globals or the runbook's
/// own (`assertNameIsFree`). A change of case alone is no clash.
async fn assert_name_is_free(
    ctx: &HookContext<'_>,
    new_name: &str,
    rows: &[PgRow],
    props: &InteractionProps,
) -> Result<(), DbError> {
    if rows.len() > 1 {
        return refuse(format!(
            "Cannot rename {} runbook variables to \"{new_name}\" at once. Variable names must be unique.",
            rows.len()
        ));
    }
    let Some(row) = rows.first() else {
        return Ok(());
    };
    if !name_of(row).is_empty() && name_of(row).to_lowercase() == new_name.to_lowercase() {
        return Ok(());
    }
    let id_in = |column: &str| row.get(column).and_then(relation_id::read);
    let Some(project_id) = id_in("projectId") else {
        return refuse(
            "This runbook variable cannot be renamed because it is not attached to a project.",
        );
    };
    let runbook_id = id_in("runbookId");
    let query = Map::from_iter([
        ("name".to_string(), same_text(new_name)),
        ("projectId".to_string(), json!(project_id)),
        (
            "runbookId".to_string(),
            match &runbook_id {
                Some(runbook_id) => json!(runbook_id),
                None => json!({ "_type": "IsNull" }),
            },
        ),
        (
            "_id".to_string(),
            json!({ "_type": "NotEqual", "value": id_in("_id") }),
        ),
    ]);
    let taken = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&columns(&["_id"])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let Some(holder) = taken.rows.first() else {
        return Ok(());
    };
    // The variable that has the name, where the caller may read it (`NameTakenBy.find`).
    let holder_id = holder.get("_id").and_then(relation_id::read);
    let taken_by = ctx
        .service
        .taken_by(ctx.table, holder_id.as_deref(), false, props)
        .await;
    Err(DbError::NameTaken {
        message: match runbook_id {
            Some(_) => format!("This runbook already has a variable named \"{new_name}\". Variable names must be unique within a runbook."),
            None => format!("A global variable named \"{new_name}\" already exists in this project. Global variable names must be unique."),
        },
        key_columns: vec!["name".to_string()],
        constraint: None,
        taken_by: Some(Box::new(taken_by)),
    })
}

/// The hooks of `RunbookVariable`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunbookVariableHooks;

#[async_trait]
impl ModelHooks for RunbookVariableHooks {
    /// A variable's name is held unique here, in these words (`getUniqueColumnsCheckedOnUpdate`).
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        vec!["name"]
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let name = read_name(data.get("name"))?;
        data.insert("name".to_string(), Value::String(name));
        if to_stored_boolean(data.get("isSecret")) == Some(true) {
            if !is_blank(data.get("value")) {
                return refuse(SECRET_IN_VALUE);
            }
            if is_blank(data.get("secretValue")) {
                return refuse(SECRET_NEEDS_A_VALUE);
            }
            data.remove("value");
            assert_no_kubernetes_agent_runners(&ctx, data.get("runners")).await?;
            return Ok(OnCreate::new(create_by));
        }
        if !is_blank(data.get("secretValue")) {
            return refuse(NOT_A_SECRET);
        }
        if is_blank(data.get("value")) {
            return refuse(NEEDS_A_VALUE);
        }
        data.remove("secretValue");
        for column in WHO_MAY_USE_IT {
            data.remove(column);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_no_kubernetes_agent_runners(&ctx, update_by.data.get("runners")).await?;
        let mut renamed_to = None;
        if update_by.data.contains_key("name") {
            let name = read_name(update_by.data.get("name"))?;
            update_by
                .data
                .insert("name".to_string(), Value::String(name.clone()));
            renamed_to = Some(name);
        }
        let touches_kind = ["isSecret", "value", "secretValue"]
            .iter()
            .chain(&WHO_MAY_USE_IT)
            .any(|column| update_by.data.contains_key(*column));
        if renamed_to.is_none() && !touches_kind {
            return Ok(OnUpdate::new(update_by));
        }
        // The rows the caller may write, and the update held to them: what is said of a name or
        // a kind is said of the caller's own variables only.
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &columns(&["_id", "name", "isSecret", "projectId", "runbookId"]),
            )
            .await?;
        if touches_kind {
            apply_kind_rules(&mut update_by.data, &rows)?;
        }
        if let Some(name) = renamed_to {
            assert_name_is_free(&ctx, &name, &rows, &update_by.props).await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    /// What an edit of `rows` sends, once the kind rules are applied; or the refusal.
    fn edited(data: Value, rows: &[PgRow]) -> Result<Value, DbError> {
        let mut data = row(data);
        apply_kind_rules(&mut data, rows)?;
        Ok(Value::Object(data))
    }

    #[test]
    fn a_name_is_one_a_step_can_write() {
        assert_eq!(
            read_name(Some(&json!(" SSH_KEY-1 "))),
            Ok("SSH_KEY-1".to_string())
        );
        for refused in [
            json!(""),
            json!("ssh key"),
            json!("clé"),
            json!("x".repeat(101)),
            json!(5),
            json!(null),
        ] {
            assert_eq!(read_name(Some(&refused)), refuse(NAME_RULE), "{refused}");
        }
    }

    #[test]
    fn an_edit_holds_what_the_variable_is() {
        let secret = row(json!({ "_id": "1", "name": "KEY", "isSecret": true }));
        let plain = row(json!({ "_id": "2", "name": "HOST", "isSecret": false }));
        let (secrets, plains) = ([secret], [plain]);
        // A form sends every field: what the variable is not is left out of it.
        assert_eq!(
            edited(
                json!({ "isSecret": true, "value": "", "secretValue": "", "isAvailableToGlobalRunners": true }),
                &secrets
            ),
            Ok(json!({ "isAvailableToGlobalRunners": true }))
        );
        assert_eq!(
            edited(
                json!({ "isSecret": false, "value": "db.internal", "secretValue": "", "runners": ["r"] }),
                &plains
            ),
            Ok(json!({ "value": "db.internal" }))
        );
        for (data, rows, refusal) in [
            (
                json!({ "isSecret": false }),
                &secrets,
                "\"KEY\" is a secret, and whether a variable is a secret cannot be changed. Make a new variable with the same name instead: steps name variables by name, so they keep working.",
            ),
            (
                json!({ "isSecret": true }),
                &plains,
                "\"HOST\" is not a secret, and whether a variable is a secret cannot be changed. Make a new variable with the same name instead: steps name variables by name, so they keep working.",
            ),
            (
                json!({ "value": "s3cret" }),
                &secrets,
                "\"KEY\" is a secret: its value goes in Secret Value, which is encrypted and never read back.",
            ),
            (json!({ "value": " " }), &plains, NEEDS_A_VALUE),
            (
                json!({ "secretValue": "s3cret" }),
                &plains,
                "\"HOST\" is not a secret, so it has no Secret Value. Change its Value instead.",
            ),
        ] {
            assert_eq!(edited(data, rows), refuse(refusal));
        }
    }
}
