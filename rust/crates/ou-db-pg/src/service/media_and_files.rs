//! Attached-file cleanup, ShownImages/PublishedImages tracking, and ProjectUsageChanged announcements.

use super::*;
use crate::access_changes::{AccessChange, AccessChangeAnnouncer};
use crate::custom_field_files::FilesLetGo;
use crate::metadata::{find_column, join_table_columns};
use crate::product_usage;
use crate::relation_id;
use ou_config::each_once;
use ou_schema_ir::PgTableDescriptor;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

impl PgService {
    /// Best-effort post-create media (`ShownImages`, `PublishedImages`) and
    /// `ProjectUsageChanged` announcement (`#14421` Finding 7, `#14486` Finding 8).
    pub(super) async fn after_create_media_and_usage(
        &self,
        table: &PgTableDescriptor,
        record_id: Uuid,
        persisted: &PgRow,
        tenant_id: Option<&str>,
    ) {
        let Some(project_id) = resolve_row_project_uuid(table, persisted, tenant_id) else {
            return;
        };
        if let Some(pool) = self.primary_pool() {
            record_shown_images_for_rows(pool, table, &[(record_id, project_id)], persisted).await;
            publish_images_after_create(pool, table, record_id, project_id).await;
        }
        self.tell_of_product_usage(table, project_id, Some(record_id))
            .await;
    }

    /// The projects of the rows `ids` of `table` that a delete is about to take, when it may
    /// take a product's last record with them; none for a table no product counts. Read before
    /// the delete, for [`Self::tell_of_product_usage`] after it.
    pub(super) async fn projects_a_delete_may_empty(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
    ) -> Vec<Uuid> {
        let is_counted =
            self.access_changes.is_some() && product_usage::is_counted(table.table_name);
        let Some(pool) = self.primary_pool().filter(|_| is_counted) else {
            return Vec::new();
        };
        let read = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "projectId" FROM "{}"
               WHERE "_id" = ANY($1) AND "projectId" IS NOT NULL AND "deletedAt" IS NULL"#,
            table.table_name
        )))
        .bind(ids)
        .fetch_all(pool)
        .await;
        read.unwrap_or_else(|error| {
            tracing::warn!(
                table = table.table_name,
                %error,
                "Could not read the projects of the records a delete takes: their open pages are not told when a product is empty"
            );
            Vec::new()
        })
    }

    /// Tells the project's open pages that what it uses changed, when `made` is the first record
    /// of a product, or, with none, when a product's last record is gone
    /// (`ProjectUsageCache.afterCreate`, `afterDelete`): the products menu stops saying "Not set
    /// up", or says it again. A question the database does not answer fails no write.
    pub(super) async fn tell_of_product_usage(
        &self,
        table: &PgTableDescriptor,
        project_id: Uuid,
        made: Option<Uuid>,
    ) {
        let (Some(announcer), Some(pool)) = (&self.access_changes, self.primary_pool()) else {
            return;
        };
        match product_usage::usage_changed(pool, table.table_name, project_id, made).await {
            Ok(false) => {}
            Ok(true) => {
                let project_id = project_id.to_string();
                announcer
                    .announce(AccessChange::ProjectUsageChanged { project_id })
                    .await;
            }
            Err(error) => tracing::warn!(
                table = table.table_name,
                %project_id,
                %error,
                "Could not read whether a project uses other products now: its open pages are not told"
            ),
        }
    }

    pub(super) async fn snapshot_published_images_before_update(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
        written_scalars: &PgRow,
    ) -> HashMap<Uuid, HashSet<String>> {
        let Some(pool) = self.primary_pool() else {
            return HashMap::new();
        };
        if ids.is_empty() || !update_affects_published_images(table.table_name, written_scalars) {
            return HashMap::new();
        }
        match read_currently_published_tokens_for_rows(pool, table.table_name, ids, true).await {
            Ok(tokens) => tokens,
            Err(error) => {
                tracing::error!(
                    table = table.table_name,
                    %error,
                    "Could not read published images before update; keeping current image visibility"
                );
                HashMap::new()
            }
        }
    }

    pub(super) async fn after_update_media(
        &self,
        table: &PgTableDescriptor,
        updated_ids: &[Uuid],
        written_scalars: &PgRow,
        before_published: HashMap<Uuid, HashSet<String>>,
    ) {
        let Some(pool) = self.primary_pool() else {
            return;
        };
        if updated_ids.is_empty() {
            return;
        }
        // 1. ShownImages: record tokens written into image columns of updated rows.
        let image_cols = get_image_columns_for_table(table);
        let written_image_cols: Vec<&str> = image_cols
            .into_iter()
            .filter(|col| written_scalars.get(*col).is_some_and(|v| !v.is_null()))
            .collect();
        if !written_image_cols.is_empty() {
            let mut tokens: Vec<String> = Vec::new();
            for col in &written_image_cols {
                if let Some(val) = written_scalars.get(*col) {
                    for tok in extract_image_tokens_from_value(val) {
                        if !tokens.contains(&tok) {
                            tokens.push(tok);
                        }
                    }
                }
            }
            if !tokens.is_empty() {
                if let Some(tc) = table.tenant_column {
                    match fetch_record_project_pairs(pool, table.table_name, tc, updated_ids).await
                    {
                        Ok(row_projects) if !row_projects.is_empty() => {
                            exec_record_shown_images(
                                pool,
                                table.table_name,
                                &row_projects,
                                &tokens,
                            )
                            .await;
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::error!(
                                table = table.table_name,
                                %error,
                                "Could not read project ids for updated records to record shown images"
                            );
                        }
                    }
                }
            }
        }

        // 2. PublishedImages: publish newly shown tokens and unpublish dropped tokens.
        // If reading the post-update rows fails, keep every image as it is rather than treating
        // the failed read as "no images shown" (#21738).
        if update_affects_published_images(table.table_name, written_scalars) {
            let after_published = match read_currently_published_tokens_for_rows(
                pool,
                table.table_name,
                updated_ids,
                true,
            )
            .await
            {
                Ok(tokens) => tokens,
                Err(error) => {
                    tracing::error!(
                        table = table.table_name,
                        %error,
                        "Could not read published images after update; keeping images as they are"
                    );
                    return;
                }
            };
            for (pid, tokens) in &after_published {
                if !tokens.is_empty() {
                    let tok_list: Vec<String> = tokens.iter().cloned().collect();
                    set_files_public_by_tokens(pool, *pid, &tok_list, true).await;
                }
            }
            for (pid, prev_tokens) in before_published {
                let after_set = after_published.get(&pid);
                let dropped: Vec<String> = prev_tokens
                    .into_iter()
                    .filter(|t| after_set.is_none_or(|a| !a.contains(t)))
                    .collect();
                if !dropped.is_empty() {
                    unpublish_tokens_if_unused(pool, pid, &dropped).await;
                }
            }
        }
    }

    /// Makes the images in `markdown` public, which goes out to people who are not signed in, as
    /// the email of a status page's subscriber does (`syncIsPublicForMarkdownImages`): those of
    /// `project_id` alone. They stay public, as what went out still shows them.
    pub async fn publish_images(&self, project_id: Uuid, markdown: &str) {
        if let Some(pool) = self.primary_pool() {
            let tokens = extract_image_tokens_from_str(markdown);
            set_files_public_by_tokens(pool, project_id, &tokens, true).await;
        }
    }

    pub(super) async fn snapshot_released_files_before_delete(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
    ) -> HashMap<Uuid, HashSet<Uuid>> {
        let Some(pool) = self.primary_pool() else {
            return HashMap::new();
        };
        if ids.is_empty() {
            return HashMap::new();
        }
        collect_released_files_for_deleted_rows(pool, table.table_name, ids).await
    }

    pub(super) async fn snapshot_published_images_before_delete(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
    ) -> HashMap<Uuid, HashSet<String>> {
        let Some(pool) = self.primary_pool() else {
            return HashMap::new();
        };
        if ids.is_empty() || !delete_affects_published_images(table.table_name) {
            return HashMap::new();
        }
        match read_currently_published_tokens_for_rows(pool, table.table_name, ids, true).await {
            Ok(tokens) => tokens,
            Err(error) => {
                tracing::error!(
                    table = table.table_name,
                    %error,
                    "Could not read published images before delete; keeping current image visibility"
                );
                HashMap::new()
            }
        }
    }

    /// Deletes those of `files`, which the custom fields of `project_id`'s records held until now,
    /// that nothing holds any more: for a write of custom fields around [`Self::update_by`],
    /// which does so itself ([`crate::custom_field_files::files_let_go`]).
    pub async fn delete_files_let_go(&self, project_id: Uuid, files: HashSet<Uuid>) {
        self.delete_unheld_files(&HashMap::from([(project_id, files)]))
            .await;
    }

    /// The same for the files that records of each project let go of. The records are written, so
    /// what fails is logged, and the files stay.
    pub(super) async fn delete_unheld_files(&self, let_go: &FilesLetGo) {
        let Some(pool) = self.primary_pool() else {
            return;
        };
        for (&project_id, files) in let_go {
            let files = files.iter().copied().collect();
            if let Err(error) = delete_unheld_files_of(pool, project_id, files).await {
                tracing::warn!(
                    %project_id,
                    %error,
                    "Could not delete the files that records let go of: they stay"
                );
            }
        }
    }

    pub(super) async fn after_delete_media_and_files(
        &self,
        table: &PgTableDescriptor,
        deleted_ids: &[Uuid],
        released_files: FilesLetGo,
        before_delete_published: HashMap<Uuid, HashSet<String>>,
    ) {
        let Some(pool) = self.primary_pool() else {
            return;
        };
        self.delete_unheld_files(&released_files).await;
        if table.table_name == "Project" && !deleted_ids.is_empty() {
            make_project_files_private(pool, deleted_ids).await;
            return;
        }
        for (pid, tokens) in before_delete_published {
            if !tokens.is_empty() {
                let tok_list: Vec<String> = tokens.into_iter().collect();
                unpublish_tokens_if_unused(pool, pid, &tok_list).await;
            }
        }
    }
}

// ============================================================================
// AttachedFiles + CustomFieldFiles Delete Cleanup (`#14406` Finding 5),
// ShownImages + PublishedImages (`#14421` Finding 7), and ProjectUsageChanged
// (`#14486` Finding 8)
// ============================================================================

const IMAGE_ACCESS_TOKEN_SEGMENT: &str = "/file/image/access-token/";

const CUSTOM_FIELD_RECORD_TABLES: &[&str] = &[
    "Incident",
    "IncidentTemplate",
    "Alert",
    "Monitor",
    "MonitorTemplate",
    "ScheduledMaintenance",
    "ScheduledMaintenanceTemplate",
    "StatusPage",
    "OnCallDutyPolicy",
    "Team",
    "ProjectUserProfile",
    "InventoryItem",
    "SecurityCase",
    "Service",
];

const MARKDOWN_IN_JSON_TABLES: &[(&str, &[&str])] = &[
    ("Monitor", &["monitorSteps"]),
    ("MonitorTemplate", &["monitorSteps"]),
    ("SecurityPlaybook", &["steps"]),
];

struct AttachmentSourceSpec {
    parent_table: &'static str,
    join_table: &'static str,
    join_column: &'static str,
    through: Option<(&'static str, &'static str)>,
}

const ATTACHMENT_SOURCE_SPECS: &[AttachmentSourceSpec] = &[
    AttachmentSourceSpec {
        parent_table: "Incident",
        join_table: "IncidentPostmortemAttachmentFile",
        join_column: "incidentId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "StatusPageAnnouncement",
        join_table: "StatusPageAnnouncementFile",
        join_column: "statusPageAnnouncementId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "IncidentInternalNote",
        join_table: "IncidentInternalNoteFile",
        join_column: "incidentInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "Incident",
        join_table: "IncidentInternalNoteFile",
        join_column: "incidentInternalNoteId",
        through: Some(("IncidentInternalNote", "incidentId")),
    },
    AttachmentSourceSpec {
        parent_table: "IncidentPublicNote",
        join_table: "IncidentPublicNoteFile",
        join_column: "incidentPublicNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "Incident",
        join_table: "IncidentPublicNoteFile",
        join_column: "incidentPublicNoteId",
        through: Some(("IncidentPublicNote", "incidentId")),
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisodeInternalNote",
        join_table: "IncidentEpisodeInternalNoteFile",
        join_column: "incidentEpisodeInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisode",
        join_table: "IncidentEpisodeInternalNoteFile",
        join_column: "incidentEpisodeInternalNoteId",
        through: Some(("IncidentEpisodeInternalNote", "incidentEpisodeId")),
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisodePublicNote",
        join_table: "IncidentEpisodePublicNoteFile",
        join_column: "incidentEpisodePublicNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisode",
        join_table: "IncidentEpisodePublicNoteFile",
        join_column: "incidentEpisodePublicNoteId",
        through: Some(("IncidentEpisodePublicNote", "incidentEpisodeId")),
    },
    AttachmentSourceSpec {
        parent_table: "AlertInternalNote",
        join_table: "AlertInternalNoteFile",
        join_column: "alertInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "Alert",
        join_table: "AlertInternalNoteFile",
        join_column: "alertInternalNoteId",
        through: Some(("AlertInternalNote", "alertId")),
    },
    AttachmentSourceSpec {
        parent_table: "AlertEpisodeInternalNote",
        join_table: "AlertEpisodeInternalNoteFile",
        join_column: "alertEpisodeInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "AlertEpisode",
        join_table: "AlertEpisodeInternalNoteFile",
        join_column: "alertEpisodeInternalNoteId",
        through: Some(("AlertEpisodeInternalNote", "alertEpisodeId")),
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenanceInternalNote",
        join_table: "ScheduledMaintenanceInternalNoteFile",
        join_column: "scheduledMaintenanceInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenance",
        join_table: "ScheduledMaintenanceInternalNoteFile",
        join_column: "scheduledMaintenanceInternalNoteId",
        through: Some(("ScheduledMaintenanceInternalNote", "scheduledMaintenanceId")),
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenancePublicNote",
        join_table: "ScheduledMaintenancePublicNoteFile",
        join_column: "scheduledMaintenancePublicNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenance",
        join_table: "ScheduledMaintenancePublicNoteFile",
        join_column: "scheduledMaintenancePublicNoteId",
        through: Some(("ScheduledMaintenancePublicNote", "scheduledMaintenanceId")),
    },
];

struct PublishedParentSpec {
    table_name: &'static str,
    foreign_key: &'static str,
    shown_when: &'static [&'static str],
    hidden_when: &'static [&'static str],
}

struct PublishedSurfaceSpec {
    table_name: &'static str,
    markdown_columns: &'static [&'static str],
    shown_when: &'static [&'static str],
    hidden_when: &'static [&'static str],
    shown_under: Option<PublishedParentSpec>,
    shown_from: Option<&'static str>,
}

const PUBLISHED_SURFACES: &[PublishedSurfaceSpec] = &[
    PublishedSurfaceSpec {
        table_name: "Incident",
        markdown_columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "Incident",
        markdown_columns: &["postmortemNote"],
        shown_when: &["isVisibleOnStatusPage", "showPostmortemOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "IncidentPublicNote",
        markdown_columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_under: Some(PublishedParentSpec {
            table_name: "Incident",
            foreign_key: "incidentId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &["isPrivate"],
        }),
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "IncidentEpisode",
        markdown_columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "IncidentEpisodePublicNote",
        markdown_columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_under: Some(PublishedParentSpec {
            table_name: "IncidentEpisode",
            foreign_key: "incidentEpisodeId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &["isPrivate"],
        }),
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "ScheduledMaintenance",
        markdown_columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "ScheduledMaintenancePublicNote",
        markdown_columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_under: Some(PublishedParentSpec {
            table_name: "ScheduledMaintenance",
            foreign_key: "scheduledMaintenanceId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &[],
        }),
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "StatusPageAnnouncement",
        markdown_columns: &["description"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: Some("showAnnouncementAt"),
    },
    PublishedSurfaceSpec {
        table_name: "StatusPage",
        markdown_columns: &["overviewPageDescription"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "StatusPageGroup",
        markdown_columns: &["description"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "StatusPageResource",
        markdown_columns: &["displayDescription"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "Form",
        markdown_columns: &["description", "successMessage"],
        shown_when: &["isEnabled"],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
];

/// Additional surface checked when deciding whether a token is still shown
/// (`PublishedImages.KEPT_MARKDOWN`).
const KEPT_PUBLISHED_SURFACES: &[PublishedSurfaceSpec] = &[PublishedSurfaceSpec {
    table_name: "Incident",
    markdown_columns: &["customFields"],
    shown_when: &["isVisibleOnStatusPage"],
    hidden_when: &["isPrivate"],
    shown_under: None,
    shown_from: None,
}];

/// Published child tables deleted via ON DELETE CASCADE when their parent is
/// deleted (`PublishedImages.CASCADES`).
const PUBLISHED_CASCADES: &[(&str, &str, &str)] = &[
    ("Incident", "IncidentPublicNote", "incidentId"),
    (
        "IncidentEpisode",
        "IncidentEpisodePublicNote",
        "incidentEpisodeId",
    ),
    (
        "ScheduledMaintenance",
        "ScheduledMaintenancePublicNote",
        "scheduledMaintenanceId",
    ),
    ("StatusPage", "StatusPageGroup", "statusPageId"),
    (
        "StatusPageGroup",
        "StatusPageGroup",
        "parentStatusPageGroupId",
    ),
    ("StatusPage", "StatusPageResource", "statusPageId"),
    ("StatusPageGroup", "StatusPageResource", "statusPageGroupId"),
    ("Monitor", "StatusPageResource", "monitorId"),
    ("MonitorGroup", "StatusPageResource", "monitorGroupId"),
    (
        "StatusPageMonitorRule",
        "StatusPageResource",
        "statusPageMonitorRuleId",
    ),
    (
        "StatusPageMonitorGroupRule",
        "StatusPageResource",
        "statusPageMonitorGroupRuleId",
    ),
    ("StatusPage", "StatusPageMonitorRule", "statusPageId"),
    (
        "StatusPageGroup",
        "StatusPageMonitorRule",
        "statusPageGroupId",
    ),
    ("StatusPage", "StatusPageMonitorGroupRule", "statusPageId"),
    (
        "StatusPageGroup",
        "StatusPageMonitorGroupRule",
        "statusPageGroupId",
    ),
];

fn resolve_row_project_uuid(
    table: &PgTableDescriptor,
    row: &PgRow,
    tenant_id: Option<&str>,
) -> Option<Uuid> {
    if let Some(tc) = table.tenant_column {
        if let Some(id_str) = row.get(tc).and_then(relation_id::read) {
            if let Ok(u) = Uuid::parse_str(id_str.trim()) {
                return Some(u);
            }
        }
    }
    tenant_id.and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn get_image_columns_for_table(table: &PgTableDescriptor) -> Vec<&'static str> {
    if table.tenant_column.is_none() {
        return Vec::new();
    }
    let mut cols: Vec<&'static str> = table
        .columns()
        .iter()
        .filter(|c| c.column_type == Some("Markdown"))
        .map(|c| c.name)
        .collect();
    if let Some((_, json_cols)) = MARKDOWN_IN_JSON_TABLES
        .iter()
        .find(|(name, _)| *name == table.table_name)
    {
        for col in *json_cols {
            if find_column(table, col).is_some() && !cols.contains(col) {
                cols.push(col);
            }
        }
    }
    if CUSTOM_FIELD_RECORD_TABLES.contains(&table.table_name)
        && find_column(table, "customFields").is_some()
        && !cols.contains(&"customFields")
    {
        cols.push("customFields");
    }
    cols
}

fn extract_image_tokens_from_str(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(IMAGE_ACCESS_TOKEN_SEGMENT) {
        let after = &rest[pos + IMAGE_ACCESS_TOKEN_SEGMENT.len()..];
        let tok: String = after
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
            .collect();
        if tok.len() >= 16 {
            out.push(tok);
        }
        rest = after;
    }
    each_once(out)
}

fn extract_image_tokens_from_value(value: &Value) -> Vec<String> {
    match value {
        Value::String(s) => extract_image_tokens_from_str(s),
        Value::Null | Value::Bool(_) | Value::Number(_) => Vec::new(),
        other => serde_json::to_string(other)
            .map(|s| extract_image_tokens_from_str(&s))
            .unwrap_or_default(),
    }
}

async fn exec_record_shown_images(
    pool: &PgPool,
    table_name: &str,
    row_projects: &[(Uuid, Uuid)],
    tokens: &[String],
) {
    if row_projects.is_empty() || tokens.is_empty() {
        return;
    }
    let record_ids: Vec<Uuid> = row_projects.iter().map(|(r, _)| *r).collect();
    let project_ids: Vec<Uuid> = row_projects.iter().map(|(_, p)| *p).collect();
    let sql = r#"INSERT INTO "ShownImage" ("projectId", "fileId", "recordTableName", "recordId", "version",
                     "createdByActorType")
                 SELECT DISTINCT "record"."projectId", "file"."_id", $1::text, "record"."recordId", 1,
                        'System'
                 FROM unnest($2::uuid[], $3::uuid[]) AS "record"("recordId", "projectId")
                 INNER JOIN "File" AS "file"
                   ON "file"."projectId" = "record"."projectId"
                  AND "file"."imageAccessToken" = ANY($4::text[])
                  AND "file"."deletedAt" IS NULL
                 ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING"#;
    if let Err(error) = sqlx::query(sql)
        .bind(table_name)
        .bind(&record_ids)
        .bind(&project_ids)
        .bind(tokens)
        .execute(pool)
        .await
    {
        tracing::error!(
            table = table_name,
            %error,
            "Could not record shown images in ShownImage"
        );
    }
}

async fn record_shown_images_for_rows(
    pool: &PgPool,
    table: &PgTableDescriptor,
    row_projects: &[(Uuid, Uuid)],
    written: &PgRow,
) {
    let image_cols = get_image_columns_for_table(table);
    if image_cols.is_empty() || row_projects.is_empty() {
        return;
    }
    let mut tokens: Vec<String> = Vec::new();
    for col in image_cols {
        if let Some(val) = written.get(col) {
            if !val.is_null() {
                for tok in extract_image_tokens_from_value(val) {
                    if !tokens.contains(&tok) {
                        tokens.push(tok);
                    }
                }
            }
        }
    }
    if !tokens.is_empty() {
        exec_record_shown_images(pool, table.table_name, row_projects, &tokens).await;
    }
}

async fn fetch_record_project_pairs(
    pool: &PgPool,
    table_name: &str,
    tenant_column: &str,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id", "{tenant_column}" FROM "{table_name}" WHERE "_id" = ANY($1::uuid[]) AND "{tenant_column}" IS NOT NULL"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let rid: Uuid = row.try_get("_id").ok()?;
            let pid: Uuid = row.try_get(tenant_column).ok()?;
            Some((rid, pid))
        })
        .collect())
}

fn update_affects_published_images(table_name: &str, written: &PgRow) -> bool {
    for spec in PUBLISHED_SURFACES {
        if spec.table_name == table_name
            && (spec
                .markdown_columns
                .iter()
                .any(|c| written.contains_key(*c))
                || spec.shown_when.iter().any(|c| written.contains_key(*c))
                || spec.hidden_when.iter().any(|c| written.contains_key(*c))
                || spec.shown_from.is_some_and(|c| written.contains_key(c)))
        {
            return true;
        }
        if let Some(ref parent) = spec.shown_under {
            if parent.table_name == table_name
                && (parent.shown_when.iter().any(|c| written.contains_key(*c))
                    || parent.hidden_when.iter().any(|c| written.contains_key(*c)))
            {
                return true;
            }
        }
    }
    false
}

fn delete_affects_published_images(table_name: &str) -> bool {
    PUBLISHED_SURFACES
        .iter()
        .any(|s| s.table_name == table_name)
        || PUBLISHED_CASCADES
            .iter()
            .any(|(parent, _, _)| *parent == table_name)
}

fn surface_visibility_conditions(alias: &str, spec: &PublishedSurfaceSpec) -> Vec<String> {
    let mut conds: Vec<String> = vec![format!(r#"{alias}."deletedAt" IS NULL"#)];
    for sw in spec.shown_when {
        conds.push(format!(r#"{alias}."{sw}" = true"#));
    }
    for hw in spec.hidden_when {
        conds.push(format!(r#"COALESCE({alias}."{hw}", false) = false"#));
    }
    if let Some(from_col) = spec.shown_from {
        conds.push(format!(
            r#"({alias}."{from_col}" IS NULL OR {alias}."{from_col}" <= now())"#
        ));
    }
    conds
}

fn parent_visibility_conditions(alias: &str, parent: &PublishedParentSpec) -> Vec<String> {
    let mut conds: Vec<String> = vec![format!(r#"{alias}."deletedAt" IS NULL"#)];
    for sw in parent.shown_when {
        conds.push(format!(r#"{alias}."{sw}" = true"#));
    }
    for hw in parent.hidden_when {
        conds.push(format!(r#"COALESCE({alias}."{hw}", false) = false"#));
    }
    conds
}

async fn read_tokens_from_surface_rows(
    pool: &PgPool,
    spec: &PublishedSurfaceSpec,
    id_filter_column: &str,
    ids: &[Uuid],
    out: &mut HashMap<Uuid, HashSet<String>>,
) -> Result<(), sqlx::Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let col_selects: Vec<String> = spec
        .markdown_columns
        .iter()
        .map(|c| format!(r#"r."{c}"::text AS "{c}""#))
        .collect();
    let mut where_conds = surface_visibility_conditions("r", spec);
    let join_clause = if let Some(ref parent) = spec.shown_under {
        where_conds.extend(parent_visibility_conditions("p", parent));
        format!(
            r#"INNER JOIN "{}" p ON p."_id" = r."{}""#,
            parent.table_name, parent.foreign_key
        )
    } else {
        String::new()
    };
    where_conds.push(format!(r#"r."{id_filter_column}" = ANY($1::uuid[])"#));
    let sql = format!(
        r#"SELECT r."projectId", {} FROM "{}" r {join_clause} WHERE {}"#,
        col_selects.join(", "),
        spec.table_name,
        where_conds.join(" AND ")
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await?;
    for row in rows {
        let Ok(pid) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        for col in spec.markdown_columns {
            if let Ok(Some(text)) = row.try_get::<Option<String>, _>(*col) {
                for tok in extract_image_tokens_from_str(&text) {
                    out.entry(pid).or_default().insert(tok);
                }
            }
        }
    }
    Ok(())
}

/// Walks `PUBLISHED_CASCADES` level by level from `(root_table, root_ids)` so multi-hop
/// cascades (such as nested `StatusPageGroup` hierarchies or `StatusPageGroup ->
/// StatusPageMonitorRule -> StatusPageResource`) are collected before the delete removes them.
async fn collect_cascaded_rows(
    pool: &PgPool,
    root_table: &str,
    root_ids: &[Uuid],
) -> Result<HashMap<&'static str, Vec<Uuid>>, sqlx::Error> {
    let mut seen: HashSet<(&str, Uuid)> = root_ids.iter().map(|&id| (root_table, id)).collect();
    let mut pending: Vec<(&str, Vec<Uuid>)> = vec![(root_table, root_ids.to_vec())];
    let mut cascaded: HashMap<&'static str, Vec<Uuid>> = HashMap::new();

    while !pending.is_empty() {
        let mut next: HashMap<&'static str, Vec<Uuid>> = HashMap::new();
        for (parent_table, parent_ids) in pending {
            if parent_ids.is_empty() {
                continue;
            }
            for &(cascade_parent, child_table, fk_col) in PUBLISHED_CASCADES {
                if cascade_parent != parent_table {
                    continue;
                }
                let sql = format!(
                    r#"SELECT "_id" FROM "{child_table}" WHERE "{fk_col}" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#
                );
                let child_ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                    .bind(&parent_ids)
                    .fetch_all(pool)
                    .await?;
                for cid in child_ids {
                    if seen.insert((child_table, cid)) {
                        cascaded.entry(child_table).or_default().push(cid);
                        next.entry(child_table).or_default().push(cid);
                    }
                }
            }
        }
        pending = next.into_iter().collect();
    }

    Ok(cascaded)
}

async fn read_currently_published_tokens_for_rows(
    pool: &PgPool,
    table_name: &str,
    ids: &[Uuid],
    include_cascaded_children: bool,
) -> Result<HashMap<Uuid, HashSet<String>>, sqlx::Error> {
    let mut out: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for spec in PUBLISHED_SURFACES {
        if spec.table_name == table_name {
            read_tokens_from_surface_rows(pool, spec, "_id", ids, &mut out).await?;
        }
    }
    if include_cascaded_children {
        let cascaded = collect_cascaded_rows(pool, table_name, ids).await?;
        for (child_table, child_ids) in cascaded {
            for spec in PUBLISHED_SURFACES {
                if spec.table_name == child_table {
                    read_tokens_from_surface_rows(pool, spec, "_id", &child_ids, &mut out).await?;
                }
            }
        }
    }
    Ok(out)
}

/// Marks every public file belonging to a deleted project private (`PROJECT_FILES_PRIVATE_SQL`),
/// preserving only files still referenced as a `Probe` or `AIAgent` icon.
async fn make_project_files_private(pool: &PgPool, project_ids: &[Uuid]) {
    if project_ids.is_empty() {
        return;
    }
    let changed = sqlx::query(
        r#"UPDATE "File" AS "file"
           SET "isPublic" = false, "updatedAt" = now()
           WHERE "file"."isPublic" = true
             AND "file"."projectId" = ANY($1::uuid[])
             AND NOT EXISTS (SELECT 1 FROM "Probe" WHERE "Probe"."iconFileId" = "file"."_id")
             AND NOT EXISTS (SELECT 1 FROM "AIAgent" WHERE "AIAgent"."iconFileId" = "file"."_id")"#,
    )
    .bind(project_ids)
    .execute(pool)
    .await;
    if let Err(error) = changed {
        tracing::error!(
            ?project_ids,
            %error,
            "Could not mark files of deleted project(s) private"
        );
    }
}

async fn set_files_public_by_tokens(
    pool: &PgPool,
    project_id: Uuid,
    tokens: &[String],
    is_public: bool,
) {
    if tokens.is_empty() {
        return;
    }
    let sql = if is_public {
        r#"UPDATE "File"
           SET "isPublic" = true, "updatedAt" = now()
           WHERE "projectId" = $1
             AND "imageAccessToken" = ANY($2::text[])
             AND "isPublic" IS DISTINCT FROM true
             AND "deletedAt" IS NULL"#
    } else {
        r#"UPDATE "File" AS "file"
           SET "isPublic" = false, "updatedAt" = now()
           WHERE "file"."projectId" = $1
             AND "file"."imageAccessToken" = ANY($2::text[])
             AND "file"."isPublic" IS DISTINCT FROM false
             AND "file"."deletedAt" IS NULL
             AND NOT EXISTS (SELECT 1 FROM "Probe" WHERE "Probe"."iconFileId" = "file"."_id")
             AND NOT EXISTS (SELECT 1 FROM "AIAgent" WHERE "AIAgent"."iconFileId" = "file"."_id")"#
    };
    let changed = sqlx::query(sql)
        .bind(project_id)
        .bind(tokens)
        .execute(pool)
        .await;
    if let Err(error) = changed {
        tracing::error!(
            %project_id,
            is_public,
            %error,
            "The images of a text could not be made public, or private again"
        );
    }
}

async fn publish_images_after_create(
    pool: &PgPool,
    table: &PgTableDescriptor,
    record_id: Uuid,
    project_id: Uuid,
) {
    if !PUBLISHED_SURFACES
        .iter()
        .any(|s| s.table_name == table.table_name)
    {
        return;
    }
    let shown = match read_currently_published_tokens_for_rows(
        pool,
        table.table_name,
        &[record_id],
        false,
    )
    .await
    {
        Ok(tokens) => tokens,
        Err(error) => {
            tracing::error!(
                table = table.table_name,
                %record_id,
                %project_id,
                %error,
                "Could not read published images after create; images may remain private until saved again"
            );
            return;
        }
    };
    if let Some(tokens) = shown.get(&project_id) {
        if !tokens.is_empty() {
            let tok_list: Vec<String> = tokens.iter().cloned().collect();
            set_files_public_by_tokens(pool, project_id, &tok_list, true).await;
        }
    }
}

/// Checks every public surface table for whether any token in `candidates` is still shown.
/// Returns `Err` on any database read failure so the caller keeps all candidate images as they
/// are rather than making an image private on a guess (Node `PublishedImages.findStillShown`, `#21738`).
async fn find_still_shown_tokens(
    pool: &PgPool,
    project_id: Uuid,
    candidates: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    let mut still_shown: HashSet<String> = HashSet::new();
    let candidate_patterns: Vec<String> = candidates
        .iter()
        .map(|t| format!("%{IMAGE_ACCESS_TOKEN_SEGMENT}{t}%"))
        .collect();

    for spec in PUBLISHED_SURFACES
        .iter()
        .chain(KEPT_PUBLISHED_SURFACES.iter())
    {
        if still_shown.len() >= candidates.len() {
            break;
        }
        let col_match_clauses: Vec<String> = spec
            .markdown_columns
            .iter()
            .map(|c| format!(r#"(r."{c}" IS NOT NULL AND r."{c}"::text LIKE ANY($2::text[]))"#))
            .collect();
        let col_selects: Vec<String> = spec
            .markdown_columns
            .iter()
            .map(|c| format!(r#"r."{c}"::text AS "{c}""#))
            .collect();
        let mut where_conds = surface_visibility_conditions("r", spec);
        where_conds.push(r#"r."projectId" = $1"#.to_string());
        where_conds.push(format!("({})", col_match_clauses.join(" OR ")));
        let join_clause = if let Some(ref parent) = spec.shown_under {
            where_conds.extend(parent_visibility_conditions("p", parent));
            format!(
                r#"INNER JOIN "{}" p ON p."_id" = r."{}""#,
                parent.table_name, parent.foreign_key
            )
        } else {
            String::new()
        };
        let sql = format!(
            r#"SELECT {} FROM "{}" r {join_clause} WHERE {}"#,
            col_selects.join(", "),
            spec.table_name,
            where_conds.join(" AND ")
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(&candidate_patterns)
            .fetch_all(pool)
            .await?;
        for row in rows {
            for col in spec.markdown_columns {
                if let Ok(Some(text)) = row.try_get::<Option<String>, _>(*col) {
                    for tok in extract_image_tokens_from_str(&text) {
                        if candidates.contains(&tok) {
                            still_shown.insert(tok);
                        }
                    }
                }
            }
        }
    }

    Ok(still_shown)
}

async fn unpublish_tokens_if_unused(pool: &PgPool, project_id: Uuid, candidates: &[String]) {
    if candidates.is_empty() {
        return;
    }
    let still_shown = match find_still_shown_tokens(pool, project_id, candidates).await {
        Ok(shown) => shown,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "Could not tell whether images are still shown, so they are kept as they are"
            );
            return;
        }
    };

    let to_hide: Vec<String> = candidates
        .iter()
        .filter(|t| !still_shown.contains(*t))
        .cloned()
        .collect();
    if !to_hide.is_empty() {
        set_files_public_by_tokens(pool, project_id, &to_hide, false).await;
    }
}

fn collect_uuids_in_json(value: &Value, out: &mut HashSet<Uuid>) {
    match value {
        Value::String(s) => {
            if let Ok(u) = Uuid::parse_str(s.trim()) {
                out.insert(u);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_uuids_in_json(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_uuids_in_json(v, out);
            }
        }
        _ => {}
    }
}

async fn collect_released_files_for_deleted_rows(
    pool: &PgPool,
    table_name: &str,
    ids: &[Uuid],
) -> HashMap<Uuid, HashSet<Uuid>> {
    let mut released: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();

    // 1. Attached files via direct or cascaded note join tables (`AttachedFiles.ts`).
    for src in ATTACHMENT_SOURCE_SPECS {
        if src.parent_table != table_name {
            continue;
        }
        let sql = match src.through {
            None => format!(
                r#"SELECT DISTINCT j."fileId", f."projectId"
                   FROM "{}" j
                   INNER JOIN "File" f ON f."_id" = j."fileId"
                   WHERE j."{}" = ANY($1::uuid[]) AND f."projectId" IS NOT NULL"#,
                src.join_table, src.join_column
            ),
            Some((note_table, note_fk)) => format!(
                r#"SELECT DISTINCT j."fileId", f."projectId"
                   FROM "{}" j
                   INNER JOIN "{note_table}" n ON n."_id" = j."{}"
                   INNER JOIN "File" f ON f."_id" = j."fileId"
                   WHERE n."{note_fk}" = ANY($1::uuid[]) AND f."projectId" IS NOT NULL"#,
                src.join_table, src.join_column
            ),
        };
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .fetch_all(pool)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    if let (Ok(fid), Ok(pid)) = (
                        row.try_get::<Uuid, _>("fileId"),
                        row.try_get::<Uuid, _>("projectId"),
                    ) {
                        released.entry(pid).or_default().insert(fid);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(
                    table = table_name,
                    join_table = src.join_table,
                    %error,
                    "Could not read attached files of deleted records; leaving them alone"
                );
            }
        }
    }

    // 2. Custom-field files held in `customFields` (`CustomFieldFiles.ts`).
    if CUSTOM_FIELD_RECORD_TABLES.contains(&table_name) {
        let sql = format!(
            r#"SELECT "projectId", "customFields" FROM "{table_name}"
               WHERE "_id" = ANY($1::uuid[])
                 AND "projectId" IS NOT NULL
                 AND "customFields" IS NOT NULL"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .fetch_all(pool)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    let Ok(pid) = row.try_get::<Uuid, _>("projectId") else {
                        continue;
                    };
                    let Ok(Some(cf)) = row.try_get::<Option<Value>, _>("customFields") else {
                        continue;
                    };
                    let mut candidates = HashSet::new();
                    collect_uuids_in_json(&cf, &mut candidates);
                    if !candidates.is_empty() {
                        let cand_vec: Vec<Uuid> = candidates.into_iter().collect();
                        match sqlx::query_scalar::<_, Uuid>(
                            r#"SELECT "_id" FROM "File" WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2"#,
                        )
                        .bind(&cand_vec)
                        .bind(pid)
                        .fetch_all(pool)
                        .await
                        {
                            Ok(real_files) => {
                                for fid in real_files {
                                    released.entry(pid).or_default().insert(fid);
                                }
                            }
                            Err(error) => {
                                tracing::warn!(
                                    table = table_name,
                                    project_id = %pid,
                                    %error,
                                    "Could not read custom-field file references of deleted records; leaving them alone"
                                );
                            }
                        }
                    }
                }
            }
            Err(error) => {
                tracing::warn!(
                    table = table_name,
                    %error,
                    "Could not read customFields of deleted records; leaving files alone"
                );
            }
        }
    }

    released
}

fn collect_file_reference_columns() -> Vec<(&'static str, String)> {
    let mut cols: Vec<(&'static str, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for table in ou_schema_ir::pg_tables() {
        for rel in table.relations() {
            if rel.target_table != "File" {
                continue;
            }
            if rel.relation_type == "many-to-one" {
                let fk = rel
                    .join_column
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("{}Id", rel.property_name));
                if find_column(table, &fk).is_some() {
                    let key = format!("{}.{fk}", table.table_name);
                    if seen.insert(key) {
                        cols.push((table.table_name, fk));
                    }
                }
            } else if rel.relation_type == "many-to-many" {
                if let Some(jt) = rel.join_table {
                    let (_, dst_col) = join_table_columns(table, rel);
                    let key = format!("{jt}.{dst_col}");
                    if seen.insert(key) {
                        cols.push((jt, dst_col));
                    }
                }
            }
        }
    }
    cols
}

/// Takes the files `held` out of `ids`.
fn leave_out(ids: &mut Vec<Uuid>, held: Vec<Uuid>) {
    let held: HashSet<Uuid> = held.into_iter().collect();
    ids.retain(|id| !held.contains(id));
}

/// Deletes those of the files `ids` of `project_id` that nothing holds: no custom field of the
/// project's records, deleted ones too, and no column that points at a file. When one of them
/// cannot be read, nothing is deleted.
async fn delete_unheld_files_of(
    pool: &PgPool,
    project_id: Uuid,
    mut ids: Vec<Uuid>,
) -> Result<(), sqlx::Error> {
    // A template's value is copied to what is made from it, and a monitor's to its incidents, so
    // several records may hold one file.
    for records in CUSTOM_FIELD_RECORD_TABLES {
        if ids.is_empty() {
            return Ok(());
        }
        let sql = format!(
            r#"SELECT "candidate"
               FROM unnest($2::uuid[]) AS "candidate"
               WHERE EXISTS (
                   SELECT 1 FROM "{records}" AS "record"
                   WHERE "record"."projectId" = $1
                     AND "record"."customFields" IS NOT NULL
                     AND "record"."customFields"::text LIKE '%' || "candidate"::text || '%'
               )"#
        );
        let held: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(&ids)
            .fetch_all(pool)
            .await?;
        leave_out(&mut ids, held);
    }
    for (table, column) in collect_file_reference_columns() {
        if ids.is_empty() {
            return Ok(());
        }
        let sql = format!(
            r#"SELECT DISTINCT "{column}" FROM "{table}" WHERE "{column}" = ANY($1::uuid[])"#
        );
        let held: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(&ids)
            .fetch_all(pool)
            .await?;
        leave_out(&mut ids, held);
    }
    sqlx::query(r#"DELETE FROM "File" WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2"#)
        .bind(&ids)
        .bind(project_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_images_of_a_text_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let image = |id: &String| format!("![]({IMAGE_ACCESS_TOKEN_SEGMENT}{id}) ");
        let text: String = ids.iter().chain(&ids[..1]).map(image).collect();
        assert_eq!(extract_image_tokens_from_str(&text), ids);
    }
}
