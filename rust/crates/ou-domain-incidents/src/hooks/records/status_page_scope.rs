//! Status-page visibility normalization + DB-atomic `row_write_sql` (`A4-T2-03`) and
//! `notifyAddedStatusPagesOfIncidentCreated` scope-change notifications & feed entries
//! (`A4-T2-18`), matching Node's `StatusPageVisibility`, `StatusPageVisibilityQuery`,
//! `IncidentScopeAddedPagesNotification`, and `IncidentService` scope-update helpers.

use super::helpers::{hidden_status_pages_for_update, status_page_ids};
use super::{
    columns, find_rows, id_of, object, readable_status_pages, refuse, table,
    unreadable_status_pages_message,
};
use crate::hooks::{write_feed_entry, FeedEntryWrite, FeedRecordKind};
use ou_config::each_once;
use ou_db_pg::{DbError, HookContext, InteractionProps, PgRow, UpdateBy};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::column_value::to_stored_boolean;
use ou_model_hooks::feed::GRAY_500;
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Exact SQL expression Node's `StatusPageVisibilityQuery.getRowWriteSql` uses so turning
/// `isVisibleOnStatusPage` on while leaving `isPrivate` unwritten never exposes a private row.
pub(crate) const VISIBLE_UNLESS_PRIVATE_SQL: &str = r#"("isPrivate" IS NOT TRUE)"#;

/// `IncidentScopeAddedPagesNotification.miscDataKey`.
pub(crate) const NOTIFY_ADDED_STATUS_PAGES_KEY: &str = "notifyAddedStatusPagesOfIncidentCreated";

/// `IncidentScopeAddedPagesNotification.queuedMessage`.
pub(crate) const ADDED_PAGES_QUEUED_MESSAGE: &str = "Status pages were added to this incident. Their subscribers will be sent the notification that this incident was created.";

/// Refusal when a multi-incident scope update would have to seed inconsistent
/// `statusPagesNotifiedOnCreation` lists across the matched incidents.
const DIFFERENT_NOTIFIED_RECORD_MESSAGE: &str = "These incidents cannot be sent the incident-created notification for their added status pages together: they were limited to different status pages, or not all of them were ever announced. Change them one at a time.";

/// Applies Node's `StatusPageVisibility.normalizeWrite` and
/// `StatusPageVisibilityQuery.getRowWriteSql` to an `Incident` or `IncidentEpisode` update
/// (`A4-T2-03`):
/// - Writing `isPrivate` as truthy (anything other than `null` or `false`) switches
///   `isVisibleOnStatusPage` off in `update_by.data`.
/// - Writing `isVisibleOnStatusPage = true` without writing `isPrivate` sets
///   `update_by.row_write_sql["isVisibleOnStatusPage"] = ("isPrivate" IS NOT TRUE)`.
pub(super) fn apply_status_page_visibility_on_update(update_by: &mut UpdateBy) {
    let data = &mut update_by.data;
    if let Some(is_private) = data.get("isPrivate") {
        if !is_private.is_null() && to_stored_boolean(Some(is_private)) != Some(false) {
            data.insert("isVisibleOnStatusPage".to_string(), json!(false));
        }
    } else if to_stored_boolean(data.get("isVisibleOnStatusPage")) == Some(true) {
        update_by.row_write_sql.insert(
            "isVisibleOnStatusPage".to_string(),
            VISIBLE_UNLESS_PRIVATE_SQL.to_string(),
        );
    }
}

/// Carried per incident ID (lowercase) from `before_incident_update` to `on_update_success`.
#[derive(Debug, Clone)]
pub(super) struct StatusPageScopeCarry {
    pub(super) added_status_page_ids: Vec<String>,
    pub(super) removed_status_page_ids: Vec<String>,
    pub(super) is_scoped: bool,
    pub(super) notification_queued: bool,
    pub(super) notification_already_queued: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddedPagesAction {
    None,
    Queue,
    AlreadyQueued,
}

struct AddedPagesDecision {
    incident_id: String,
    action: AddedPagesAction,
    record_to_seed: Option<Vec<String>>,
}

/// `IncidentScopeAddedPagesNotification.isRequested`: only literal `true` or `"true"`.
fn is_added_pages_notification_requested(misc: &Map<String, Value>) -> bool {
    matches!(
        misc.get(NOTIFY_ADDED_STATUS_PAGES_KEY),
        Some(Value::Bool(true))
    ) || matches!(
        misc.get(NOTIFY_ADDED_STATUS_PAGES_KEY),
        Some(Value::String(s)) if s == "true"
    )
}

/// `IncidentScopeAddedPagesNotification.getRecordedStatusPageIds`.
fn recorded_status_page_ids(value: Option<&Value>) -> Option<Vec<String>> {
    let Value::Array(_) = value? else {
        return None;
    };
    Some(status_page_ids(value))
}

fn value_after_update<'a>(
    written: Option<&'a Value>,
    stored: Option<&'a Value>,
) -> Option<&'a Value> {
    written.or(stored)
}

fn is_private_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(v) => to_stored_boolean(Some(v)) != Some(false),
    }
}

fn is_shown_on_status_page(visible: Option<&Value>, private: Option<&Value>) -> bool {
    to_stored_boolean(visible) == Some(true) && !is_private_value(private)
}

/// `IncidentScopeAddedPagesNotification.getAction`.
fn decide_added_pages_action(
    added: &[String],
    status: Option<&str>,
    should_notify_on_create: Option<&Value>,
    visible_after: Option<&Value>,
    private_after: Option<&Value>,
    recorded: Option<&[String]>,
) -> AddedPagesAction {
    if added.is_empty() {
        return AddedPagesAction::None;
    }
    if to_stored_boolean(should_notify_on_create) != Some(true) {
        return AddedPagesAction::None;
    }
    if !is_shown_on_status_page(visible_after, private_after) {
        return AddedPagesAction::None;
    }
    match recorded {
        None => {
            if matches!(status, Some("Success" | "Failed")) {
                return AddedPagesAction::None;
            }
        }
        Some(rec) => {
            if added.iter().all(|id| rec.contains(id)) {
                return AddedPagesAction::None;
            }
        }
    }
    match status {
        Some("Pending" | "InProgress") => AddedPagesAction::AlreadyQueued,
        _ => AddedPagesAction::Queue,
    }
}

/// `IncidentService.applyStatusPageScopeToUpdate` +
/// `queueCreatedNotificationForAddedStatusPagesIfRequested` (`A4-T2-18`).
pub(super) async fn apply_status_page_scope_to_update_with_notifications(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<HashMap<String, StatusPageScopeCarry>, DbError> {
    let requested = status_page_ids(update_by.data.get("statusPages"));
    let mut select = columns(&[
        "_id",
        "projectId",
        "subscriberNotificationStatusOnIncidentCreated",
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
        "isVisibleOnStatusPage",
        "isPrivate",
        "statusPagesNotifiedOnCreation",
    ]);
    select.insert("statusPages".to_string(), json!({"_id": true}));
    let incidents = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;

    let final_ids = if update_by.props.is_root {
        requested
    } else {
        let held_by_incident: Vec<Vec<String>> = incidents
            .iter()
            .map(|incident| status_page_ids(incident.get("statusPages")))
            .collect();

        let hidden =
            hidden_status_pages_for_update(ctx, &held_by_incident, &update_by.props).await?;

        let merged = each_once(requested.into_iter().chain(hidden));
        let added = super::helpers::added_status_page_ids(&held_by_incident, &merged);
        if !added.is_empty() {
            let readable: HashSet<String> = readable_status_pages(ctx, &added, &update_by.props)
                .await?
                .into_iter()
                .map(|id| id.to_lowercase())
                .collect();
            if added.iter().any(|page| !readable.contains(page)) {
                return Err(DbError::NotAuthorized(unreadable_status_pages_message(
                    "incident",
                )));
            }
        }
        merged
    };

    let stubs: Vec<Value> = final_ids.iter().map(|id| json!({"_id": id})).collect();
    update_by
        .data
        .insert("statusPages".to_string(), Value::Array(stubs));
    update_by.server_set_columns.insert(
        "isScopedToStatusPages".to_string(),
        json!(!final_ids.is_empty()),
    );

    let final_set: HashSet<&String> = final_ids.iter().collect();
    let mut carries: HashMap<String, StatusPageScopeCarry> = HashMap::new();
    let mut decisions: Vec<AddedPagesDecision> = Vec::new();
    let explicit_status_written = update_by
        .data
        .contains_key("subscriberNotificationStatusOnIncidentCreated");

    for incident in &incidents {
        let incident_id = id_of(incident, "_id").to_lowercase();
        if incident_id.is_empty() {
            continue;
        }
        let before_pages = status_page_ids(incident.get("statusPages"));
        let before_set: HashSet<&String> = before_pages.iter().collect();
        let added_pages: Vec<String> = final_ids
            .iter()
            .filter(|id| !before_set.contains(id))
            .cloned()
            .collect();
        let removed_pages: Vec<String> = before_pages
            .iter()
            .filter(|id| !final_set.contains(id))
            .cloned()
            .collect();

        let recorded = recorded_status_page_ids(incident.get("statusPagesNotifiedOnCreation"));
        let status = incident
            .get("subscriberNotificationStatusOnIncidentCreated")
            .and_then(Value::as_str);
        let should_notify = value_after_update(
            update_by
                .data
                .get("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"),
            incident.get("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"),
        );
        let visible_after = value_after_update(
            update_by.data.get("isVisibleOnStatusPage"),
            incident.get("isVisibleOnStatusPage"),
        );
        let private_after =
            value_after_update(update_by.data.get("isPrivate"), incident.get("isPrivate"));

        let action = decide_added_pages_action(
            &added_pages,
            status,
            should_notify,
            visible_after,
            private_after,
            recorded.as_deref(),
        );

        let record_to_seed = if action == AddedPagesAction::Queue && recorded.is_none() {
            Some(before_pages)
        } else {
            None
        };

        carries.insert(
            incident_id.clone(),
            StatusPageScopeCarry {
                added_status_page_ids: added_pages,
                removed_status_page_ids: removed_pages,
                is_scoped: !final_ids.is_empty(),
                notification_queued: false,
                notification_already_queued: action == AddedPagesAction::AlreadyQueued
                    && !explicit_status_written,
            },
        );
        decisions.push(AddedPagesDecision {
            incident_id,
            action,
            record_to_seed,
        });
    }

    if is_added_pages_notification_requested(&update_by.misc_data_props)
        && !explicit_status_written
        && decisions
            .iter()
            .any(|d| d.action == AddedPagesAction::Queue)
        && decisions.iter().all(|d| {
            matches!(
                d.action,
                AddedPagesAction::Queue | AddedPagesAction::AlreadyQueued
            )
        })
    {
        let seeded: Vec<&Vec<String>> = decisions
            .iter()
            .filter_map(|d| d.record_to_seed.as_ref())
            .collect();
        if !seeded.is_empty() {
            let mut first_sorted = seeded[0].clone();
            first_sorted.sort();
            let all_match = seeded.len() == decisions.len()
                && seeded.iter().all(|rec| {
                    let mut s = (*rec).clone();
                    s.sort();
                    s == first_sorted
                });
            if !all_match {
                return refuse(DIFFERENT_NOTIFIED_RECORD_MESSAGE);
            }
            update_by.server_set_columns.insert(
                "statusPagesNotifiedOnCreation".to_string(),
                json!(seeded[0]),
            );
        }
        update_by.server_set_columns.insert(
            "subscriberNotificationStatusOnIncidentCreated".to_string(),
            json!("Pending"),
        );
        update_by.server_set_columns.insert(
            "subscriberNotificationStatusMessage".to_string(),
            json!(ADDED_PAGES_QUEUED_MESSAGE),
        );
        for d in &decisions {
            if d.action == AddedPagesAction::Queue {
                if let Some(carry) = carries.get_mut(&d.incident_id) {
                    carry.notification_queued = true;
                }
            }
        }
    }

    Ok(carries)
}

/// Writes the status-page scope-change feed entry and requeues the incident-created notification
/// if a concurrent send finished without reaching the newly added pages (`A4-T2-18`).
pub(super) async fn finish_status_page_scope_update(
    ctx: HookContext<'_>,
    dashboard_url: &DashboardUrl,
    project_id: &str,
    incident_id: Uuid,
    change: &StatusPageScopeCarry,
    props: &InteractionProps,
) {
    let inc_id_str = incident_id.to_string();
    if !change.added_status_page_ids.is_empty() || !change.removed_status_page_ids.is_empty() {
        if let Some(markdown) =
            build_status_page_scope_feed_markdown(ctx, dashboard_url, project_id, change).await
        {
            write_feed_entry(
                ctx.service,
                FeedEntryWrite {
                    kind: FeedRecordKind::Incident,
                    project_id,
                    record_id: &inc_id_str,
                    event_type: "IncidentUpdated",
                    markdown: format!("**Incident was updated.**{markdown}"),
                    more_info: None,
                    display_color: Some(GRAY_500.to_string()),
                },
                props,
            )
            .await;
        }
    }
    requeue_created_notification_if_added_pages_were_missed(ctx, incident_id, change).await;
}

async fn build_status_page_scope_feed_markdown(
    ctx: HookContext<'_>,
    dashboard_url: &DashboardUrl,
    project_id: &str,
    change: &StatusPageScopeCarry,
) -> Option<String> {
    let changed = [
        &change.added_status_page_ids,
        &change.removed_status_page_ids,
    ];
    let all_ids = each_once(changed.into_iter().flatten().cloned());
    let pages: Vec<PgRow> = match find_rows(
        ctx,
        "StatusPage",
        object([
            ("_id", json!({"_type": "Includes", "value": all_ids})),
            ("projectId", json!(project_id)),
        ]),
        columns(&["_id", "name"]),
        None,
        super::super::LIMIT_PER_PROJECT,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                project_id,
                error = %err,
                "Failed loading status page names for incident scope change feed"
            );
            return None;
        }
    };

    let format_lines = |ids: &[String]| -> MarkdownText {
        let lines: Vec<MarkdownText> = ids
            .iter()
            .map(|id| {
                let found = pages
                    .iter()
                    .find(|p| id_of(p, "_id").eq_ignore_ascii_case(id));
                match found {
                    None => FeedMarkdown::template(&["- A deleted status page\n"], &[]),
                    Some(page) => {
                        let name = page
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Untitled status page");
                        let base = dashboard_url.as_str().trim_end_matches('/');
                        let link = format!("{base}/{project_id}/status-pages/{id}");
                        FeedMarkdown::template(
                            &["- [", "](", ")\n"],
                            &[MarkdownArg::Text(name), MarkdownArg::Text(&link)],
                        )
                    }
                }
            })
            .collect();
        let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::join(&args, "")
    };

    let mut markdown = String::new();
    if !change.added_status_page_ids.is_empty() {
        markdown.push_str("\n\n**📣 Status Pages Added**:\n");
        markdown.push_str(format_lines(&change.added_status_page_ids).as_str());
    }
    if !change.removed_status_page_ids.is_empty() {
        markdown.push_str("\n\n**🔕 Status Pages Removed**:\n");
        markdown.push_str(format_lines(&change.removed_status_page_ids).as_str());
    }
    if change.is_scoped {
        markdown.push_str("\n\nThis incident is shown on, and notifies the subscribers of, only its selected status pages that list its monitors.\n");
    } else {
        markdown.push_str("\n\nThis incident is no longer limited to specific status pages: it is shown on every status page that lists its monitors, except pages that only show incidents limited to them.\n");
    }
    if change.notification_queued {
        markdown.push_str("\nSubscribers of the added status pages will be sent the notification that this incident was created.\n");
    }
    Some(markdown)
}

async fn requeue_created_notification_if_added_pages_were_missed(
    ctx: HookContext<'_>,
    incident_id: Uuid,
    change: &StatusPageScopeCarry,
) {
    if !change.notification_already_queued || change.added_status_page_ids.is_empty() {
        return;
    }
    let rows = match find_rows(
        ctx,
        "Incident",
        object([("_id", json!(incident_id.to_string()))]),
        columns(&[
            "subscriberNotificationStatusOnIncidentCreated",
            "statusPagesNotifiedOnCreation",
        ]),
        None,
        1,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                incident_id = %incident_id,
                error = %err,
                "Failed checking whether added status pages were notified on creation"
            );
            return;
        }
    };
    let Some(row) = rows.first() else {
        return;
    };
    if row
        .get("subscriberNotificationStatusOnIncidentCreated")
        .and_then(Value::as_str)
        != Some("Success")
    {
        return;
    }
    let recorded =
        recorded_status_page_ids(row.get("statusPagesNotifiedOnCreation")).unwrap_or_default();
    let missed = change
        .added_status_page_ids
        .iter()
        .any(|id| !recorded.contains(id));
    if !missed {
        return;
    }
    let Ok(incident_table) = table("Incident") else {
        return;
    };
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    let patch = object([
        (
            "subscriberNotificationStatusOnIncidentCreated",
            json!("Pending"),
        ),
        (
            "subscriberNotificationStatusMessage",
            json!(ADDED_PAGES_QUEUED_MESSAGE),
        ),
    ]);
    if let Err(err) = ctx
        .service
        .update_one_by_id(incident_table, incident_id, patch, None, &props)
        .await
    {
        tracing::error!(
            incident_id = %incident_id,
            error = %err,
            "Failed requeuing incident created notification for missed status pages"
        );
    }
}
