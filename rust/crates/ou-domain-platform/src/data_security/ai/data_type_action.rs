//! `AddDataType` proposal action (Node's `Actions/AddDataTypeAction.ts` at `9d77202ce4e`).
//!
//! A person adds a proven custom data type via the data type form and approves the proposal with
//! `{ customDataTypeId }`. Undo deletes the saved custom data type and queues project evaluation.

use super::owners::actions::{ChangeMade, Maker};
use super::owners::writes::holds_any_of;
use crate::data_security::jobs::queue_evaluation;
use ou_database_agent::js::{is_js_uuid, utf16_prefix};
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `ADD_DATA_TYPE_FROM_FORM_MESSAGE`.
pub const ADD_DATA_TYPE_FROM_FORM_MESSAGE: &str = "A data type OneUptime AI found is added from the data type form: Add Data Type opens it filled in, and saving it adds the type. Nothing was done.";
/// `ADD_DATA_TYPE_NOT_FOUND_MESSAGE`.
pub const ADD_DATA_TYPE_NOT_FOUND_MESSAGE: &str =
    "The data type you saved could not be found in this project, so nothing was done.";

/// `AddDataTypeAction.getApproveRefusal`.
pub fn add_data_type_approve_refusal(props: &InteractionProps) -> Option<String> {
    let table = find_table("DataSecurityCustomDataType")?;
    (!holds_any_of(props, table.create_permissions())).then(|| {
        "Adding this creates a data type, and you do not have permission to create one. Ask a Project Owner or Project Admin, or for Create Custom Data Type.".to_string()
    })
}

/// `AddDataTypeAction.getUndoRefusal`.
pub fn add_data_type_undo_refusal(props: &InteractionProps) -> Option<String> {
    let table = find_table("DataSecurityCustomDataType")?;
    (!holds_any_of(props, table.delete_permissions())).then(|| {
        "Undoing this deletes a data type, and you do not have permission to delete one. Ask a Project Owner or Project Admin, or for Delete Custom Data Type.".to_string()
    })
}

fn read_custom_data_type_id(value: Option<&Value>) -> Option<Uuid> {
    let id = value?
        .as_object()?
        .get("customDataTypeId")?
        .as_str()?
        .trim();
    if !is_js_uuid(id) {
        return None;
    }
    Uuid::parse_str(id).ok()
}

/// `AddDataTypeAction.readChanges`: validates that `{ customDataTypeId }` exists in this project.
pub async fn read_add_data_type_changes(
    maker: &Maker<'_>,
    changes: &Value,
) -> Result<Uuid, DbError> {
    let Some(id) = read_custom_data_type_id(Some(changes)) else {
        return Err(DbError::BadData(
            ADD_DATA_TYPE_FROM_FORM_MESSAGE.to_string(),
        ));
    };
    let exists: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataSecurityCustomDataType"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(maker.project_id)
    .fetch_optional(maker.pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    exists.ok_or_else(|| DbError::BadData(ADD_DATA_TYPE_NOT_FOUND_MESSAGE.to_string()))
}

/// `AddDataTypeAction.apply`: reads the saved type with the caller's permissions.
pub async fn apply_add_data_type(
    maker: &Maker<'_>,
    custom_data_type_id: Option<Uuid>,
) -> Result<ChangeMade, DbError> {
    let Some(id) = custom_data_type_id else {
        return Err(DbError::BadData(
            ADD_DATA_TYPE_FROM_FORM_MESSAGE.to_string(),
        ));
    };
    let table = find_table("DataSecurityCustomDataType")
        .ok_or_else(|| DbError::Database("Unknown table DataSecurityCustomDataType".to_string()))?;
    let found = maker
        .service
        .find_by(
            table,
            Map::from_iter([
                ("_id".to_string(), json!(id.to_string())),
                ("projectId".to_string(), json!(maker.project_id.to_string())),
            ]),
            Some(&Map::from_iter([
                ("_id".to_string(), json!(true)),
                ("name".to_string(), json!(true)),
            ])),
            None,
            0,
            1,
            maker.props,
            false,
        )
        .await?;
    let Some(row) = found.rows.first() else {
        return Err(DbError::BadData(
            ADD_DATA_TYPE_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    let name = row.get("name").and_then(Value::as_str).unwrap_or_default();
    Ok(ChangeMade {
        result: json!({
            "customDataTypeId": id.to_string(),
            "name": utf16_prefix(name, 100),
        }),
        summary_markdown: FeedMarkdown::template(
            &[
                "The data type **",
                "** was added to Your Data Types: scans find it from their next run on.",
            ],
            &[MarkdownArg::Text(name)],
        )
        .as_str()
        .to_string(),
    })
}

/// `AddDataTypeAction.undo`: deletes the saved custom data type and queues project evaluation.
pub async fn undo_add_data_type(
    maker: &Maker<'_>,
    result: Option<&Value>,
) -> Result<String, DbError> {
    if let Some(id) = read_custom_data_type_id(result) {
        let table = find_table("DataSecurityCustomDataType").ok_or_else(|| {
            DbError::Database("Unknown table DataSecurityCustomDataType".to_string())
        })?;
        let mut delete = DeleteBy::new(
            Map::from_iter([
                ("_id".to_string(), json!(id.to_string())),
                ("projectId".to_string(), json!(maker.project_id.to_string())),
            ]),
            maker.props.clone(),
        );
        delete.limit = 1;
        maker.service.delete_by(table, delete).await?;
    }
    queue_evaluation(maker.pool, maker.project_id).await;
    Ok("The data type was deleted: scans no longer find it.".to_string())
}
