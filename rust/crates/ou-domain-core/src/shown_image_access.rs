//! PostgreSQL implementations of Node's `ShownImageAccess` (#14161) and
//! `CustomFieldFileAPI` caller-scoped record reads (#14162).
//!
//! Both enforce every table, column, label, owned-record, parent-read,
//! private-record, SSO, billing-plan, and edition rule by reading the target
//! records through `ou_db_pg::PgService::find_by` under the caller's own
//! `InteractionProps` (enriched with their accepted team IDs in the project).

use crate::state::{CustomFieldRecordEntry, StoredFileRecord};
use crate::DomainError;
use ou_db_pg::{
    find_column, find_table, DbError, InteractionProps, PgService, PgServiceConfig, RbacEngine,
    SqlxPgExecutor,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The column every record keeps its custom field values in.
pub const CUSTOM_FIELDS_COLUMN: &str = "customFields";

/// What every inline image's address holds immediately before its token.
pub const IMAGE_ADDRESS_SEGMENT: &str = "/file/image/access-token/";

/// Maximum number of `ShownImage` rows inspected for a single image (Node's
/// `MAX_RECORDS_SHOWING_AN_IMAGE`).
pub const MAX_RECORDS_SHOWING_AN_IMAGE: i64 = 1000;

/// Tables people paste inline images into most, searched first in this order
/// (Node's `COMMON_MARKDOWN_RECORD_TABLE_NAMES`).
pub const COMMON_MARKDOWN_RECORD_TABLE_NAMES: &[&str] = &[
    "Incident",
    "IncidentPublicNote",
    "IncidentInternalNote",
    "IncidentStateTimeline",
    "Alert",
    "AlertInternalNote",
    "ScheduledMaintenance",
    "ScheduledMaintenancePublicNote",
    "ScheduledMaintenanceInternalNote",
    "IncidentEpisode",
    "IncidentEpisodePublicNote",
    "IncidentEpisodeInternalNote",
    "AlertEpisode",
    "AlertEpisodeInternalNote",
    "StatusPageAnnouncement",
];

/// JSON columns that hold user-edited Markdown containing inline images
/// (Node's `MARKDOWN_IN_JSON_COLUMNS`).
const MARKDOWN_IN_JSON_COLUMNS: &[(&str, &[&str])] = &[
    ("Monitor", &["monitorSteps"]),
    ("MonitorTemplate", &["monitorSteps"]),
    ("SecurityPlaybook", &["steps"]),
];

/// Each kind of record that holds custom field values (Node's
/// `CUSTOM_FIELD_RECORD_KINDS`): `(route_name, record_table, definition_table)`.
pub const CUSTOM_FIELD_RECORD_KINDS_META: [(&str, &str, &str); 14] = [
    ("incident", "Incident", "IncidentCustomField"),
    (
        "incident-template",
        "IncidentTemplate",
        "IncidentCustomField",
    ),
    ("alert", "Alert", "AlertCustomField"),
    ("monitor", "Monitor", "MonitorCustomField"),
    ("monitor-template", "MonitorTemplate", "MonitorCustomField"),
    (
        "scheduled-maintenance",
        "ScheduledMaintenance",
        "ScheduledMaintenanceCustomField",
    ),
    (
        "scheduled-maintenance-template",
        "ScheduledMaintenanceTemplate",
        "ScheduledMaintenanceCustomField",
    ),
    ("status-page", "StatusPage", "StatusPageCustomField"),
    (
        "on-call-duty-policy",
        "OnCallDutyPolicy",
        "OnCallDutyPolicyCustomField",
    ),
    ("team", "Team", "TeamCustomField"),
    ("team-member", "ProjectUserProfile", "TeamMemberCustomField"),
    (
        "inventory-item",
        "InventoryItem",
        "InventoryItemCustomField",
    ),
    ("security-case", "SecurityCase", "SecurityCaseCustomField"),
    ("service", "Service", "ServiceCustomField"),
];

/// Looks up custom-field record metadata by URL route name (case-insensitive).
pub fn find_custom_field_kind_by_route(
    route_name: &str,
) -> Option<(&'static str, &'static str, &'static str)> {
    CUSTOM_FIELD_RECORD_KINDS_META
        .iter()
        .copied()
        .find(|(route, _, _)| route.eq_ignore_ascii_case(route_name.trim()))
}

/// Looks up custom-field record metadata by PostgreSQL record table name.
pub fn find_custom_field_kind_by_table(
    table_name: &str,
) -> Option<(&'static str, &'static str, &'static str)> {
    CUSTOM_FIELD_RECORD_KINDS_META
        .iter()
        .copied()
        .find(|(_, table, _)| *table == table_name)
}

/// Returns all columns of `table` that can show inline images (Node's
/// `getImageColumns`): Markdown columns, `MARKDOWN_IN_JSON_COLUMNS`, and
/// `customFields` for tables that hold custom fields.
pub fn get_image_columns(table: &PgTableDescriptor) -> Vec<&'static str> {
    let mut columns: Vec<&'static str> = table
        .columns()
        .iter()
        .filter(|col| col.column_type == Some("Markdown"))
        .map(|col| col.name)
        .collect();

    if let Some((_, json_cols)) = MARKDOWN_IN_JSON_COLUMNS
        .iter()
        .find(|(name, _)| *name == table.table_name)
    {
        for col_name in *json_cols {
            if find_column(table, col_name).is_some() && !columns.contains(col_name) {
                columns.push(col_name);
            }
        }
    }

    if find_column(table, CUSTOM_FIELDS_COLUMN).is_some()
        && find_custom_field_kind_by_table(table.table_name).is_some()
        && !columns.contains(&CUSTOM_FIELDS_COLUMN)
    {
        columns.push(CUSTOM_FIELDS_COLUMN);
    }

    columns
}

/// Whether `table`'s records can show inline images (Node's `canShowImages`).
pub fn can_show_images(table: &PgTableDescriptor) -> bool {
    table.tenant_column.is_some() && !get_image_columns(table).is_empty()
}

/// Extracts every inline image access token named by `value` (Markdown string
/// or JSON value), deduplicated in order of first appearance (Node's
/// `readImageTokens`).
pub fn read_image_tokens(value: &Value) -> Vec<String> {
    let text = match value {
        Value::Null => return Vec::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    if text.is_empty() || !text.contains(IMAGE_ADDRESS_SEGMENT) {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut rest = text.as_str();
    while let Some(idx) = rest.find(IMAGE_ADDRESS_SEGMENT) {
        let after = &rest[idx + IMAGE_ADDRESS_SEGMENT.len()..];
        let token_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
            .count();
        if token_len > 0 {
            let token = &after[..token_len];
            if !tokens.iter().any(|existing| existing == token) {
                tokens.push(token.to_string());
            }
        }
        rest = &after[token_len..];
    }
    tokens
}

/// Groups `(table_name, record_id)` pairs by table with deduplicated record IDs,
/// stably sorted so `COMMON_MARKDOWN_RECORD_TABLE_NAMES` come first (Node's
/// `ShownImageAccess.groupByTable`).
pub fn group_by_table(records: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut order: Vec<String> = Vec::new();
    let mut by_table: HashMap<String, Vec<String>> = HashMap::new();
    for (table, record_id) in records {
        let normalized_id = record_id.trim().to_ascii_lowercase();
        if table.is_empty() || Uuid::parse_str(&normalized_id).is_err() {
            continue;
        }
        let ids = by_table.entry(table.clone()).or_insert_with(|| {
            order.push(table.clone());
            Vec::new()
        });
        if !ids.contains(&normalized_id) {
            ids.push(normalized_id);
        }
    }

    let mut grouped: Vec<(String, Vec<String>)> = order
        .into_iter()
        .filter_map(|table| by_table.remove(&table).map(|ids| (table, ids)))
        .collect();

    grouped.sort_by_key(|(table, _)| {
        COMMON_MARKDOWN_RECORD_TABLE_NAMES
            .iter()
            .position(|known| *known == table.as_str())
            .unwrap_or(COMMON_MARKDOWN_RECORD_TABLE_NAMES.len())
    });
    grouped
}

/// Records inline images referenced by newly created or updated rows in
/// `"ShownImage"`, matching Node's `ShownImages.record`.
pub async fn record_shown_images(
    pool: &PgPool,
    table_name: &str,
    record_ids: &[Uuid],
    project_ids: &[Uuid],
    tokens: &[String],
) -> Result<(), DomainError> {
    if table_name.is_empty()
        || record_ids.is_empty()
        || record_ids.len() != project_ids.len()
        || tokens.is_empty()
    {
        return Ok(());
    }
    sqlx::query(
        r#"INSERT INTO "ShownImage" ("projectId", "fileId", "recordTableName", "recordId", "version")
           SELECT DISTINCT "record"."projectId", "file"."_id", $1::text, "record"."recordId", 1
           FROM unnest($2::uuid[], $3::uuid[]) AS "record"("recordId", "projectId")
           INNER JOIN "File" AS "file"
             ON "file"."projectId" = "record"."projectId"
             AND "file"."imageAccessToken" = ANY($4::text[])
             AND "file"."deletedAt" IS NULL
           ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING"#,
    )
    .bind(table_name)
    .bind(record_ids)
    .bind(project_ids)
    .bind(tokens)
    .execute(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("recording shown images: {err}")))?;
    Ok(())
}

/// Builds a `PgService` over `pool` configured with the encryption secrets and
/// billing toggle matching the running server.
pub(crate) fn build_pg_service(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    billing_enabled: bool,
) -> PgService {
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let secret = if encryption_secret.is_empty() {
        "oneuptime-test-encryption-secret-key".to_string()
    } else {
        encryption_secret.to_string()
    };
    let config = PgServiceConfig {
        encryption_secret: secret,
        previous_encryption_secret: previous_encryption_secret.map(str::to_string),
        rbac: RbacEngine::new().with_billing_enabled(billing_enabled),
        ..PgServiceConfig::default()
    };
    PgService::new(executor, config)
}

/// Enriches `props` for a project-scoped `PgService` read: sets `tenant_id` to
/// `project_id` and populates accepted `user_team_ids` from `"TeamMember"` when
/// not already attached (so `Owned` scope and private-record team ownership
/// match Node's `ShownImageAccess.getProps` and `UserMiddleware`).
pub(crate) async fn enrich_props_for_project(
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
) -> Result<InteractionProps, DomainError> {
    let mut enriched = props.clone();
    let normalized_project = project_id.trim().to_ascii_lowercase();
    enriched.tenant_id = Some(normalized_project.clone());

    if enriched.user_team_ids.is_empty() {
        if let (Some(user_id_str), Ok(project_uuid)) = (
            enriched.user_id.as_deref(),
            Uuid::parse_str(&normalized_project),
        ) {
            if let Ok(user_uuid) = Uuid::parse_str(user_id_str.trim()) {
                let team_ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "teamId" FROM "TeamMember"
                       WHERE "projectId" = $1
                         AND "userId" = $2
                         AND "hasAcceptedInvitation" = true
                         AND "deletedAt" IS NULL"#,
                )
                .bind(project_uuid)
                .bind(user_uuid)
                .fetch_all(pool)
                .await
                .map_err(|err| DomainError::Internal(format!("loading user team ids: {err}")))?;
                enriched.user_team_ids = team_ids.into_iter().map(|id| id.to_string()).collect();
            }
        }
    }

    Ok(enriched)
}

/// Extracts a normalized lowercase UUID string from a JSON value returned by
/// `PgService::find_by` (either a raw string or an `{ _type: "ObjectID", value }`
/// wrapper).
pub(crate) fn extract_row_uuid(value: Option<&Value>) -> Option<String> {
    let raw = match value? {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    Uuid::parse_str(raw.trim()).ok().map(|u| u.to_string())
}

/// Whether `err` is an authorization, permission, or client refusal that should
/// cause a caller-scoped visibility check to treat the record/table as absent
/// rather than failing with 500 (matching Node's `err instanceof Exception`
/// handling in `ShownImageAccess` and 404 masking in `CustomFieldFileAPI`).
pub(crate) const fn is_access_refusal(err: &DbError) -> bool {
    !matches!(
        err,
        DbError::Database(_) | DbError::ServiceUnavailable(_) | DbError::QueryTimeout(_)
    )
}

/// Checks whether `file` is shown to the caller in at least one readable record
/// of `project_id` on PostgreSQL (Node's `ShownImageAccess.isShownTo`).
pub async fn is_shown_to(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    billing_enabled: bool,
    file: &StoredFileRecord,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DomainError> {
    let Ok(file_uuid) = Uuid::parse_str(file.id.trim()) else {
        return Ok(false);
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return Ok(false);
    };
    let Some(expected_token) = file
        .image_access_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return Ok(false);
    };

    let rows = sqlx::query(
        r#"SELECT "recordTableName", "recordId"
           FROM "ShownImage"
           WHERE "fileId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(file_uuid)
    .bind(project_uuid)
    .bind(MAX_RECORDS_SHOWING_AN_IMAGE)
    .fetch_all(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("querying ShownImage: {err}")))?;

    if rows.is_empty() {
        return Ok(false);
    }

    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let table_name: String = row
            .try_get("recordTableName")
            .map_err(|err| DomainError::Internal(format!("reading ShownImage table: {err}")))?;
        let record_id: Uuid = row
            .try_get("recordId")
            .map_err(|err| DomainError::Internal(format!("reading ShownImage recordId: {err}")))?;
        records.push((table_name, record_id.to_string()));
    }

    let project_norm = project_uuid.to_string();
    let enriched = enrich_props_for_project(pool, props, &project_norm).await?;
    let service = build_pg_service(
        pool,
        encryption_secret,
        previous_encryption_secret,
        billing_enabled,
    );
    let rbac = RbacEngine::new().with_billing_enabled(billing_enabled);

    for (table_name, record_ids) in group_by_table(&records) {
        let Some(table) = find_table(&table_name) else {
            continue;
        };
        if !can_show_images(table) {
            continue;
        }
        let Some(tenant_col) = table.tenant_column else {
            continue;
        };

        let image_cols = get_image_columns(table);
        let mut candidate_select = Map::new();
        for col in &image_cols {
            candidate_select.insert((*col).to_string(), Value::Bool(true));
        }
        let readable_map = rbac.without_unreadable_columns(table, &candidate_select, &enriched);
        let readable_cols: Vec<&'static str> = image_cols
            .into_iter()
            .filter(|col| readable_map.contains_key(*col))
            .collect();
        if readable_cols.is_empty() {
            continue;
        }

        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert(tenant_col.to_string(), Value::Bool(true));
        for col in &readable_cols {
            select.insert((*col).to_string(), Value::Bool(true));
        }

        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": record_ids }),
        );
        query.insert(tenant_col.to_string(), Value::String(project_norm.clone()));

        let limit = u32::try_from(record_ids.len()).unwrap_or(1000).max(1);
        let found = match service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &enriched,
                false,
            )
            .await
        {
            Ok(result) => result.rows,
            Err(err) if is_access_refusal(&err) => continue,
            Err(err) => {
                return Err(DomainError::Internal(format!(
                    "reading {table_name} for ShownImageAccess: {err}"
                )));
            }
        };

        if found.is_empty() {
            continue;
        }

        let markdown_custom_fields = if readable_cols.contains(&CUSTOM_FIELDS_COLUMN) {
            if let Some((_, _, def_table)) = find_custom_field_kind_by_table(table.table_name) {
                sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "name" FROM "{def_table}"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND "customFieldType" = 'Markdown'
                       ORDER BY "createdAt" ASC, "name" ASC"#
                )))
                .bind(project_uuid)
                .fetch_all(pool)
                .await
                .map_err(|err| {
                    DomainError::Internal(format!("loading markdown custom fields: {err}"))
                })?
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        for row in &found {
            if extract_row_uuid(row.get(tenant_col)).as_deref() != Some(project_norm.as_str()) {
                continue;
            }
            for col in &readable_cols {
                if *col == CUSTOM_FIELDS_COLUMN {
                    if let Some(cf_obj) = row.get(*col).and_then(Value::as_object) {
                        for field_name in &markdown_custom_fields {
                            if let Some(val) = cf_obj.get(field_name) {
                                if read_image_tokens(val)
                                    .iter()
                                    .any(|token| token == expected_token)
                                {
                                    return Ok(true);
                                }
                            }
                        }
                    }
                } else if let Some(val) = row.get(*col) {
                    if read_image_tokens(val)
                        .iter()
                        .any(|token| token == expected_token)
                    {
                        return Ok(true);
                    }
                }
            }
        }
    }

    Ok(false)
}

/// Extracts file UUIDs held in File / MultipleFiles custom fields, matching
/// Node's `readCustomFieldFiles`.
fn held_custom_field_files(custom_fields: &Value, file_fields: &[String]) -> Vec<String> {
    let mut held = Vec::new();
    for field in file_fields {
        let entries: Vec<&Value> = match custom_fields.get(field) {
            Some(Value::Array(items)) => items.iter().collect(),
            Some(value) => vec![value],
            None => Vec::new(),
        };
        for entry in entries {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            if !obj.get("name").is_some_and(Value::is_string) {
                continue;
            }
            let Some(file_id) = obj
                .get("fileId")
                .and_then(Value::as_str)
                .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
                .map(|id| id.to_string())
            else {
                continue;
            };
            if !held.contains(&file_id) {
                held.push(file_id);
            }
        }
    }
    held
}

/// Inputs for reading a custom-field record as the caller (`read_custom_field_record_for_caller`).
pub struct CustomFieldRecordRequest<'a> {
    /// Active database connection pool.
    pub pool: &'a PgPool,
    /// Active secret used to decrypt column values.
    pub encryption_secret: &'a str,
    /// Optional rotated previous encryption secret.
    pub previous_encryption_secret: Option<&'a str>,
    /// Whether billing is enabled on this deployment.
    pub billing_enabled: bool,
    /// Project identifier owning the record.
    pub project_id: &'a str,
    /// Custom field record route segment (e.g. `"incident"`).
    pub record_kind: &'a str,
    /// Record UUID text.
    pub record_id: &'a str,
    /// Caller's RBAC interaction props.
    pub props: &'a InteractionProps,
}

impl std::fmt::Debug for CustomFieldRecordRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomFieldRecordRequest")
            .field("billing_enabled", &self.billing_enabled)
            .field("project_id", &self.project_id)
            .field("record_kind", &self.record_kind)
            .field("record_id", &self.record_id)
            .field("encryption_secret", &"[REDACTED]")
            .field(
                "has_previous_encryption_secret",
                &self.previous_encryption_secret.is_some(),
            )
            .finish()
    }
}

/// Reads a custom-field record as the caller through `PgService::find_by`
/// (enforcing table, `customFields` column, label, owned, private-record, SSO,
/// plan, and edition RBAC) and returns the file IDs currently held by its File
/// / MultipleFiles custom fields (Node's `CustomFieldFileAPI.download`, #14162).
///
/// Any authorization failure or missing record returns `Ok(None)` so the HTTP
/// route masks every denial as 404 `"File not found"`.
pub async fn read_custom_field_record_for_caller(
    req: &CustomFieldRecordRequest<'_>,
) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
    let CustomFieldRecordRequest {
        pool,
        encryption_secret,
        previous_encryption_secret,
        billing_enabled,
        project_id,
        record_kind,
        record_id,
        props,
    } = *req;
    let Some((route_name, table_name, definition_table)) =
        find_custom_field_kind_by_route(record_kind)
    else {
        return Ok(None);
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return Ok(None);
    };
    let Ok(record_uuid) = Uuid::parse_str(record_id.trim()) else {
        return Ok(None);
    };
    let Some(table) = find_table(table_name) else {
        return Ok(None);
    };
    let tenant_col = table.tenant_column.unwrap_or("projectId");
    let project_norm = project_uuid.to_string();
    let record_norm = record_uuid.to_string();

    let enriched = enrich_props_for_project(pool, props, &project_norm).await?;
    let service = build_pg_service(
        pool,
        encryption_secret,
        previous_encryption_secret,
        billing_enabled,
    );

    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(record_norm.clone()));
    query.insert(tenant_col.to_string(), Value::String(project_norm.clone()));

    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert(tenant_col.to_string(), Value::Bool(true));
    select.insert(CUSTOM_FIELDS_COLUMN.to_string(), Value::Bool(true));

    let rows = match service
        .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
        .await
    {
        Ok(result) => result.rows,
        Err(err) if is_access_refusal(&err) => return Ok(None),
        Err(err) => {
            return Err(DomainError::Internal(format!(
                "reading {table_name} for CustomFieldFileAPI: {err}"
            )));
        }
    };

    let Some(row) = rows.first() else {
        return Ok(None);
    };
    if extract_row_uuid(row.get(tenant_col)).as_deref() != Some(project_norm.as_str()) {
        return Ok(None);
    }

    let custom_fields = row
        .get(CUSTOM_FIELDS_COLUMN)
        .cloned()
        .unwrap_or(Value::Null);

    // If per-record column withholding removed `customFields`, the caller cannot read it.
    if !row.contains_key(CUSTOM_FIELDS_COLUMN) {
        return Ok(None);
    }

    let file_fields: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "name"::text FROM "{definition_table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "customFieldType" IN ('File', 'MultipleFiles')
             AND "name" <> ''"#
    )))
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("loading file custom fields: {err}")))?;

    Ok(Some(CustomFieldRecordEntry {
        project_id: project_norm,
        record_kind: route_name.to_string(),
        record_id: record_norm,
        allowed_reader_user_ids: None,
        custom_fields_readable: true,
        held_file_ids: held_custom_field_files(&custom_fields, &file_fields),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_image_tokens_extracts_unique_tokens_from_markdown_and_json() {
        let md = Value::String(
            "See ![a](https://app.example.com/file/image/access-token/deadbeef01) and \
             ![b](/file/image/access-token/cafebabe02) and again \
             /file/image/access-token/deadbeef01?w=100"
                .to_string(),
        );
        assert_eq!(read_image_tokens(&md), vec!["deadbeef01", "cafebabe02"]);

        let json_val = json!({
            "steps": [{
                "description": "![s](/file/image/access-token/token-f1000000-0000-4000-8000-000000000001)"
            }]
        });
        assert_eq!(
            read_image_tokens(&json_val),
            vec!["token-f1000000-0000-4000-8000-000000000001"]
        );

        assert!(read_image_tokens(&Value::String("plain text".to_string())).is_empty());
        assert!(read_image_tokens(&Value::Null).is_empty());
    }

    #[test]
    fn group_by_table_orders_common_markdown_tables_first_and_deduplicates() {
        let r1 = "11111111-1111-4111-8111-111111111111".to_string();
        let r2 = "22222222-2222-4222-8222-222222222222".to_string();
        let r3 = "33333333-3333-4333-8333-333333333333".to_string();
        let grouped = group_by_table(&[
            ("Monitor".to_string(), r1.clone()),
            ("Incident".to_string(), r2.to_uppercase()),
            ("Incident".to_string(), r2.clone()),
            ("Alert".to_string(), r3.clone()),
            ("Incident".to_string(), "not-a-uuid".to_string()),
        ]);
        assert_eq!(
            grouped,
            vec![
                ("Incident".to_string(), vec![r2]),
                ("Alert".to_string(), vec![r3]),
                ("Monitor".to_string(), vec![r1]),
            ]
        );
    }

    #[test]
    fn all_custom_field_record_kinds_exist_in_schema_ir() {
        for (route, table_name, def_table) in CUSTOM_FIELD_RECORD_KINDS_META {
            assert!(
                find_table(table_name).is_some(),
                "missing record table {table_name} for route {route}"
            );
            assert!(
                find_table(def_table).is_some(),
                "missing definition table {def_table} for route {route}"
            );
        }
    }

    #[tokio::test]
    async fn shown_image_access_and_custom_field_files_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: extract_row_uuid, is_access_refusal, held_custom_field_files, get_image_columns, can_show_images
        let u = Uuid::new_v4();
        assert_eq!(
            extract_row_uuid(Some(&json!(u.to_string()))).as_deref(),
            Some(u.to_string().as_str())
        );
        assert_eq!(
            extract_row_uuid(Some(&json!({"_type": "ObjectID", "value": u.to_string()})))
                .as_deref(),
            Some(u.to_string().as_str())
        );
        assert_eq!(extract_row_uuid(Some(&json!(123))), None);
        assert_eq!(extract_row_uuid(None), None);

        assert!(is_access_refusal(&DbError::NotAuthorized("no".into())));
        assert!(is_access_refusal(&DbError::BadData("bad".into())));
        assert!(!is_access_refusal(&DbError::Database("pg".into())));
        assert!(!is_access_refusal(&DbError::ServiceUnavailable(
            "down".into()
        )));
        assert!(!is_access_refusal(&DbError::QueryTimeout("slow".into())));

        let f1 = Uuid::new_v4().to_string();
        let f2 = Uuid::new_v4().to_string();
        let held = held_custom_field_files(
            &json!({
                "single": {"name": "a.png", "fileId": f1},
                "multi": [
                    {"name": "a.png", "fileId": f1},
                    {"name": "b.pdf", "fileId": f2},
                    {"name": "bad", "fileId": "not-uuid"},
                    {"fileId": f2},
                    42
                ]
            }),
            &["single".into(), "multi".into(), "missing".into()],
        );
        assert_eq!(held, vec![f1.clone(), f2]);

        let inc_tbl = find_table("Incident").ok_or("Incident table")?;
        assert!(can_show_images(inc_tbl));
        assert!(!get_image_columns(inc_tbl).is_empty());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        // record_shown_images early returns
        record_shown_images(&pool, "", &[u], &[u], &["tok".into()]).await?;
        record_shown_images(&pool, "Incident", &[u], &[], &["tok".into()]).await?;

        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let file_id = Uuid::new_v4();
        let state_id = Uuid::new_v4();
        let sev_id = Uuid::new_v4();
        let inc_id = Uuid::new_v4();
        let token = format!("tok-{}", Uuid::new_v4().simple());

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'ImgProj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("img-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Img User', $3, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(format!("img-{}@example.com", uid.simple()))
        .bind(format!("img-u-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'T', 't', NOW(), NOW(), 1)"#,
        )
        .bind(team_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "projectId", "name", "file", "fileType", "slug", "isPublic", "imageAccessToken", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'shot.png', $5, 'image/png', $3, FALSE, $4, NOW(), NOW(), 1)"#,
        )
        .bind(file_id)
        .bind(pid)
        .bind(format!("f-{}", file_id.simple()))
        .bind(&token)
        .bind(&[0x89u8, 0x50, 0x4e, 0x47][..])
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Inv', 'inv', '#ff0000', 1, NOW(), NOW(), 1)"#,
        )
        .bind(state_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Sev1', 'sev1', '#ff0000', 1, NOW(), NOW(), 1)"#,
        )
        .bind(sev_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentCustomField" ("_id", "projectId", "name", "customFieldType", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'notes_md', 'Markdown', NOW(), NOW(), 1),
                      ($2, $3, 'attachment', 'File', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "projectId", "title", "slug", "description", "customFields",
                   "currentIncidentStateId", "incidentSeverityId", "declaredAt",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Outage', 'outage', $3, $4, $5, $6, NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(inc_id)
        .bind(pid)
        .bind(format!("![img](/file/image/access-token/{token})"))
        .bind(json!({
            "notes_md": format!("![cf](/file/image/access-token/{token})"),
            "attachment": {"name": "a.png", "fileId": file_id.to_string()}
        }))
        .bind(state_id)
        .bind(sev_id)
        .execute(&pool)
        .await?;

        // enrich_props_for_project populates user_team_ids
        let user_props = InteractionProps {
            user_id: Some(uid.to_string()),
            ..Default::default()
        };
        let enriched = enrich_props_for_project(&pool, &user_props, &pid.to_string()).await?;
        assert_eq!(enriched.user_team_ids, vec![team_id.to_string()]);

        // is_shown_to invalid inputs & before recording ShownImage
        let mut file_rec = StoredFileRecord {
            id: "bad-uuid".into(),
            project_id: Some(pid.to_string()),
            uploader_user_id: None,
            image_access_token: Some(token.clone()),
            is_public: false,
            is_icon: false,
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            bytes: Vec::new(),
            readable_record_project_ids: Vec::new(),
        };
        let root = InteractionProps::root();
        assert!(!is_shown_to(&pool, "", None, false, &file_rec, &pid.to_string(), &root).await?);
        file_rec.id = file_id.to_string();
        assert!(!is_shown_to(&pool, "", None, false, &file_rec, "bad-pid", &root).await?);
        let no_tok = StoredFileRecord {
            image_access_token: None,
            ..file_rec.clone()
        };
        assert!(!is_shown_to(&pool, "", None, false, &no_tok, &pid.to_string(), &root).await?);
        assert!(!is_shown_to(&pool, "", None, false, &file_rec, &pid.to_string(), &root).await?);

        // record_shown_images + is_shown_to (root -> true, unauthorized -> false)
        record_shown_images(
            &pool,
            "Incident",
            &[inc_id],
            &[pid],
            std::slice::from_ref(&token),
        )
        .await?;
        assert!(is_shown_to(&pool, "", None, false, &file_rec, &pid.to_string(), &root).await?);
        assert!(
            !is_shown_to(
                &pool,
                "",
                None,
                false,
                &file_rec,
                &pid.to_string(),
                &user_props
            )
            .await?
        );

        // read_custom_field_record_for_caller: invalid route/ids -> None, unauthorized -> None, root -> Some with held_file_ids
        let pid_str = pid.to_string();
        let inc_id_str = inc_id.to_string();
        assert!(
            read_custom_field_record_for_caller(&CustomFieldRecordRequest {
                pool: &pool,
                encryption_secret: "",
                previous_encryption_secret: None,
                billing_enabled: false,
                project_id: &pid_str,
                record_kind: "unknown-kind",
                record_id: &inc_id_str,
                props: &root,
            })
            .await?
            .is_none()
        );
        assert!(
            read_custom_field_record_for_caller(&CustomFieldRecordRequest {
                pool: &pool,
                encryption_secret: "",
                previous_encryption_secret: None,
                billing_enabled: false,
                project_id: "bad",
                record_kind: "incident",
                record_id: &inc_id_str,
                props: &root,
            })
            .await?
            .is_none()
        );
        assert!(
            read_custom_field_record_for_caller(&CustomFieldRecordRequest {
                pool: &pool,
                encryption_secret: "",
                previous_encryption_secret: None,
                billing_enabled: false,
                project_id: &pid_str,
                record_kind: "incident",
                record_id: "bad",
                props: &root,
            })
            .await?
            .is_none()
        );
        assert!(
            read_custom_field_record_for_caller(&CustomFieldRecordRequest {
                pool: &pool,
                encryption_secret: "",
                previous_encryption_secret: None,
                billing_enabled: false,
                project_id: &pid_str,
                record_kind: "incident",
                record_id: &inc_id_str,
                props: &user_props,
            })
            .await?
            .is_none()
        );
        let cf_rec = read_custom_field_record_for_caller(&CustomFieldRecordRequest {
            pool: &pool,
            encryption_secret: "",
            previous_encryption_secret: None,
            billing_enabled: false,
            project_id: &pid_str,
            record_kind: "incident",
            record_id: &inc_id_str,
            props: &root,
        })
        .await?
        .ok_or("expected custom field record")?;
        assert_eq!(cf_rec.held_file_ids, vec![file_id.to_string()]);
        Ok(())
    }
}
