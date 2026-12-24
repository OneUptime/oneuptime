//! Model hooks for postmortem versions, comments, and action items (`#14421` Finding 5):
//! - `IncidentPostmortemVersion` (`IncidentPostmortemVersionService`): populates `markdown`
//!   from the live collaborative postmortem document (or `Incident.postmortemNote`), validates
//!   `kind` (`Saved` / `BeforeReplace`, with `EditingSession` reserved for OneUptime) and `name`,
//!   and records `editorUserIds` — never storing a NULL `markdown` copy.
//! - `IncidentPostmortemComment` (`IncidentPostmortemCommentService`): validates thread replies
//!   (must answer the root comment of a thread on the same incident), filters `mentionedUserIds`
//!   to accepted project members (excluding the author) and sets `isMentionNotificationPending`,
//!   enforces author-only edit and author/owner/admin delete, and stamps `editedAt`, `resolvedAt`,
//!   and `resolvedByUserId` in `on_update_permitted`.
//! - `IncidentPostmortemActionItem` (`IncidentPostmortemActionItemService`): validates status
//!   (`Open`, `Done`, `WontDo`), stamps/clears `closedAt` and `closedByUserId` on close/reopen,
//!   and records every create/change on `IncidentFeed`.

use super::feeds::{read_user_display_name, write_feed_entry, FeedEntryWrite, FeedRecordKind};
use super::{
    columns, find_rows, id_of, is_uuid, now_text, object, project_of, refuse, table,
    IncidentsHookDeps, PostmortemMarkdownReader,
};
use crate::postmortem_note_action_items::action_item_deleted_markdown;
use async_trait::async_trait;
use ou_db_pg::relation_id::{read as read_id, read_consistent, read_into_id_column};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, RbacEngine, UpdateBy,
};
use ou_model_hooks::feed::{BLUE_500, GRAY_500, GREEN_500};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::error;
use uuid::Uuid;

/// Maximum length of a postmortem version's name (`MAX_POSTMORTEM_VERSION_NAME_LENGTH`).
pub const MAX_POSTMORTEM_VERSION_NAME_LENGTH: usize = 100;
/// Maximum length of a postmortem comment note.
const MAX_COMMENT_NOTE_LENGTH: usize = 10_000;
/// Maximum length of a postmortem comment quoted text.
const MAX_COMMENT_QUOTED_TEXT_LENGTH: usize = 1_000;
/// The most people one comment mentions (`MAX_POSTMORTEM_COMMENT_MENTIONS`).
const MAX_COMMENT_MENTIONS: usize = 25;
/// Maximum length of a postmortem action item title.
const MAX_ACTION_ITEM_TITLE_LENGTH: usize = 500;

/// Internal misc key carrying server-owned comment update stamps from `on_before_update` to
/// `on_update_permitted`. Only this hook writes it: `on_before_update` drops a request's first.
const PENDING_COMMENT_STAMPS_KEY: &str = "__ou_postmortem_comment_stamps";

/// In an action item's `misc_data_props`: it is tracked from its postmortem's note, with others,
/// which one feed entry says of all of them (`TRACKED_FROM_NOTE_FLAG`).
pub(crate) const TRACKED_FROM_NOTE_FLAG: &str = "trackedFromPostmortemNote";

/// Registers postmortem version, comment, and action item hooks.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "IncidentPostmortemVersion",
        Arc::new(PostmortemVersionHooks {
            markdown_reader: deps.postmortem_markdown_reader.clone(),
        }),
    )?;
    registry.register_additional(
        "IncidentPostmortemComment",
        Arc::new(PostmortemCommentHooks),
    )?;
    registry.register_additional(
        "IncidentPostmortemActionItem",
        Arc::new(PostmortemActionItemHooks),
    )?;
    Ok(())
}

// ============================================================================
// IncidentPostmortemVersion Hooks
// ============================================================================

struct PostmortemVersionHooks {
    markdown_reader: Option<PostmortemMarkdownReader>,
}

#[derive(Debug)]
struct VersionCreateCarry {
    markdown: String,
    editor_user_ids: Vec<String>,
}

const VERSION_INCIDENT_KEYS: [&str; 2] = ["incidentId", "incident"];

fn normalize_version_name(value: Option<&Value>) -> Result<Option<String>, DbError> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_POSTMORTEM_VERSION_NAME_LENGTH {
        return refuse(format!(
            "A version's name is at most {MAX_POSTMORTEM_VERSION_NAME_LENGTH} characters. Shorten it, then save the version again."
        ));
    }
    Ok(Some(trimmed.to_string()))
}

fn read_version_kind(value: Option<&Value>, is_oneuptime: bool) -> Result<&'static str, DbError> {
    match value {
        None | Some(Value::Null) => Ok("Saved"),
        Some(Value::String(s)) if s.is_empty() => Ok("Saved"),
        Some(Value::String(s)) if s == "Saved" => Ok("Saved"),
        Some(Value::String(s)) if s == "BeforeReplace" => Ok("BeforeReplace"),
        Some(Value::String(s)) if s == "EditingSession" && is_oneuptime => Ok("EditingSession"),
        _ => refuse(
            "A version you keep is Saved or BeforeReplace. OneUptime keeps the versions of editing sessions itself.",
        ),
    }
}

async fn read_live_postmortem_markdown(
    ctx: HookContext<'_>,
    reader: Option<&PostmortemMarkdownReader>,
    incident_id: &str,
) -> Result<String, DbError> {
    if let Some(custom_reader) = reader {
        if let Some(live_markdown) = custom_reader(incident_id.to_string()).await? {
            return Ok(live_markdown);
        }
    }

    let doc_rows = find_rows(
        ctx,
        "IncidentPostmortemDocument",
        object([("incidentId", json!(incident_id))]),
        columns(&["writtenMarkdown", "isWriteBackPending"]),
        None,
        1,
    )
    .await?;
    let doc_row = doc_rows.first();
    let doc_pending = doc_row.and_then(|r| r.get("isWriteBackPending")) == Some(&Value::Bool(true));
    let doc_markdown = doc_row
        .and_then(|r| r.get("writtenMarkdown"))
        .and_then(Value::as_str)
        .map(str::to_string);

    if doc_pending {
        if let Some(md) = doc_markdown {
            return Ok(md);
        }
    }

    let inc_rows = find_rows(
        ctx,
        "Incident",
        object([("_id", json!(incident_id))]),
        columns(&["postmortemNote"]),
        None,
        1,
    )
    .await?;
    if let Some(note) = inc_rows
        .first()
        .and_then(|r| r.get("postmortemNote"))
        .and_then(Value::as_str)
    {
        return Ok(note.to_string());
    }

    Ok(doc_markdown.unwrap_or_default())
}

#[async_trait]
impl ModelHooks for PostmortemVersionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_oneuptime = create_by.props.is_root || create_by.props.is_master_admin;
        let incident_id =
            read_into_id_column(&mut create_by.data, &VERSION_INCIDENT_KEYS, "Incident")?;

        let name = normalize_version_name(create_by.data.get("name"))?;
        match name {
            Some(text) => {
                create_by.data.insert("name".to_string(), json!(text));
            }
            None => {
                create_by.data.insert("name".to_string(), Value::Null);
            }
        }

        let kind = read_version_kind(create_by.data.get("kind"), is_oneuptime)?;
        create_by.data.insert("kind".to_string(), json!(kind));

        // OneUptime's own versions keep the markdown they were handed; a person's version is
        // always read fresh from the postmortem so the client's copy is never trusted and
        // `create: []` on `markdown` never blocks the save.
        let markdown = if is_oneuptime {
            if let Some(existing) = create_by.data.get("markdown").and_then(Value::as_str) {
                existing.to_string()
            } else {
                let Some(ref inc_id) = incident_id else {
                    return refuse("A version names the incident whose postmortem it keeps.");
                };
                read_live_postmortem_markdown(ctx, self.markdown_reader.as_ref(), inc_id).await?
            }
        } else {
            // Strip any caller-sent server-owned columns before RBAC column check.
            create_by.data.remove("markdown");
            let Some(ref inc_id) = incident_id else {
                return refuse("A version names the incident whose postmortem it keeps.");
            };
            read_live_postmortem_markdown(ctx, self.markdown_reader.as_ref(), inc_id).await?
        };

        let editor_user_ids = if is_oneuptime {
            if let Some(Value::Array(arr)) = create_by.data.get("editorUserIds") {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                    .collect()
            } else {
                create_by
                    .props
                    .user_id
                    .as_deref()
                    .map(|id| vec![id.to_ascii_lowercase()])
                    .unwrap_or_default()
            }
        } else {
            create_by.data.remove("editorUserIds");
            create_by
                .props
                .user_id
                .as_deref()
                .map(|id| vec![id.to_ascii_lowercase()])
                .unwrap_or_default()
        };

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(VersionCreateCarry {
                markdown,
                editor_user_ids,
            }),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create.carry_forward.take::<VersionCreateCarry>() else {
            return Ok(());
        };
        on_create
            .create_by
            .data
            .insert("markdown".to_string(), json!(carry.markdown));
        on_create
            .create_by
            .data
            .insert("editorUserIds".to_string(), json!(carry.editor_user_ids));
        Ok(())
    }
}

// ============================================================================
// IncidentPostmortemComment Hooks
// ============================================================================

struct PostmortemCommentHooks;

const COMMENT_INCIDENT_KEYS: [&str; 2] = ["incidentId", "incident"];
const COMMENT_THREAD_KEYS: [&str; 2] = ["threadId", "thread"];

#[derive(Debug)]
struct CommentCreateCarry {
    mentioned: Vec<String>,
    is_mention_notification_pending: bool,
}

fn normalize_comment_note(value: Option<&Value>) -> Result<String, DbError> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return refuse("Write a comment before posting.");
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return refuse("Write a comment before posting.");
    }
    if trimmed.chars().count() > MAX_COMMENT_NOTE_LENGTH {
        return refuse(format!(
            "A comment is at most {MAX_COMMENT_NOTE_LENGTH} characters."
        ));
    }
    Ok(trimmed.to_string())
}

fn normalize_quoted_text(value: Option<&Value>) -> Option<String> {
    let raw = value.and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(raw.chars().take(MAX_COMMENT_QUOTED_TEXT_LENGTH).collect())
}

/// The people a comment mentions, each once (`readMentionedUserIds`).
fn read_mentioned_user_ids(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    const NO_IDS: &str =
        "Mentioned User IDs must be a list of the IDs of the people the comment mentions.";
    let mentioned = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(mentioned)) => mentioned,
        Some(_) => return refuse(NO_IDS),
    };
    let mut ids: Vec<String> = Vec::new();
    for person in mentioned {
        let id = read_id(person)
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| is_uuid(id));
        match id {
            Some(id) if ids.contains(&id) => {}
            Some(id) => ids.push(id),
            None => return refuse(NO_IDS),
        }
    }
    if ids.len() > MAX_COMMENT_MENTIONS {
        return refuse(format!(
            "A comment mentions at most {MAX_COMMENT_MENTIONS} people. Mention fewer, or post another comment."
        ));
    }
    Ok(ids)
}

async fn filter_members_mentioned(
    ctx: HookContext<'_>,
    project_id: Option<&str>,
    user_ids: Vec<String>,
    author_user_id: Option<&str>,
) -> Result<Vec<String>, DbError> {
    let author_lower = author_user_id.map(str::to_ascii_lowercase);
    let candidates: Vec<String> = user_ids
        .into_iter()
        .filter(|id| author_lower.as_deref() != Some(id.as_str()))
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let Some(pid) = project_id.filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let rows = find_rows(
        ctx,
        "TeamMember",
        object([
            ("projectId", json!(pid)),
            (
                "userId",
                json!({ "_type": "Includes", "value": &candidates }),
            ),
            ("hasAcceptedInvitation", json!(true)),
        ]),
        columns(&["userId"]),
        None,
        super::LIMIT_PER_PROJECT,
    )
    .await?;
    let member_set: HashSet<String> = rows
        .iter()
        .map(|row| id_of(row, "userId").to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    Ok(candidates
        .into_iter()
        .filter(|id| member_set.contains(id))
        .collect())
}

fn is_comment_moderator(props: &InteractionProps, project_id: Option<&str>) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let held = RbacEngine::held_permissions_for(props, project_id);
    ["ProjectOwner", "ProjectAdmin"]
        .iter()
        .any(|perm| held.allowed.contains(*perm) && !held.blocked.contains(*perm))
}

fn is_same_id(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) if !x.is_empty() && !y.is_empty() => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

#[async_trait]
impl ModelHooks for PostmortemCommentHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_of(&create_by.data, create_by.props.tenant_id.as_deref());
        let note = normalize_comment_note(create_by.data.get("note"))?;
        create_by.data.insert("note".to_string(), json!(note));

        let incident_id =
            read_into_id_column(&mut create_by.data, &COMMENT_INCIDENT_KEYS, "Incident")?;
        let thread_id = read_consistent(&create_by.data, &COMMENT_THREAD_KEYS, "Thread")?;

        if let Some(ref tid) = thread_id {
            let mut query = object([("_id", json!(tid))]);
            if let Some(ref pid) = project_id {
                query.insert("projectId".to_string(), json!(pid));
            }
            let thread = find_rows(
                ctx,
                "IncidentPostmortemComment",
                query,
                columns(&["_id", "incidentId", "threadId"]),
                None,
                1,
            )
            .await?
            .into_iter()
            .next();
            let Some(thread_row) = thread else {
                return refuse(
                    "This reply answers a comment that is not the start of a thread. Reply to the first comment of the thread.",
                );
            };
            if !id_of(&thread_row, "threadId").is_empty() {
                return refuse(
                    "This reply answers a comment that is not the start of a thread. Reply to the first comment of the thread.",
                );
            }
            if !is_same_id(
                Some(&id_of(&thread_row, "incidentId")),
                incident_id.as_deref(),
            ) {
                return refuse(
                    "This reply is on another incident's postmortem than the comment it answers. Reply on the same postmortem.",
                );
            }
            create_by.data.insert("threadId".to_string(), json!(tid));
            create_by.data.remove("thread");
            create_by.data.insert("quotedText".to_string(), Value::Null);
        } else {
            let quoted = normalize_quoted_text(create_by.data.get("quotedText"));
            create_by.data.insert(
                "quotedText".to_string(),
                quoted.map(Value::String).unwrap_or(Value::Null),
            );
        }

        // Threads always start open.
        create_by
            .data
            .insert("isResolved".to_string(), json!(false));

        let raw_mentions = read_mentioned_user_ids(create_by.data.get("mentionedUserIds"))?;
        let mentioned = filter_members_mentioned(
            ctx,
            project_id.as_deref(),
            raw_mentions,
            create_by.props.user_id.as_deref(),
        )
        .await?;
        let is_pending = !mentioned.is_empty();
        create_by
            .data
            .insert("mentionedUserIds".to_string(), json!(&mentioned));

        // Remove server-owned columns from caller data before column permission checks;
        // `on_create_permitted` stamps them after RBAC passes.
        if !create_by.props.is_root && !create_by.props.is_master_admin {
            create_by.data.remove("notifiedUserIds");
            create_by.data.remove("isMentionNotificationPending");
        }

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(CommentCreateCarry {
                mentioned,
                is_mention_notification_pending: is_pending,
            }),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create.carry_forward.take::<CommentCreateCarry>() else {
            return Ok(());
        };
        let data = &mut on_create.create_by.data;
        data.insert("mentionedUserIds".to_string(), json!(carry.mentioned));
        data.insert("notifiedUserIds".to_string(), json!([]));
        data.insert(
            "isMentionNotificationPending".to_string(),
            json!(carry.is_mention_notification_pending),
        );
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook names the stamps it writes a stage later: never the request.
        update_by.misc_data_props.remove(PENDING_COMMENT_STAMPS_KEY);
        let changes_words =
            update_by.data.contains_key("note") || update_by.data.contains_key("mentionedUserIds");
        let changes_resolution = update_by.data.contains_key("isResolved");
        if !changes_words && !changes_resolution {
            return Ok(OnUpdate::new(update_by));
        }

        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &columns(&[
                    "_id",
                    "projectId",
                    "threadId",
                    "createdByUserId",
                    "mentionedUserIds",
                    "notifiedUserIds",
                ]),
            )
            .await?;

        let is_oneuptime = update_by.props.is_root || update_by.props.is_master_admin;
        let mut stamps = Map::new();

        if changes_words {
            if rows.len() > 1 {
                return refuse("Edit one comment at a time: what a comment says is its writer's.");
            }
            if let Some(row) = rows.first() {
                let author = id_of(row, "createdByUserId");
                if !is_oneuptime
                    && !is_same_id(Some(author.as_str()), update_by.props.user_id.as_deref())
                {
                    return Err(DbError::NotAuthorized(
                        "Only the person who wrote this comment can change what it says. Reply to it instead."
                            .to_string(),
                    ));
                }
                if update_by.data.contains_key("note") {
                    let note = normalize_comment_note(update_by.data.get("note"))?;
                    update_by.data.insert("note".to_string(), json!(note));
                    stamps.insert("editedAt".to_string(), json!(now_text()));
                }
                if update_by.data.contains_key("mentionedUserIds") {
                    let pid = id_of(row, "projectId");
                    let author_opt = if !author.is_empty() {
                        Some(author.as_str())
                    } else {
                        update_by.props.user_id.as_deref()
                    };
                    let mentioned = filter_members_mentioned(
                        ctx,
                        Some(pid.as_str()),
                        read_mentioned_user_ids(update_by.data.get("mentionedUserIds"))?,
                        author_opt,
                    )
                    .await?;
                    let told: HashSet<String> = row
                        .get("notifiedUserIds")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(read_id)
                        .map(|id| id.to_ascii_lowercase())
                        .collect();
                    let has_new_mentions = mentioned.iter().any(|id| !told.contains(id));
                    update_by
                        .data
                        .insert("mentionedUserIds".to_string(), json!(&mentioned));
                    stamps.insert(
                        "isMentionNotificationPending".to_string(),
                        json!(has_new_mentions),
                    );
                }
            }
        }

        if changes_resolution {
            if rows.iter().any(|row| !id_of(row, "threadId").is_empty()) {
                return refuse(
                    "A reply is not resolved on its own. Resolve the thread from its first comment.",
                );
            }
            let is_resolved = update_by.data.get("isResolved") == Some(&Value::Bool(true));
            update_by
                .data
                .insert("isResolved".to_string(), json!(is_resolved));
            if is_resolved {
                stamps.insert("resolvedAt".to_string(), json!(now_text()));
                stamps.insert(
                    "resolvedByUserId".to_string(),
                    update_by
                        .props
                        .user_id
                        .as_deref()
                        .map(|id| json!(id))
                        .unwrap_or(Value::Null),
                );
            } else {
                stamps.insert("resolvedAt".to_string(), Value::Null);
                stamps.insert("resolvedByUserId".to_string(), Value::Null);
            }
        }

        if !stamps.is_empty() {
            update_by.misc_data_props.insert(
                PENDING_COMMENT_STAMPS_KEY.to_string(),
                Value::Object(stamps),
            );
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(stamps)) =
            update_by.misc_data_props.remove(PENDING_COMMENT_STAMPS_KEY)
        {
            for (k, v) in stamps {
                update_by.data.insert(k, v);
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let project_id = delete_by.props.normalized_tenant_id();
        if !is_comment_moderator(&delete_by.props, project_id.as_deref()) {
            let rows = ctx
                .service
                .find_rows_and_hold_delete_to_them(
                    ctx.table,
                    &mut delete_by,
                    &columns(&["_id", "createdByUserId"]),
                )
                .await?;
            let someone_elses = rows.iter().any(|row| {
                let author = id_of(row, "createdByUserId");
                !is_same_id(Some(author.as_str()), delete_by.props.user_id.as_deref())
            });
            if someone_elses {
                return Err(DbError::NotAuthorized(
                    "Only the person who wrote this comment, or a Project Owner or Project Admin, can delete it. Resolve the thread instead."
                        .to_string(),
                ));
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ============================================================================
// IncidentPostmortemActionItem Hooks
// ============================================================================

struct PostmortemActionItemHooks;

#[derive(Debug, Clone)]
struct ActionItemBefore {
    project_id: String,
    incident_id: String,
    title: String,
    status: String,
    owner_user_id: Option<String>,
    monitor_id: Option<String>,
}

#[derive(Debug)]
struct ActionItemUpdateCarry {
    before: HashMap<String, ActionItemBefore>,
}

fn normalize_action_item_title(value: Option<&Value>) -> Result<String, DbError> {
    let Some(raw) = value.and_then(Value::as_str) else {
        return refuse("An action item needs a title.");
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return refuse("An action item needs a title.");
    }
    if trimmed.chars().count() > MAX_ACTION_ITEM_TITLE_LENGTH {
        return refuse(format!(
            "An action item's title is at most {MAX_ACTION_ITEM_TITLE_LENGTH} characters."
        ));
    }
    Ok(trimmed.to_string())
}

/// The status a write gives an action item (`readActionItemStatus`).
fn read_action_item_status(value: &Value) -> Result<&'static str, DbError> {
    match value.as_str() {
        Some("Open") => Ok("Open"),
        Some("Done") => Ok("Done"),
        Some("WontDo") => Ok("WontDo"),
        _ => refuse(format!(
            "An action item's status is Open, Done or WontDo, not \"{}\".",
            js::to_string(value)
        )),
    }
}

fn is_closed_action_item_status(status: &str) -> bool {
    matches!(status, "Done" | "WontDo")
}

async fn stamp_action_item_closed(
    ctx: HookContext<'_>,
    item_id: Uuid,
    is_closed: bool,
    actor_user_id: Option<&str>,
) -> Result<(), DbError> {
    let mut update = Map::new();
    if is_closed {
        update.insert("closedAt".to_string(), json!(now_text()));
        update.insert(
            "closedByUserId".to_string(),
            actor_user_id
                .filter(|s| !s.is_empty())
                .map(|s| json!(s))
                .unwrap_or(Value::Null),
        );
    } else {
        update.insert("closedAt".to_string(), Value::Null);
        update.insert("closedByUserId".to_string(), Value::Null);
    }
    let mut root_no_hooks = InteractionProps::root();
    root_no_hooks.ignore_hooks = true;
    ctx.service
        .update_one_by_id(
            table("IncidentPostmortemActionItem")?,
            item_id,
            update,
            None,
            &root_no_hooks,
        )
        .await?;
    Ok(())
}

async fn read_monitor_name(ctx: HookContext<'_>, monitor_id: &str) -> String {
    if monitor_id.is_empty() {
        return "a monitor".to_string();
    }
    let rows = find_rows(
        ctx,
        "Monitor",
        object([("_id", json!(monitor_id))]),
        columns(&["name"]),
        None,
        1,
    )
    .await
    .unwrap_or_default();
    rows.first()
        .and_then(|r| r.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("a monitor")
        .to_string()
}

#[derive(Debug)]
struct DeletedActionItem {
    id: Uuid,
    project_id: String,
    incident_id: String,
    title: String,
}

/// The action items a delete removes, read before it: they are gone when the feed is written.
#[derive(Debug)]
struct ActionItemDeleteCarry {
    rows: Vec<DeletedActionItem>,
}

#[async_trait]
impl ModelHooks for PostmortemActionItemHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let title = normalize_action_item_title(create_by.data.get("title"))?;
        create_by.data.insert("title".to_string(), json!(title));
        let status = match create_by.data.get("status") {
            None | Some(Value::Null) => "Open",
            Some(status) => read_action_item_status(status)?,
        };
        create_by.data.insert("status".to_string(), json!(status));
        let _ = read_into_id_column(&mut create_by.data, &["ownerUserId", "ownerUser"], "Owner")?;
        let _ = read_into_id_column(&mut create_by.data, &["monitorId", "monitor"], "Monitor")?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let item_id = id_of(&created, "_id");
        let project_id = id_of(&created, "projectId");
        let incident_id = id_of(&created, "incidentId");
        if item_id.is_empty() || project_id.is_empty() || incident_id.is_empty() {
            return Ok(created);
        }
        let status = created
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("Open");
        let actor_user_id = on_create.create_by.props.user_id.as_deref();

        if is_closed_action_item_status(status) {
            if let Ok(uuid) = Uuid::parse_str(&item_id) {
                if let Err(err) = stamp_action_item_closed(ctx, uuid, true, actor_user_id).await {
                    error!(
                        action_item_id = %item_id,
                        error = %err,
                        "Failed stamping closedAt/closedByUserId on new closed postmortem action item"
                    );
                }
            }
        }

        if on_create
            .create_by
            .misc_data_props
            .get(TRACKED_FROM_NOTE_FLAG)
            == Some(&Value::Bool(true))
        {
            return Ok(created);
        }

        let title = created
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Action item");
        let owner_id = id_of(&created, "ownerUserId");
        let markdown = if !owner_id.is_empty() {
            let owner_name = read_user_display_name(ctx, &owner_id).await;
            format!("Postmortem action item **{title}** was added (assigned to **{owner_name}**).")
        } else {
            format!("Postmortem action item **{title}** was added.")
        };
        write_feed_entry(
            ctx.service,
            FeedEntryWrite {
                kind: FeedRecordKind::Incident,
                project_id: &project_id,
                record_id: &incident_id,
                event_type: "PostmortemNote",
                markdown,
                more_info: None,
                display_color: Some(BLUE_500.to_string()),
            },
            &on_create.create_by.props,
        )
        .await;

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("title") {
            let title = normalize_action_item_title(update_by.data.get("title"))?;
            update_by.data.insert("title".to_string(), json!(title));
        }
        if let Some(status) = update_by.data.get("status") {
            let status = read_action_item_status(status)?;
            update_by.data.insert("status".to_string(), json!(status));
        }
        let owner_written =
            update_by.data.contains_key("ownerUserId") || update_by.data.contains_key("ownerUser");
        let monitor_written =
            update_by.data.contains_key("monitorId") || update_by.data.contains_key("monitor");
        if owner_written {
            let _ =
                read_into_id_column(&mut update_by.data, &["ownerUserId", "ownerUser"], "Owner")?;
        }
        if monitor_written {
            let _ = read_into_id_column(&mut update_by.data, &["monitorId", "monitor"], "Monitor")?;
        }

        let watches = update_by.data.contains_key("status") || owner_written || monitor_written;
        if !watches {
            return Ok(OnUpdate::new(update_by));
        }

        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &columns(&[
                    "_id",
                    "projectId",
                    "incidentId",
                    "title",
                    "status",
                    "ownerUserId",
                    "monitorId",
                ]),
            )
            .await?;

        let mut before = HashMap::with_capacity(rows.len());
        for row in rows {
            let id = id_of(&row, "_id");
            if id.is_empty() {
                continue;
            }
            let owner_id = id_of(&row, "ownerUserId");
            let monitor_id = id_of(&row, "monitorId");
            before.insert(
                id.to_ascii_lowercase(),
                ActionItemBefore {
                    project_id: id_of(&row, "projectId"),
                    incident_id: id_of(&row, "incidentId"),
                    title: row
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    status: row
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("Open")
                        .to_string(),
                    owner_user_id: (!owner_id.is_empty()).then_some(owner_id),
                    monitor_id: (!monitor_id.is_empty()).then_some(monitor_id),
                },
            );
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ActionItemUpdateCarry { before }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let Some(carry) = on_update.carry_forward.take::<ActionItemUpdateCarry>() else {
            return Ok(());
        };
        let data = &on_update.update_by.data;
        let actor_user_id = on_update.update_by.props.user_id.as_deref();

        for updated_uuid in updated_ids {
            let key = updated_uuid.to_string().to_ascii_lowercase();
            let Some(old) = carry.before.get(&key) else {
                continue;
            };
            if old.project_id.is_empty() || old.incident_id.is_empty() {
                continue;
            }
            let title = data
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(old.title.as_str());

            if data.contains_key("monitorId") {
                let new_mon = data
                    .get("monitorId")
                    .and_then(read_id)
                    .filter(|s| !s.is_empty());
                if let Some(ref mon_id) = new_mon {
                    if !is_same_id(Some(mon_id.as_str()), old.monitor_id.as_deref()) {
                        let mon_name = read_monitor_name(ctx, mon_id).await;
                        write_feed_entry(
                            ctx.service,
                            FeedEntryWrite {
                                kind: FeedRecordKind::Incident,
                                project_id: &old.project_id,
                                record_id: &old.incident_id,
                                event_type: "PostmortemNote",
                                markdown: format!(
                                    "Monitor **{mon_name}** was linked to postmortem action item **{title}**."
                                ),
                                more_info: None,
                                display_color: Some(BLUE_500.to_string()),
                            },
                            &on_update.update_by.props,
                        )
                        .await;
                    }
                }
            }

            if let Some(new_status) = data.get("status").and_then(Value::as_str) {
                if new_status != old.status {
                    let is_closed = is_closed_action_item_status(new_status);
                    if let Err(err) =
                        stamp_action_item_closed(ctx, *updated_uuid, is_closed, actor_user_id).await
                    {
                        error!(
                            action_item_id = %updated_uuid,
                            error = %err,
                            "Failed updating closedAt/closedByUserId on postmortem action item"
                        );
                    }
                    let (markdown, color) = match new_status {
                        "Done" => (
                            format!("Postmortem action item **{title}** was marked done."),
                            GREEN_500,
                        ),
                        "WontDo" => (
                            format!("Postmortem action item **{title}** was marked as won't do."),
                            BLUE_500,
                        ),
                        _ => (
                            format!("Postmortem action item **{title}** was reopened."),
                            BLUE_500,
                        ),
                    };
                    write_feed_entry(
                        ctx.service,
                        FeedEntryWrite {
                            kind: FeedRecordKind::Incident,
                            project_id: &old.project_id,
                            record_id: &old.incident_id,
                            event_type: "PostmortemNote",
                            markdown,
                            more_info: None,
                            display_color: Some(color.to_string()),
                        },
                        &on_update.update_by.props,
                    )
                    .await;
                }
            }

            if data.contains_key("ownerUserId") {
                let new_owner = data
                    .get("ownerUserId")
                    .and_then(read_id)
                    .filter(|s| !s.is_empty());
                if !is_same_id(new_owner.as_deref(), old.owner_user_id.as_deref()) {
                    let markdown = match new_owner.as_deref() {
                        Some(uid) => {
                            let name = read_user_display_name(ctx, uid).await;
                            format!(
                                "Postmortem action item **{title}** was assigned to **{name}**."
                            )
                        }
                        None => format!("Postmortem action item **{title}** was unassigned."),
                    };
                    write_feed_entry(
                        ctx.service,
                        FeedEntryWrite {
                            kind: FeedRecordKind::Incident,
                            project_id: &old.project_id,
                            record_id: &old.incident_id,
                            event_type: "PostmortemNote",
                            markdown,
                            more_info: None,
                            display_color: Some(BLUE_500.to_string()),
                        },
                        &on_update.update_by.props,
                    )
                    .await;
                }
            }
        }
        Ok(())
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
                &columns(&["_id", "projectId", "incidentId", "title"]),
            )
            .await?;
        let rows: Vec<DeletedActionItem> = rows
            .into_iter()
            .filter_map(|row| {
                let id = Uuid::parse_str(&id_of(&row, "_id")).ok()?;
                Some(DeletedActionItem {
                    id,
                    project_id: id_of(&row, "projectId"),
                    incident_id: id_of(&row, "incidentId"),
                    title: row
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                })
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ActionItemDeleteCarry { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<ActionItemDeleteCarry>() else {
            return Ok(());
        };
        for row in carry.rows {
            if !deleted_ids.contains(&row.id) {
                continue;
            }
            write_feed_entry(
                ctx.service,
                FeedEntryWrite {
                    kind: FeedRecordKind::Incident,
                    project_id: &row.project_id,
                    record_id: &row.incident_id,
                    event_type: "PostmortemNote",
                    markdown: action_item_deleted_markdown(&row.title).into_string(),
                    more_info: None,
                    display_color: Some(GRAY_500.to_string()),
                },
                &on_delete.delete_by.props,
            )
            .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_mentions_people_by_their_ids() {
        let person = |n: usize| format!("00000000-0000-4000-8000-{n:012x}");
        let read = |value: Value| {
            read_mentioned_user_ids(Some(&value)).map_err(|refusal| refusal.to_string())
        };
        let twice = json!([person(10), { "_id": person(10).to_uppercase() }]);
        assert_eq!(read(twice), Ok(vec![person(10)]));
        assert_eq!(read(Value::Null), Ok(Vec::new()));
        let no_ids =
            "Mentioned User IDs must be a list of the IDs of the people the comment mentions.";
        for written in [
            json!("text"),
            json!({}),
            json!([person(1), "Ada"]),
            json!([5]),
        ] {
            assert_eq!(read(written), Err(no_ids.to_string()));
        }
        let everybody = |count: usize| json!((0..count).map(person).collect::<Vec<_>>());
        assert_eq!(read(everybody(25)).map(|ids| ids.len()), Ok(25));
        assert_eq!(
            read(everybody(26)),
            Err(
                "A comment mentions at most 25 people. Mention fewer, or post another comment."
                    .to_string()
            )
        );
    }

    #[test]
    fn an_action_item_has_a_status_there_is() {
        assert_eq!(
            read_action_item_status(&json!("WontDo")).ok(),
            Some("WontDo")
        );
        for (written, named) in [
            (Value::Null, "null"),
            (json!("done"), "done"),
            (json!(5), "5"),
        ] {
            let refused = read_action_item_status(&written).map_err(|refusal| refusal.to_string());
            let sentence =
                format!("An action item's status is Open, Done or WontDo, not \"{named}\".");
            assert_eq!(refused, Err(sentence));
        }
    }
}
