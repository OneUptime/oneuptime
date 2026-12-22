//! `SecurityCaseEvidence` model hooks (`SecurityCaseEvidenceService.ts`): evidence is a file the
//! project uploaded, stamped with its name, type, size and SHA-256 as they are, or an http or
//! https address of where it is kept; OneUptime alone keeps security events. What is added to a
//! case and taken off it is on the case's timeline.

use super::common::{id_of, select, text_of, truthy_text_of, SecurityDataHookDeps};
use super::security_case_feed::{create_security_case_feed_item, SecurityCaseFeedItem};
use super::security_case_lines as lines;
use super::security_case_task::changed;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_model_hooks::feed::{GRAY_500, RED_500};
use ou_model_hooks::js;
use ou_notifications::node_url::url_from_string;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// `SecurityCaseFeedEventType.Evidence`.
pub const EVENT_EVIDENCE: &str = "Evidence";
const KIND_FILE: &str = "File";
const KIND_LINK: &str = "Link";
const KIND_EVENT: &str = "Event";
const FILE_KEYS: [&str; 2] = ["fileId", "file"];
const NAME_MAX_LENGTH: usize = 500;
const FILE_FACT_MAX_LENGTH: usize = 100;
const DESCRIPTION_MAX_LENGTH: usize = 5000;

/// An uploaded file as evidence reads it: its name, its type and its bytes.
type UploadedFile = (Option<String>, Option<String>, Option<Vec<u8>>);

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// Evidence's name, trimmed and cut to what fits (`normalizeEvidenceName`).
fn read_name(value: Option<&Value>) -> String {
    let name = js::trim(value.and_then(Value::as_str).unwrap_or_default());
    js::slice(name, NAME_MAX_LENGTH).to_string()
}

/// Where linked evidence is kept, as Node's `URL` writes it (`readEvidenceUrl`).
fn read_url(value: Option<&Value>) -> Result<String, DbError> {
    let text = match value {
        Some(Value::Object(wire)) => wire.get("value").and_then(Value::as_str),
        value => value.and_then(Value::as_str),
    };
    text.map(js::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| url_from_string(text).ok())
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
        .ok_or_else(|| {
            bad_data("A link needs an http or https address of where the evidence is kept.")
        })
}

fn check_description(value: Option<&Value>) -> Result<(), DbError> {
    let description = value.and_then(Value::as_str).unwrap_or_default();
    if js::length(description) > DESCRIPTION_MAX_LENGTH {
        return Err(bad_data(format!(
            "A description can be at most {DESCRIPTION_MAX_LENGTH} characters."
        )));
    }
    Ok(())
}

async fn record(
    service: &PgService,
    (project_id, case_id): (&str, &str),
    line: &str,
    color: &str,
    author: Option<&str>,
) {
    create_security_case_feed_item(
        service,
        &SecurityCaseFeedItem {
            project_id,
            security_case_id: case_id,
            feed_info_in_markdown: line,
            event_type: EVENT_EVIDENCE,
            more_information_in_markdown: None,
            display_color: Some(color),
            user_id: author,
            posted_at: None,
        },
    )
    .await;
}

/// The evidence a delete takes off its cases.
struct Removed(Vec<PgRow>);

/// Model hooks for `SecurityCaseEvidence` (`SecurityCaseEvidenceService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityCaseEvidenceHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityCaseEvidenceHooks {
    /// The hooks, reaching `deps`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    /// Stamps what the file `file_id` is, read from the project's uploads (`readProjectFile`).
    async fn stamp_file(
        &self,
        data: &mut PgRow,
        project_id: &str,
        file_id: &str,
    ) -> Result<(), DbError> {
        let pool = self.deps.postgres.as_ref().ok_or_else(|| {
            DbError::Database("the database is not reachable from this process".to_string())
        })?;
        let file: Option<UploadedFile> = sqlx::query_as(
            r#"SELECT "name", "fileType", "file" FROM "File"
               WHERE "_id"::text = lower($1) AND "projectId"::text = lower($2) AND "deletedAt" IS NULL"#,
        )
        .bind(file_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        let (name, file_type, bytes) = file.ok_or_else(|| {
            bad_data("The evidence's file was not found. Upload it to this project, then add it.")
        })?;
        let fact = |text: Option<String>| {
            js::slice(text.as_deref().unwrap_or_default(), FILE_FACT_MAX_LENGTH).to_string()
        };
        let (file_name, bytes) = (fact(name), bytes.unwrap_or_default());
        let mut name = read_name(data.get("name"));
        if name.is_empty() {
            name = if file_name.is_empty() {
                KIND_FILE.to_string()
            } else {
                file_name.clone()
            };
        }
        for (column, value) in [
            ("fileName", json!(file_name)),
            ("fileType", json!(fact(file_type))),
            ("fileSizeInBytes", json!(bytes.len())),
            ("sha256", json!(hex::encode(Sha256::digest(&bytes)))),
            ("name", json!(name)),
        ] {
            data.insert(column.to_string(), value);
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for SecurityCaseEvidenceHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_root = create_by.props.is_root;
        let data = &mut create_by.data;
        let kind = data
            .get("kind")
            .and_then(Value::as_str)
            .and_then(|kind| {
                [KIND_FILE, KIND_LINK, KIND_EVENT]
                    .into_iter()
                    .find(|known| *known == kind)
            })
            .ok_or_else(|| {
                bad_data(
                    "Evidence is a File, uploaded to OneUptime, or a Link to where it is kept.",
                )
            })?;
        check_description(data.get("description"))?;
        if kind == KIND_EVENT {
            if !is_root {
                return Err(bad_data("Security events are kept on a case from Security Events: tick them on Events or a hunt, then choose Add to Case."));
            }
            let name = read_name(data.get("name"));
            let name = if name.is_empty() {
                "Security event".to_string()
            } else {
                name
            };
            data.insert("name".to_string(), json!(name));
            return Ok(OnCreate::new(create_by));
        }
        let file_id = relation_id::read_into_id_column(data, &FILE_KEYS, "File")?;
        if kind == KIND_FILE {
            let has_url = data
                .get("url")
                .is_some_and(|url| !url.is_null() && url != "");
            if has_url {
                return Err(bad_data(
                    "File evidence has a file, not a link. Add the link as Link evidence.",
                ));
            }
            let (Some(file_id), Some(project_id)) = (file_id, id_of(data, "projectId")) else {
                return Err(bad_data("File evidence needs a file: upload one."));
            };
            self.stamp_file(data, &project_id, &file_id).await?;
            return Ok(OnCreate::new(create_by));
        }
        if file_id.is_some() {
            return Err(bad_data(
                "Link evidence has an address, not a file. Add the file as File evidence.",
            ));
        }
        let url = read_url(data.get("url"))?;
        let name = read_name(data.get("name"));
        let name = if name.is_empty() { url.clone() } else { name };
        data.insert("url".to_string(), json!(url));
        data.insert("name".to_string(), json!(name));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(project_id), Some(case_id)) = (
            id_of(&created, "projectId"),
            id_of(&created, "securityCaseId"),
        ) else {
            return Ok(created);
        };
        if text_of(&created, "kind") == Some(KIND_EVENT) {
            return Ok(created);
        }
        let author = id_of(&created, "createdByUserId")
            .or_else(|| on_create.create_by.props.user_id.clone());
        let url = match created.get("url") {
            Some(Value::Object(wire)) => wire.get("value").and_then(Value::as_str),
            url => url.and_then(Value::as_str),
        };
        let line = lines::evidence_added(
            text_of(&created, "name").unwrap_or_default(),
            truthy_text_of(&created, "sha256"),
            url.filter(|url| !url.is_empty()),
        );
        record(
            ctx.service,
            (&project_id, &case_id),
            &line,
            GRAY_500,
            author.as_deref(),
        )
        .await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if data.contains_key("name") {
            let name = read_name(data.get("name"));
            if name.is_empty() {
                return Err(bad_data("Evidence needs a name."));
            }
            data.insert("name".to_string(), json!(name));
        }
        check_description(data.get("description"))?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId", "securityCaseId", "name"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(Removed(rows)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(Removed(rows)) = on_delete.carry_forward.take::<Removed>() else {
            return Ok(());
        };
        let author = on_delete.delete_by.props.user_id.as_deref();
        for (row, _) in changed(&rows, deleted_ids) {
            if let (Some(project_id), Some(case_id)) =
                (id_of(row, "projectId"), id_of(row, "securityCaseId"))
            {
                let line = lines::evidence_removed(text_of(row, "name").unwrap_or_default());
                record(ctx.service, (&project_id, &case_id), &line, RED_500, author).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_an_http_address_and_a_name_fits() {
        for (url, is_read) in [
            (json!("https://tickets.example/7"), true),
            (
                json!({"_type": "URL", "value": "http://tickets.example"}),
                true,
            ),
            (json!("ftp://files.example/x"), false),
            (json!("javascript:alert(1)"), false),
            (json!(" "), false),
            (json!(7), false),
        ] {
            assert_eq!(read_url(Some(&url)).is_ok(), is_read, "{url}");
        }
        assert_eq!(
            read_name(Some(&json!(format!(" {} ", "n".repeat(600))))).len(),
            500
        );
        assert_eq!(read_name(None), "");
        assert!(check_description(Some(&json!("d".repeat(5001)))).is_err());
        assert!(check_description(Some(&Value::Null)).is_ok());
    }
}
