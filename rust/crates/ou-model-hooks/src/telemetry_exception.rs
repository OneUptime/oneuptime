//! Hooks for `TelemetryException` (Node's `TelemetryExceptionService`).
//!
//! - Hides merged and former-fingerprint exceptions on reads and counts unless the query
//!   explicitly filters by `_id`, `id`, `mergedIntoTelemetryExceptionId`, or
//!   `formerFingerprintOfTelemetryExceptionId`. One that names fingerprints also finds the
//!   exceptions that rows with them were merged into.
//! - Stamps `markedAsResolvedAt`/`markedAsResolvedByUserId` and
//!   `markedAsArchivedAt`/`markedAsArchivedByUserId` in `on_update_permitted` when `isResolved`
//!   or `isArchived` change.
//! - Inserts `TelemetryExceptionActivity` timeline entries on `on_update_success` for resolution,
//!   archive, and assignment changes.
//! - Bumps the Valkey `telemetry-exception-group-fingerprints-generation` generation token when
//!   `isResolved`, `isArchived`, or `mergedIntoTelemetryExceptionId` change, and on delete.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use crate::js;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, FindBy, HookContext, InteractionProps, ModelHooks, OnDelete,
    OnFind, OnUpdate, PgRow, UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Valkey cache generation namespace bumped on exception group/status mutations.
pub const GROUP_FINGERPRINTS_GENERATION_NAMESPACE: &str =
    "telemetry-exception-group-fingerprints-generation";

/// Model hooks for `TelemetryException`.
#[derive(Clone, Default)]
pub struct TelemetryExceptionHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for TelemetryExceptionHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryExceptionHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl TelemetryExceptionHooks {
    /// Creates `TelemetryExceptionHooks` with an optional Valkey `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn bump_projects(&self, project_ids: impl IntoIterator<Item = String>) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        let normalized: Vec<String> = project_ids
            .into_iter()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| !id.is_empty())
            .collect();
        bump_cache_generations(
            cache,
            GROUP_FINGERPRINTS_GENERATION_NAMESPACE,
            normalized,
            DEFAULT_GENERATION_TTL,
        )
        .await;
    }
}

#[derive(Debug, Clone)]
struct PriorExceptionRow {
    id: String,
    project_id: String,
    is_resolved: bool,
    is_archived: bool,
    assign_to_user_id: Option<String>,
    assign_to_team_id: Option<String>,
}

#[derive(Debug, Clone)]
struct ExceptionUpdateCarry {
    prior_rows: Vec<PriorExceptionRow>,
    new_is_resolved: Option<bool>,
    new_is_archived: Option<bool>,
    new_assign_to_user_id: Option<Option<String>>,
    new_assign_to_team_id: Option<Option<String>>,
    resolved_in_release_after: Option<String>,
    bumps_fingerprints_cache: bool,
}

fn should_hide_merged(query: &Map<String, Value>) -> bool {
    !query.contains_key("_id")
        && !query.contains_key("id")
        && !query.contains_key("mergedIntoTelemetryExceptionId")
        && !query.contains_key("formerFingerprintOfTelemetryExceptionId")
}

fn apply_hide_merged(query: &mut Map<String, Value>) {
    if should_hide_merged(query) {
        query.insert(
            "mergedIntoTelemetryExceptionId".to_string(),
            json!({ "_type": "IsNull" }),
        );
        query.insert(
            "formerFingerprintOfTelemetryExceptionId".to_string(),
            json!({ "_type": "IsNull" }),
        );
    }
}

/// The fingerprints `query` names exceptions by.
fn named_fingerprints(query: &Map<String, Value>) -> Vec<String> {
    let named = match query.get("fingerprint") {
        Some(Value::Object(operator))
            if matches!(
                operator.get("_type").and_then(Value::as_str),
                Some("Includes" | "EqualTo")
            ) =>
        {
            operator.get("value")
        }
        named => named,
    };
    let named = match named {
        Some(Value::Array(several)) => several.as_slice(),
        Some(one) => std::slice::from_ref(one),
        None => &[],
    };
    named
        .iter()
        .filter_map(Value::as_str)
        .filter(|fingerprint| !fingerprint.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// The fingerprints of the exceptions that rows with `fingerprints` were merged into, a row that
/// keeps an exception's former fingerprint included: in `project_id`, or in each row's own
/// project when the read is of several.
async fn fingerprints_merged_into(
    pool: &PgPool,
    project_id: Option<Uuid>,
    fingerprints: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT kept."fingerprint"
           FROM "TelemetryException" merged
           JOIN "TelemetryException" kept
             ON kept."_id" = merged."mergedIntoTelemetryExceptionId"
            AND kept."projectId" = merged."projectId"
            AND kept."deletedAt" IS NULL
           WHERE merged."fingerprint" = ANY($1)
             AND merged."mergedIntoTelemetryExceptionId" IS NOT NULL
             AND merged."deletedAt" IS NULL
             AND ($2::uuid IS NULL OR merged."projectId" = $2)
             AND kept."fingerprint" <> ''"#,
    )
    .bind(fingerprints)
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// Lets a read that names fingerprints also find the exceptions that rows with them were merged
/// into (Node's `withMergedFingerprintAliases`). The occurrences of a merged exception keep its
/// fingerprint, so a list looked up by the occurrences that match a filter would otherwise find
/// the merged row alone, which every list leaves out. Read as what the data means: who may see
/// the exceptions is decided after, as for every read. When it cannot be read, the list is
/// answered as asked.
async fn find_what_these_were_merged_into(
    ctx: HookContext<'_>,
    query: &mut Map<String, Value>,
    props: &InteractionProps,
) {
    let mut fingerprints = named_fingerprints(query);
    if fingerprints.is_empty() || !should_hide_merged(query) {
        return;
    }
    let Some(pool) = ctx.service.primary_pool() else {
        return;
    };
    let project_id = query
        .get("projectId")
        .and_then(Value::as_str)
        .or(props.tenant_id.as_deref())
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .filter(|_| !props.is_multi_tenant_request);
    match fingerprints_merged_into(pool, project_id, &fingerprints).await {
        Ok(merged_into) => {
            for fingerprint in merged_into {
                if !fingerprints.contains(&fingerprint) {
                    fingerprints.push(fingerprint);
                }
            }
            query.insert(
                "fingerprint".to_string(),
                json!({ "_type": "Includes", "value": fingerprints }),
            );
        }
        Err(error) => tracing::error!(
            %error,
            "Could not read the merged exceptions of a list by fingerprints; it is read without them"
        ),
    }
}

fn opt_trimmed_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn opt_eq_ci(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        (None, None) => true,
        _ => false,
    }
}

#[derive(Debug)]
struct ExceptionActivityDraft<'a> {
    project_id: &'a str,
    exception_id: &'a str,
    activity_type: &'a str,
    props: &'a InteractionProps,
    assignee_user_id: Option<&'a str>,
    assignee_team_id: Option<&'a str>,
    release: Option<&'a str>,
    is_assignee_notified: bool,
}

async fn insert_activity(ctx: HookContext<'_>, draft: ExceptionActivityDraft<'_>) {
    let Some(activity_table) = find_pg_table("TelemetryExceptionActivity") else {
        return;
    };
    let mut row = PgRow::new();
    row.insert(
        "projectId".to_string(),
        Value::String(draft.project_id.to_string()),
    );
    row.insert(
        "telemetryExceptionId".to_string(),
        Value::String(draft.exception_id.to_string()),
    );
    row.insert(
        "activityType".to_string(),
        Value::String(draft.activity_type.to_string()),
    );
    row.insert(
        "isAssigneeNotified".to_string(),
        Value::Bool(draft.is_assignee_notified),
    );
    if let Some(uid) = draft
        .props
        .user_id
        .as_deref()
        .map(js::trim)
        .filter(|s| !s.is_empty())
    {
        row.insert("userId".to_string(), Value::String(uid.to_string()));
    }
    if let Some(key_name) = draft
        .props
        .api_key_name
        .as_deref()
        .map(js::trim)
        .filter(|s| !s.is_empty())
    {
        row.insert(
            "apiKeyName".to_string(),
            Value::String(key_name.to_string()),
        );
    }
    if let Some(uid) = draft.assignee_user_id {
        row.insert("assigneeUserId".to_string(), Value::String(uid.to_string()));
    }
    if let Some(tid) = draft.assignee_team_id {
        row.insert("assigneeTeamId".to_string(), Value::String(tid.to_string()));
    }
    if let Some(rel) = draft.release.filter(|s| !s.is_empty()) {
        row.insert("release".to_string(), Value::String(rel.to_string()));
    }

    if let Err(err) = ctx
        .service
        .create(
            activity_table,
            row,
            &InteractionProps::root_no_hooks(),
            vec![],
        )
        .await
    {
        tracing::warn!(
            exception_id = draft.exception_id,
            activity_type = draft.activity_type,
            error = %err,
            "failed to record TelemetryExceptionActivity"
        );
    }
}

#[async_trait]
impl ModelHooks for TelemetryExceptionHooks {
    /// A count, and a count by group, counts what this finds.
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        find_what_these_were_merged_into(ctx, &mut find_by.query, &find_by.props).await;
        apply_hide_merged(&mut find_by.query);
        Ok(OnFind::new(find_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_resolved = update_by.data.contains_key("isResolved");
        let touches_archived = update_by.data.contains_key("isArchived");
        let touches_assign_user = update_by.data.contains_key("assignToUserId")
            || update_by.data.contains_key("assignToUser");
        let touches_assign_team = update_by.data.contains_key("assignToTeamId")
            || update_by.data.contains_key("assignToTeam");
        let touches_merged = update_by
            .data
            .contains_key("mergedIntoTelemetryExceptionId");

        let new_assign_to_user_id = if touches_assign_user {
            Some(read_consistent(
                &update_by.data,
                &["assignToUserId", "assignToUser"],
                "Assigned User",
            )?)
        } else {
            None
        };
        let new_assign_to_team_id = if touches_assign_team {
            Some(read_consistent(
                &update_by.data,
                &["assignToTeamId", "assignToTeam"],
                "Assigned Team",
            )?)
        } else {
            None
        };

        let bumps_fingerprints_cache = touches_resolved || touches_archived || touches_merged;
        let needs_prior = bumps_fingerprints_cache || touches_assign_user || touches_assign_team;

        if !needs_prior {
            return Ok(OnUpdate::new(update_by));
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("isResolved".to_string(), Value::Bool(true)),
            ("isArchived".to_string(), Value::Bool(true)),
            ("assignToUserId".to_string(), Value::Bool(true)),
            ("assignToTeamId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let prior_rows: Vec<PriorExceptionRow> = rows
            .iter()
            .filter_map(|row| {
                Some(PriorExceptionRow {
                    id: row.get("_id").and_then(Value::as_str)?.to_string(),
                    project_id: row.get("projectId").and_then(Value::as_str)?.to_string(),
                    is_resolved: row
                        .get("isResolved")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    is_archived: row
                        .get("isArchived")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    assign_to_user_id: opt_trimmed_str(row, "assignToUserId"),
                    assign_to_team_id: opt_trimmed_str(row, "assignToTeamId"),
                })
            })
            .collect();

        let carry = ExceptionUpdateCarry {
            prior_rows,
            new_is_resolved: update_by.data.get("isResolved").and_then(Value::as_bool),
            new_is_archived: update_by.data.get("isArchived").and_then(Value::as_bool),
            new_assign_to_user_id,
            new_assign_to_team_id,
            resolved_in_release_after: opt_trimmed_str(&update_by.data, "resolvedInReleaseAfter"),
            bumps_fingerprints_cache,
        };

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let now = Value::String(Utc::now().to_rfc3339());
        let user_id_val = update_by
            .props
            .user_id
            .as_deref()
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_string()))
            .unwrap_or(Value::Null);

        if let Some(is_resolved) = update_by.data.get("isResolved").and_then(Value::as_bool) {
            if is_resolved {
                update_by
                    .data
                    .entry("markedAsResolvedAt".to_string())
                    .or_insert_with(|| now.clone());
                update_by
                    .data
                    .entry("markedAsResolvedByUserId".to_string())
                    .or_insert_with(|| user_id_val.clone());
                update_by
                    .data
                    .insert("regressedAt".to_string(), Value::Null);
            } else {
                update_by
                    .data
                    .insert("markedAsResolvedAt".to_string(), Value::Null);
                update_by
                    .data
                    .insert("markedAsResolvedByUserId".to_string(), Value::Null);
                update_by
                    .data
                    .insert("resolvedInReleaseAfter".to_string(), Value::Null);
            }
        }

        if let Some(is_archived) = update_by.data.get("isArchived").and_then(Value::as_bool) {
            if is_archived {
                update_by
                    .data
                    .entry("markedAsArchivedAt".to_string())
                    .or_insert_with(|| now);
                update_by
                    .data
                    .entry("markedAsArchivedByUserId".to_string())
                    .or_insert_with(|| user_id_val);
            } else {
                update_by
                    .data
                    .insert("markedAsArchivedAt".to_string(), Value::Null);
                update_by
                    .data
                    .insert("markedAsArchivedByUserId".to_string(), Value::Null);
            }
        }

        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update
            .carry_forward
            .get::<ExceptionUpdateCarry>()
            .cloned()
        else {
            return Ok(());
        };
        let props = &on_update.update_by.props;
        let updated_set: BTreeSet<String> = updated_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();

        let mut projects_to_bump = BTreeSet::new();

        for prior in &carry.prior_rows {
            if !updated_set.contains(&prior.id.to_ascii_lowercase()) {
                continue;
            }
            if carry.bumps_fingerprints_cache {
                projects_to_bump.insert(prior.project_id.clone());
            }

            if let Some(new_resolved) = carry.new_is_resolved {
                if new_resolved != prior.is_resolved {
                    let (activity_type, rel) = if new_resolved {
                        if let Some(r) = carry.resolved_in_release_after.as_deref() {
                            ("ResolvedInNextRelease", Some(r))
                        } else {
                            ("Resolved", None)
                        }
                    } else {
                        ("Reopened", None)
                    };
                    insert_activity(
                        ctx,
                        ExceptionActivityDraft {
                            project_id: &prior.project_id,
                            exception_id: &prior.id,
                            activity_type,
                            props,
                            assignee_user_id: None,
                            assignee_team_id: None,
                            release: rel,
                            is_assignee_notified: true,
                        },
                    )
                    .await;
                }
            }

            if let Some(new_archived) = carry.new_is_archived {
                if new_archived != prior.is_archived {
                    let activity_type = if new_archived {
                        "Archived"
                    } else {
                        "Unarchived"
                    };
                    insert_activity(
                        ctx,
                        ExceptionActivityDraft {
                            project_id: &prior.project_id,
                            exception_id: &prior.id,
                            activity_type,
                            props,
                            assignee_user_id: None,
                            assignee_team_id: None,
                            release: None,
                            is_assignee_notified: true,
                        },
                    )
                    .await;
                }
            }

            if carry.new_assign_to_user_id.is_some() || carry.new_assign_to_team_id.is_some() {
                let effective_user = match &carry.new_assign_to_user_id {
                    Some(v) => v.as_deref(),
                    None => prior.assign_to_user_id.as_deref(),
                };
                let effective_team = match &carry.new_assign_to_team_id {
                    Some(v) => v.as_deref(),
                    None => prior.assign_to_team_id.as_deref(),
                };

                let user_changed = !opt_eq_ci(prior.assign_to_user_id.as_deref(), effective_user);
                let team_changed = !opt_eq_ci(prior.assign_to_team_id.as_deref(), effective_team);

                if user_changed || team_changed {
                    if effective_user.is_some() || effective_team.is_some() {
                        insert_activity(
                            ctx,
                            ExceptionActivityDraft {
                                project_id: &prior.project_id,
                                exception_id: &prior.id,
                                activity_type: "Assigned",
                                props,
                                assignee_user_id: effective_user,
                                assignee_team_id: effective_team,
                                release: None,
                                is_assignee_notified: false,
                            },
                        )
                        .await;
                    } else {
                        insert_activity(
                            ctx,
                            ExceptionActivityDraft {
                                project_id: &prior.project_id,
                                exception_id: &prior.id,
                                activity_type: "Unassigned",
                                props,
                                assignee_user_id: prior.assign_to_user_id.as_deref(),
                                assignee_team_id: prior.assign_to_team_id.as_deref(),
                                release: None,
                                is_assignee_notified: true,
                            },
                        )
                        .await;
                    }
                }
            }
        }

        if !projects_to_bump.is_empty() {
            self.bump_projects(projects_to_bump).await;
        }

        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pids: Vec<String> = rows
            .iter()
            .filter_map(|row| {
                row.get("projectId")
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pids) = on_delete.carry_forward.get::<Vec<String>>() {
            self.bump_projects(pids.iter().cloned()).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pids) = on_delete.carry_forward.get::<Vec<String>>() {
            self.bump_projects(pids.iter().cloned()).await;
        }
        Ok(())
    }
}
