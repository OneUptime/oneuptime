//! `FormHooks` (`ModelHooks` for `Form`, including branding image and target RBAC checks, and the
//! records a form names).

use super::project_references::{check_records_named, FormParts};
use super::schema::{
    assert_valid_share_key, get_default_form_fields, BrandingCheckForm, FileFacts, FormTargetType,
    BRANDING_IMAGES,
};
use super::validate_fields::{is_valid_uuid, validate_form_fields};
use super::validate_settings::{
    validate_form_ip_allowlist, validate_form_target_settings, validate_form_templates,
};
use super::*;
use crate::js;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ou_db_pg::relation_id;
use ou_db_pg::table_permission::{
    check_table_level_block_permissions, check_table_level_permissions, ModelPermissions,
};
use ou_db_pg::{
    decode_bytea_value, CreateBy, DatabaseRequestType, DbError, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

/// Hooks for `Form` (`FormService`).
#[derive(Clone, Default)]
pub struct FormHooks {
    postgres: Option<PgPool>,
}

impl std::fmt::Debug for FormHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FormHooks")
            .field("postgres", &self.postgres.is_some())
            .finish()
    }
}

impl FormHooks {
    /// Creates `FormHooks` backed by an optional PostgreSQL pool for branding file metadata checks.
    pub fn new(postgres: Option<PgPool>) -> Self {
        Self { postgres }
    }

    async fn load_file_facts(
        &self,
        ctx: HookContext<'_>,
        file_id: &str,
    ) -> Result<Option<FileFacts>, DbError> {
        let Ok(uuid) = Uuid::parse_str(file_id) else {
            return Ok(None);
        };
        if let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            let row = sqlx::query(
                r#"SELECT "fileType", octet_length("file")::bigint AS "size", "projectId"::text AS "projectId"
                   FROM "File"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uuid)
            .fetch_optional(pool)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
            let Some(row) = row else {
                return Ok(None);
            };
            let file_type: String = row.try_get("fileType").unwrap_or_default();
            let size_i64: i64 = row.try_get("size").unwrap_or(0);
            let size = usize::try_from(size_i64).unwrap_or(0);
            let project_id: Option<String> = row.try_get("projectId").ok().flatten();
            return Ok(Some(FileFacts {
                file_type,
                size,
                project_id,
            }));
        }

        let Some(file_table) = find_pg_table("File") else {
            return Ok(None);
        };
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("fileType".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("file".to_string(), Value::Bool(true)),
        ]);
        let found = ctx
            .service
            .find_one_by_id(
                file_table,
                uuid,
                Some(&select),
                &InteractionProps::root_no_hooks(),
            )
            .await?;
        let Some(row) = found else {
            return Ok(None);
        };
        let file_type = row
            .get("fileType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let project_id = row
            .get("projectId")
            .and_then(relation_id::read)
            .map(|id| id.to_ascii_lowercase());
        let size = row.get("file").map_or(0, byte_length_of_file_value);
        Ok(Some(FileFacts {
            file_type,
            size,
            project_id,
        }))
    }

    async fn assert_valid_branding_images(
        &self,
        ctx: HookContext<'_>,
        values: &mut PgRow,
        forms: &[BrandingCheckForm],
    ) -> Result<(), DbError> {
        for image in BRANDING_IMAGES {
            for key in [image.id_column, image.relation_column] {
                if values.get(key).and_then(Value::as_str) == Some("") {
                    values.insert(key.to_string(), Value::Null);
                }
            }

            let file_id = relation_id::read_consistent(
                values,
                &[image.id_column, image.relation_column],
                image.name,
            )?;
            let Some(file_id) = file_id else {
                continue;
            };

            let mut facts_cache: Option<Option<FileFacts>> = None;

            for form in forms {
                let held = match image.id_column {
                    "logoFileId" => form.logo_file_id.as_deref(),
                    _ => form.favicon_file_id.as_deref(),
                };
                if held.is_some_and(|h| h.eq_ignore_ascii_case(&file_id)) {
                    continue;
                }

                let facts = match &facts_cache {
                    Some(cached) => cached.as_ref(),
                    None => {
                        let loaded = if is_valid_uuid(&file_id) {
                            self.load_file_facts(ctx, &file_id).await?
                        } else {
                            None
                        };
                        facts_cache = Some(loaded);
                        facts_cache.as_ref().and_then(Option::as_ref)
                    }
                };

                let is_forms_own = match (
                    facts.and_then(|f| f.project_id.as_deref()),
                    form.project_id.as_deref(),
                ) {
                    (Some(file_proj), Some(form_proj)) => {
                        js::trim(file_proj).eq_ignore_ascii_case(js::trim(form_proj))
                    }
                    _ => false,
                };

                if !is_forms_own {
                    return Err(DbError::BadData(image.not_found_message.to_string()));
                }

                let Some(facts) = facts else {
                    return Err(DbError::BadData(image.not_found_message.to_string()));
                };

                let normalized_type = js::trim(&facts.file_type).to_ascii_lowercase();
                if !image.allowed_types.contains(&normalized_type.as_str()) {
                    return Err(DbError::BadData(image.type_message.to_string()));
                }
                if facts.size == 0 {
                    return Err(DbError::BadData(image.not_found_message.to_string()));
                }
                if facts.size > image.max_bytes {
                    return Err(DbError::BadData(image.too_large_message.to_string()));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn byte_length_of_file_value(value: &Value) -> usize {
    if let Ok(bytes) = decode_bytea_value("file", value) {
        return bytes.len();
    }
    if let Some(s) = value.as_str() {
        if let Ok(decoded) = BASE64_STANDARD.decode(s) {
            return decoded.len();
        }
        return s.len();
    }
    0
}

pub(super) fn assert_may_set_up_target(
    target_type: FormTargetType,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let Some(target_table) = find_pg_table(target_type.target_table_name()) else {
        return Ok(());
    };
    let model = ModelPermissions::for_table(target_table);
    let wrap = |err: DbError| match err {
        DbError::NotAuthorized(msg) => {
            DbError::NotAuthorized(format!("{} {msg}", target_type.permission_prefix()))
        }
        other => other,
    };
    check_table_level_permissions(&model, props, DatabaseRequestType::Create).map_err(wrap)?;
    check_table_level_block_permissions(&model, props, DatabaseRequestType::Create)
        .map_err(wrap)?;
    Ok(())
}

fn read_target_type_for_create(value: Option<&Value>) -> Result<FormTargetType, DbError> {
    match value {
        None | Some(Value::Null) => Ok(FormTargetType::Incident),
        Some(Value::String(s)) => FormTargetType::parse(s)
            .ok_or_else(|| DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string())),
        Some(_) => Err(DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string())),
    }
}

#[async_trait]
impl ModelHooks for FormHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Never keep a caller-supplied shareKey; `on_create_permitted` stamps a fresh UUIDv4.
        create_by.data.remove("shareKey");

        let target_type = read_target_type_for_create(create_by.data.get("targetType"))?;
        create_by.data.insert(
            "targetType".to_string(),
            Value::String(target_type.as_str().to_string()),
        );

        assert_may_set_up_target(target_type, &create_by.props)?;

        if create_by.data.get("fields").is_none_or(Value::is_null) {
            create_by
                .data
                .insert("fields".to_string(), get_default_form_fields(target_type));
        }

        if let Some(fields) = create_by.data.get("fields") {
            if let Some(problem) = validate_form_fields(fields, target_type) {
                return Err(DbError::BadData(problem));
            }
        }
        if let Some(settings) = create_by.data.get("targetSettings") {
            if let Some(problem) = validate_form_target_settings(settings, target_type) {
                return Err(DbError::BadData(problem));
            }
        }
        if let Some(templates) = create_by.data.get("templates") {
            if let Some(problem) = validate_form_templates(templates) {
                return Err(DbError::BadData(problem));
            }
        }
        if let Some(ip_whitelist) = create_by.data.get("ipWhitelist") {
            if let Some(problem) = validate_form_ip_allowlist(ip_whitelist) {
                return Err(DbError::BadData(problem));
            }
        }

        let project_id = match create_by.props.normalized_tenant_id() {
            Some(id) => Some(id),
            None => {
                relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?
            }
        };
        self.assert_valid_branding_images(
            ctx,
            &mut create_by.data,
            &[BrandingCheckForm {
                project_id: project_id.clone(),
                logo_file_id: None,
                favicon_file_id: None,
            }],
        )
        .await?;
        if let Some(project_id) = project_id {
            let written = FormParts {
                settings: create_by.data.get("targetSettings"),
                questions: create_by.data.get("fields"),
            };
            let held = FormParts::default();
            check_records_named(ctx.service, &project_id, target_type, written, held).await?;
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        on_create.create_by.data.insert(
            "shareKey".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(ip_whitelist) = update_by.data.get("ipWhitelist") {
            if let Some(problem) = validate_form_ip_allowlist(ip_whitelist) {
                return Err(DbError::BadData(problem));
            }
        }

        if let Some(share_key) = update_by.data.get("shareKey") {
            assert_valid_share_key(share_key)?;
        }

        let new_target_type = match update_by.data.get("targetType") {
            None => None,
            Some(Value::String(s)) => {
                let parsed = FormTargetType::parse(s)
                    .ok_or_else(|| DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string()))?;
                assert_may_set_up_target(parsed, &update_by.props)?;
                Some(parsed)
            }
            Some(_) => return Err(DbError::BadData(FORM_TARGET_TYPE_MESSAGE.to_string())),
        };

        if let Some(templates) = update_by.data.get("templates") {
            if let Some(problem) = validate_form_templates(templates) {
                return Err(DbError::BadData(problem));
            }
        }

        let changes_branding = BRANDING_IMAGES.iter().any(|img| {
            update_by.data.contains_key(img.id_column)
                || update_by.data.contains_key(img.relation_column)
        });
        let changes_questions = update_by.data.contains_key("fields");
        let changes_target = new_target_type.is_some();
        let changes_settings = update_by.data.contains_key("targetSettings");
        let changes_templates = update_by.data.contains_key("templates");

        if !changes_branding
            && !changes_questions
            && !changes_target
            && !changes_settings
            && !changes_templates
        {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        if changes_branding {
            select.insert("logoFileId".to_string(), Value::Bool(true));
            select.insert("faviconFileId".to_string(), Value::Bool(true));
        }
        if changes_questions || changes_target || changes_settings || changes_templates {
            select.insert("targetType".to_string(), Value::Bool(true));
            select.insert("fields".to_string(), Value::Bool(true));
            select.insert("targetSettings".to_string(), Value::Bool(true));
        }

        let forms = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        // The project what a form names must be of: the request's for a teammate, the form's own
        // for OneUptime and a master admin.
        let held_to = if update_by.props.is_root || update_by.props.is_master_admin {
            None
        } else {
            update_by.props.normalized_tenant_id()
        };
        if changes_branding {
            let check_forms: Vec<BrandingCheckForm> = forms
                .iter()
                .map(|form| {
                    let form_project_id = form.get("projectId").and_then(relation_id::read);
                    let is_projects_own = held_to.as_deref().is_none_or(|h| {
                        form_project_id
                            .as_deref()
                            .is_some_and(|fp| fp.eq_ignore_ascii_case(h))
                    });
                    BrandingCheckForm {
                        project_id: held_to.clone().or(form_project_id),
                        logo_file_id: if is_projects_own {
                            form.get("logoFileId").and_then(relation_id::read)
                        } else {
                            None
                        },
                        favicon_file_id: if is_projects_own {
                            form.get("faviconFileId").and_then(relation_id::read)
                        } else {
                            None
                        },
                    }
                })
                .collect();
            self.assert_valid_branding_images(ctx, &mut update_by.data, &check_forms)
                .await?;
        }

        if changes_questions || changes_target || changes_settings || changes_templates {
            let empty_array = Value::Array(Vec::new());
            for form in &forms {
                let target_type = new_target_type.unwrap_or_else(|| {
                    form.get("targetType")
                        .and_then(Value::as_str)
                        .and_then(FormTargetType::parse)
                        .unwrap_or(FormTargetType::Incident)
                });

                assert_may_set_up_target(target_type, &update_by.props)?;

                let effective_fields = if changes_questions {
                    match update_by.data.get("fields") {
                        Some(Value::Null) | None => &empty_array,
                        Some(v) => v,
                    }
                } else {
                    form.get("fields").unwrap_or(&empty_array)
                };

                let effective_settings = if changes_settings {
                    update_by.data.get("targetSettings")
                } else {
                    form.get("targetSettings")
                };

                if changes_questions || changes_target {
                    if let Some(problem) = validate_form_fields(effective_fields, target_type) {
                        return Err(DbError::BadData(problem));
                    }
                }

                if changes_settings || changes_target {
                    if let Some(settings) = effective_settings {
                        if let Some(problem) = validate_form_target_settings(settings, target_type)
                        {
                            return Err(DbError::BadData(problem));
                        }
                    }
                }

                let project_id = held_to
                    .clone()
                    .or_else(|| form.get("projectId").and_then(relation_id::read));
                if let Some(project_id) = project_id {
                    let written = FormParts {
                        settings: effective_settings.filter(|_| changes_settings || changes_target),
                        questions: (changes_questions || changes_target)
                            .then_some(effective_fields),
                    };
                    // A form that creates something else now holds nothing of it yet.
                    let held = if changes_target {
                        FormParts::default()
                    } else {
                        FormParts {
                            settings: form.get("targetSettings"),
                            questions: form.get("fields"),
                        }
                    };
                    check_records_named(ctx.service, &project_id, target_type, written, held)
                        .await?;
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }
}
