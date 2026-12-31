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
//!   (`Open`, `Done`, `WontDo`) and the link to where the work is tracked, stamps/clears
//!   `closedAt` and `closedByUserId` on close/reopen, and records what is added, closed, handed
//!   over or deleted on `IncidentFeed`.

use super::feeds::{write_feed_entry, FeedEntryWrite, FeedRecordKind};
use super::{
    columns, find_rows, id_of, is_uuid, now_text, object, project_of, refuse, IncidentsHookDeps,
    PostmortemMarkdownReader,
};
use crate::postmortem_note_action_items::{
    action_item_added_markdown, action_item_deleted_markdown, action_item_monitor_markdown,
    action_item_owner_markdown, action_item_status_markdown, is_closed_action_item,
    MAX_ACTION_ITEM_LINK_LENGTH,
};
use async_trait::async_trait;
use ou_db_pg::relation_id::{read as read_id, read_consistent, read_into_id_column};
use ou_db_pg::typed_values::{refused_value, web_address};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, RbacEngine, UpdateBy,
};
use ou_markdown::MarkdownText;
use ou_model_hooks::feed::{user_text, GRAY_500, GREEN_500};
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
/// The most characters kept of the words a postmortem comment is on.
const MAX_COMMENT_QUOTED_TEXT_LENGTH: usize = 2_000;
/// The most people one postmortem comment mentions.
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

/// The words a comment is on, a longer quote cut where the last character says so
/// (`normalizeQuotedText`).
fn normalize_quoted_text(value: Option<&Value>) -> Option<String> {
    let quote = value.and_then(Value::as_str)?.trim();
    if quote.is_empty() {
        return None;
    }
    if quote.chars().count() <= MAX_COMMENT_QUOTED_TEXT_LENGTH {
        return Some(quote.to_string());
    }
    let mut cut: String = quote
        .chars()
        .take(MAX_COMMENT_QUOTED_TEXT_LENGTH - 1)
        .collect();
    cut.push('…');
    Some(cut)
}

/// The IDs of the people a comment says it mentions, each once and in lower case
/// (`readMentionedUserIds`).
fn read_mentioned_user_ids(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let not_ids =
        "Mentioned User IDs must be a list of the IDs of the people the comment mentions.";
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return refuse(not_ids),
    };
    let mut ids: Vec<String> = Vec::new();
    for entry in entries {
        let id = read_id(entry).unwrap_or_default();
        let id = id.trim().to_ascii_lowercase();
        if !is_uuid(&id) {
            return refuse(not_ids);
        }
        if !ids.contains(&id) {
            ids.push(id);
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
                    let told = row.get("notifiedUserIds").and_then(Value::as_array);
                    let told: HashSet<String> = told
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_ascii_lowercase)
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

/// The link a write gives an action item, to where its work is tracked: an http or https address,
/// or nothing where it is sent empty.
fn read_action_item_link(value: &Value) -> Result<Value, DbError> {
    let sent = value.get("value").unwrap_or(value);
    if sent.is_null() || sent.as_str().is_some_and(|text| js::trim(text).is_empty()) {
        return Ok(Value::Null);
    }
    let Some(link) = web_address(Some(value)) else {
        return refuse(format!(
            "An action item's link is an http or https address, such as https://tracker.example.com/browse/OPS-1234, not \"{}\".",
            refused_value(&js::to_string(sent))
        ));
    };
    if js::length(&link) > MAX_ACTION_ITEM_LINK_LENGTH {
        return refuse(format!(
            "An action item's link is at most {MAX_ACTION_ITEM_LINK_LENGTH} characters."
        ));
    }
    Ok(json!(link))
}

/// Makes the priority and the link that a write gives an action item what its columns keep. Which
/// words a priority can be is checked for every column with choices; an empty text is none.
fn read_priority_and_link(data: &mut PgRow) -> Result<(), DbError> {
    if data.get("priority") == Some(&json!("")) {
        data.insert("priority".to_string(), Value::Null);
    }
    if let Some(link) = data.get("link") {
        let link = read_action_item_link(link)?;
        data.insert("link".to_string(), link);
    }
    Ok(())
}

/// Keeps when an action item was closed, and by whom, or neither for one opened again. The change
/// it follows was told already: this one is told to open pages, and of the workflows only to those
/// that wait for one of its columns.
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
    let mut oneuptime = InteractionProps::root();
    oneuptime.ignore_hooks = true;
    let mut stamp = UpdateBy::by_id(item_id, update, oneuptime);
    stamp.heard_only_where_watched = true;
    ctx.service.update_by(ctx.table, stamp).await?;
    Ok(())
}

/// A monitor as the feed names it (`getMonitorName`).
async fn read_monitor_name(ctx: HookContext<'_>, monitor_id: &str) -> Result<String, DbError> {
    let rows = find_rows(
        ctx,
        "Monitor",
        object([("_id", json!(monitor_id))]),
        columns(&["name"]),
        None,
        1,
    )
    .await?;
    Ok(rows
        .first()
        .and_then(|row| row.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("a monitor")
        .to_string())
}

/// An action item's owner as the feed names a person in a sentence (`getUserName`).
async fn read_owner_name(
    ctx: HookContext<'_>,
    user_id: &str,
    project_id: &str,
) -> Result<String, DbError> {
    let name = user_text(ctx.service, user_id, Some(project_id)).await?;
    Ok(if name.is_empty() {
        "a user".to_string()
    } else {
        name
    })
}

/// The name an entry is to say. One that cannot be read leaves the entry out: the action item
/// is saved, and what is said about it must not undo that.
fn name_to_say(name: Result<String, DbError>, action_item_id: &str) -> Option<String> {
    name.inspect_err(|error| {
        error!(%action_item_id, %error, "An incident's feed does not say what happened to an action item");
    })
    .ok()
}

/// An entry about an action item in the feed of its incident (`postFeedItem`).
async fn tell_incident(
    ctx: HookContext<'_>,
    project_id: &str,
    incident_id: &str,
    markdown: MarkdownText,
    color: &str,
    props: &InteractionProps,
) {
    write_feed_entry(
        ctx.service,
        FeedEntryWrite {
            kind: FeedRecordKind::Incident,
            project_id,
            record_id: incident_id,
            event_type: "PostmortemNote",
            markdown: markdown.into_string(),
            more_info: None,
            display_color: Some(color.to_string()),
        },
        props,
    )
    .await;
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
        read_priority_and_link(&mut create_by.data)?;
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

        if is_closed_action_item(status) {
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
            .unwrap_or_default();
        let owner_id = id_of(&created, "ownerUserId");
        let owner = if owner_id.is_empty() {
            None
        } else {
            let owner = read_owner_name(ctx, &owner_id, &project_id).await;
            let Some(owner) = name_to_say(owner, &item_id) else {
                return Ok(created);
            };
            Some(owner)
        };
        let markdown = action_item_added_markdown(title, owner.as_deref());
        let props = &on_create.create_by.props;
        tell_incident(ctx, &project_id, &incident_id, markdown, GRAY_500, props).await;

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
        read_priority_and_link(&mut update_by.data)?;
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
        let props = &on_update.update_by.props;
        let actor_user_id = props.user_id.as_deref();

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
            let (project_id, incident_id) = (&old.project_id, &old.incident_id);

            if data.contains_key("monitorId") {
                let new_mon = data
                    .get("monitorId")
                    .and_then(read_id)
                    .filter(|s| !s.is_empty());
                if let Some(ref mon_id) = new_mon {
                    if !is_same_id(Some(mon_id.as_str()), old.monitor_id.as_deref()) {
                        let monitor = read_monitor_name(ctx, mon_id).await;
                        if let Some(monitor) = name_to_say(monitor, &key) {
                            let markdown = action_item_monitor_markdown(title, &monitor);
                            tell_incident(ctx, project_id, incident_id, markdown, GRAY_500, props)
                                .await;
                        }
                    }
                }
            }

            if let Some(new_status) = data.get("status").and_then(Value::as_str) {
                if new_status != old.status {
                    let is_closed = is_closed_action_item(new_status);
                    if let Err(err) =
                        stamp_action_item_closed(ctx, *updated_uuid, is_closed, actor_user_id).await
                    {
                        error!(
                            action_item_id = %updated_uuid,
                            error = %err,
                            "Failed updating closedAt/closedByUserId on postmortem action item"
                        );
                    }
                    let color = match new_status {
                        "Done" => GREEN_500,
                        _ => GRAY_500,
                    };
                    let markdown = action_item_status_markdown(title, new_status);
                    tell_incident(ctx, project_id, incident_id, markdown, color, props).await;
                }
            }

            if data.contains_key("ownerUserId") {
                let new_owner = data
                    .get("ownerUserId")
                    .and_then(read_id)
                    .filter(|s| !s.is_empty());
                if !is_same_id(new_owner.as_deref(), old.owner_user_id.as_deref()) {
                    let owner = match new_owner.as_deref() {
                        Some(user_id) => {
                            let owner = read_owner_name(ctx, user_id, project_id).await;
                            let Some(owner) = name_to_say(owner, &key) else {
                                continue;
                            };
                            Some(owner)
                        }
                        None => None,
                    };
                    let markdown = action_item_owner_markdown(title, owner.as_deref());
                    tell_incident(ctx, project_id, incident_id, markdown, GRAY_500, props).await;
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
            tell_incident(
                ctx,
                &row.project_id,
                &row.incident_id,
                action_item_deleted_markdown(&row.title),
                GRAY_500,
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

    #[test]
    fn an_action_items_link_is_an_address_people_can_open() {
        let read =
            |sent: Value| read_action_item_link(&sent).map_err(|refusal| refusal.to_string());
        let ticket = "https://tracker.example.com/browse/OPS-1234";
        for sent in [
            json!(ticket),
            json!(format!(" {ticket} ")),
            json!("tracker.example.com/browse/OPS-1234"),
            json!({ "_type": "URL", "value": ticket }),
        ] {
            assert_eq!(read(sent.clone()), Ok(json!(ticket)), "{sent}");
        }
        for nothing in [
            Value::Null,
            json!(""),
            json!("  "),
            json!({ "_type": "URL", "value": "" }),
            json!({ "_type": "URL", "value": null }),
        ] {
            assert_eq!(read(nothing.clone()), Ok(Value::Null), "{nothing}");
        }
        for (sent, named) in [
            // A workflow that writes the ticket's number back, and not its address.
            (json!("OPS-1234"), "OPS-1234"),
            (json!("javascript:alert(1)"), "javascript:alert(1)"),
            (json!("mailto:ops@example.com"), "mailto:ops@example.com"),
            (
                json!({ "_type": "URL", "value": "ftp://a.example" }),
                "ftp://a.example",
            ),
            (json!(1234), "1234"),
        ] {
            let sentence = format!(
                "An action item's link is an http or https address, such as {ticket}, not \"{named}\"."
            );
            assert_eq!(read(sent), Err(sentence));
        }
        let address = |length: usize| {
            let start = "https://tracker.example.com/";
            json!(format!("{start}{}", "a".repeat(length - start.len())))
        };
        assert_eq!(read(address(2048)), Ok(address(2048)));
        assert_eq!(
            read(address(2049)),
            Err("An action item's link is at most 2048 characters.".to_string())
        );
    }

    #[test]
    fn a_priority_or_a_link_sent_empty_is_none() -> Result<(), DbError> {
        let row = |value: Value| value.as_object().cloned().unwrap_or_default();
        let mut data = row(json!({ "title": "Raise the pool", "priority": "", "link": "" }));
        read_priority_and_link(&mut data)?;
        assert_eq!(
            data,
            row(json!({ "title": "Raise the pool", "priority": null, "link": null }))
        );
        // What a write does not name it leaves alone.
        let mut data = row(json!({ "priority": "High" }));
        read_priority_and_link(&mut data)?;
        assert_eq!(data, row(json!({ "priority": "High" })));
        Ok(())
    }
}
