//! A cost group as it is written (`CloudCostGroupService`):
//!
//! - its rules are read as the allocation reads them, and refused with what to fix when they
//!   cannot be. Every record a rule names being the project's is `ou_db_pg`'s project
//!   references' check;
//! - a shared group's split is one OneUptime knows, and its fixed percentages name other groups
//!   of the same view and add up to 100;
//! - a view holds at most 500 groups;
//! - the rules of a group OneUptime made for a view per tag value or owner team are
//!   OneUptime's: a person may rename it, link it to a team or share it, but not rewrite what
//!   it is made for. In a view that a person has changed to groups of their own they may, and
//!   the group is theirs then: what it was made for is forgotten.
//!
//! And a cost view whose groups OneUptime makes gets them right after it is saved
//! (`CloudCostViewService.makeGroupsSoon`): the hook queues `Cloud:MakeCloudCostGroups` for it,
//! which the worker runs without making the write wait. A view whose groups were made for
//! another tag, or for owner teams, has them replaced by that run; it is refused the change while
//! one of them is somebody's (`super::grouping`). What a view's own columns are held to is
//! `ou_model_hooks::views`'.

use super::grouping::{self, MadePer};
use super::job::MAKE_GROUPS_JOB;
use crate::cloud_shared::select_of;
use crate::live_clients::WORKER_QUEUE_NAME;
use async_trait::async_trait;
use ou_analytics_api::cloud_cost::allocation::split::{
    read_shared_percentages, SharedPercentages, SharedSplit, MAX_GROUPS_PER_VIEW,
};
use ou_analytics_api::cloud_cost::rules::{read_rules, rules_json};
use ou_db_pg::relation_id::read_into_id_column;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, PgRow,
    UpdateBy,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// `CLOUD_COST_GROUP_SPLIT_ERROR`.
pub const SPLIT_ERROR: &str =
    "Choose how a shared group is split: Even, Proportional, Fixed or Kubernetes.";
/// `CLOUD_COST_GROUP_AUTOMATIC_RULES_ERROR`.
pub const AUTOMATIC_RULES_ERROR: &str = "OneUptime makes this group's rules for its view, one group per tag value or owner team. Rename it, link it to a team or share it instead, or add a group of your own.";
/// `CLOUD_COST_GROUP_PERCENTAGES_VIEW_ERROR`.
pub const PERCENTAGES_VIEW_ERROR: &str =
    "A shared group's percentages must name other groups of the same view.";

/// `CLOUD_COST_GROUP_LIMIT_ERROR`.
pub fn limit_error() -> String {
    format!("A cost view holds at most {MAX_GROUPS_PER_VIEW} groups. Remove some, or sort the rest in another view.")
}

/// A group's view, by its ID column and by its relation.
const VIEW_KEYS: [&str; 2] = ["cloudCostViewId", "cloudCostView"];

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The rules as a group keeps them, refused with what to fix when they cannot be read.
fn normalize_rules(value: Option<&Value>) -> Result<Value, DbError> {
    Ok(rules_json(&read_rules(value).map_err(bad)?))
}

/// `normalizeSplit`: a shared group's split, in proportion when it names none.
fn normalize_split(value: Option<&Value>) -> Result<Value, DbError> {
    let split = match value {
        None | Some(Value::Null) => SharedSplit::default(),
        Some(Value::String(text)) if text.is_empty() => SharedSplit::default(),
        Some(Value::String(text)) => SharedSplit::parse(text).ok_or_else(|| bad(SPLIT_ERROR))?,
        Some(_) => return Err(bad(SPLIT_ERROR)),
    };
    Ok(json!(split.as_str()))
}

/// The percentages as a group keeps them: each other group's ID and its percent.
fn percentages_json(percentages: &SharedPercentages) -> Value {
    Value::Object(
        percentages
            .iter()
            .map(|(id, percent)| (id.clone(), js::number_value(*percent)))
            .collect(),
    )
}

/// `rulesDiffer`: whether two sets of rules read differently, as the allocation reads them.
fn rules_differ(stored: Option<&Value>, sent: Option<&Value>) -> bool {
    let read = |value: Option<&Value>| match read_rules(value) {
        Ok(rules) => rules_json(&rules),
        Err(_) => value.cloned().unwrap_or(Value::Null),
    };
    read(stored) != read(sent)
}

fn id_of(row: &PgRow, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .map(|id| id.trim().to_lowercase())
        .filter(|id| !id.is_empty())
}

/// Whether OneUptime makes the groups of a group's view.
fn is_in_a_made_view(group: &PgRow) -> bool {
    let column = |name: &str| group.get("cloudCostView").and_then(|view| view.get(name));
    made_per(column("grouping"), column("tagKey")).is_some()
}

/// `checkPercentagesInView`: fixed percentages name only other groups of the view. One that
/// names itself, or a group of another view, would split a cost onto something the view never
/// shows.
async fn check_percentages_in_view(
    ctx: &HookContext<'_>,
    percentages: &SharedPercentages,
    view_id: &str,
    group_id: Option<&str>,
) -> Result<(), DbError> {
    if percentages.is_empty() {
        return Ok(());
    }
    if group_id.is_some_and(|id| percentages.contains_key(id)) {
        return Err(bad(PERCENTAGES_VIEW_ERROR));
    }
    let query = Map::from_iter([("cloudCostViewId".to_string(), json!(view_id))]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let in_view: BTreeSet<String> = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            MAX_GROUPS_PER_VIEW as u32 + 1,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows
        .iter()
        .filter_map(|row| id_of(row, "_id"))
        .collect();
    if percentages.keys().any(|id| !in_view.contains(id)) {
        return Err(bad(PERCENTAGES_VIEW_ERROR));
    }
    Ok(())
}

/// The hooks of `CloudCostGroup`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudCostGroupHooks;

#[async_trait]
impl ModelHooks for CloudCostGroupHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let rules = normalize_rules(data.get("rules"))?;
        data.insert("rules".to_string(), rules);
        let split = normalize_split(data.get("sharedSplit"))?;
        data.insert("sharedSplit".to_string(), split);
        let percentages = read_shared_percentages(data.get("sharedPercentages")).map_err(bad)?;
        data.insert(
            "sharedPercentages".to_string(),
            percentages_json(&percentages),
        );
        // A group a person creates is theirs: only OneUptime's own writes make a group for a
        // tag value or a team.
        if !create_by.props.is_root {
            data.remove("automaticKey");
        }
        if let Some(view_id) = read_into_id_column(data, &VIEW_KEYS, "Cost View")? {
            let query = Map::from_iter([("cloudCostViewId".to_string(), json!(view_id))]);
            let count = ctx
                .service
                .count_by(ctx.table, query, None, &InteractionProps::root(), false)
                .await?
                .count;
            if count >= MAX_GROUPS_PER_VIEW as u64 {
                return Err(bad(limit_error()));
            }
            check_percentages_in_view(&ctx, &percentages, &view_id, None).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        let changes_rules = data.contains_key("rules");
        if changes_rules {
            let rules = normalize_rules(data.get("rules"))?;
            data.insert("rules".to_string(), rules);
        }
        if data.contains_key("sharedSplit") {
            let split = normalize_split(data.get("sharedSplit"))?;
            data.insert("sharedSplit".to_string(), split);
        }
        let mut percentages = SharedPercentages::new();
        if data.contains_key("sharedPercentages") {
            percentages = read_shared_percentages(data.get("sharedPercentages")).map_err(bad)?;
            data.insert(
                "sharedPercentages".to_string(),
                percentages_json(&percentages),
            );
        }
        if !changes_rules && percentages.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let mut select = select_of(&["_id", "automaticKey", "cloudCostViewId", "rules"]);
        let view = json!({ "grouping": true, "tagKey": true });
        select.insert("cloudCostView".to_string(), view);
        let groups = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let mut taken_over: Vec<Uuid> = Vec::new();
        for group in groups {
            let group_id = id_of(&group, "_id");
            // A form sends every field it shows, so a renamed group sends its rules too: only
            // rules that differ from its own rewrite it.
            let is_rewritten = changes_rules
                && !update_by.props.is_root
                && !js::is_falsy(group.get("automaticKey"))
                && rules_differ(group.get("rules"), update_by.data.get("rules"));
            if is_rewritten {
                if is_in_a_made_view(&group) {
                    return Err(bad(AUTOMATIC_RULES_ERROR));
                }
                taken_over.extend(group_id.as_deref().and_then(|id| Uuid::parse_str(id).ok()));
            }
            if let Some(view_id) = id_of(&group, "cloudCostViewId") {
                check_percentages_in_view(&ctx, &percentages, &view_id, group_id.as_deref())
                    .await?;
            }
        }
        update_by.empty_in_rows("automaticKey", &taken_over);
        Ok(OnUpdate::new(update_by))
    }
}

/// Queues the making of a view's groups (`makeGroupsSoon`): a queue that cannot be written is
/// logged, and the hourly job catches up.
async fn make_groups_soon(pool: &PgPool, view_id: Uuid) {
    let job = EnqueueJob::new(
        WORKER_QUEUE_NAME,
        json!({
            "jobName": MAKE_GROUPS_JOB,
            "data": { "cloudCostViewId": view_id.to_string() },
        }),
    );
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::error!(
            "Cost view {view_id}'s groups could not be made after it was saved: {error}"
        );
    }
}

/// What a view's groups are made per, as its columns say it.
fn made_per(grouping: Option<&Value>, tag_key: Option<&Value>) -> Option<MadePer> {
    MadePer::of_view(
        grouping.and_then(Value::as_str),
        tag_key.and_then(Value::as_str),
    )
}

/// What `CloudCostView` does once saved: the groups of one made per tag value or owner team.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudCostViewMakesGroups;

#[async_trait]
impl ModelHooks for CloudCostViewMakesGroups {
    /// A view is not given another tag, or owner teams in place of a tag, while that would take
    /// away a group of somebody's.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let sent = |column: &str| update_by.data.get(column).cloned();
        let (sent_grouping, sent_key) = (sent("grouping"), sent("tagKey"));
        let pool = ctx.service.primary_pool();
        let Some(pool) = pool.filter(|_| sent_grouping.is_some() || sent_key.is_some()) else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = select_of(&["_id", "grouping", "tagKey"]);
        let views = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for view in &views {
            let (held_grouping, held_key) = (view.get("grouping"), view.get("tagKey"));
            let before = made_per(held_grouping, held_key);
            let after = made_per(
                sent_grouping.as_ref().or(held_grouping),
                sent_key.as_ref().or(held_key),
            );
            let id = id_of(view, "_id").and_then(|id| Uuid::parse_str(&id).ok());
            let (Some(after), Some(id)) = (after, id) else {
                continue;
            };
            if before.as_ref() == Some(&after) {
                continue;
            }
            let groups = grouping::read_groups(pool, id, &after)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
            if let Some(refusal) = grouping::refusal(&groups) {
                return Err(bad(refusal));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let is_made_by_hand = created
            .get("grouping")
            .and_then(Value::as_str)
            .is_none_or(|grouping| grouping.is_empty() || grouping == "Rules");
        let id = id_of(&created, "_id").and_then(|id| Uuid::parse_str(&id).ok());
        if let (false, Some(id), Some(pool)) = (is_made_by_hand, id, ctx.service.primary_pool()) {
            make_groups_soon(pool, id).await;
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        if !data.contains_key("grouping") && !data.contains_key("tagKey") {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            for id in updated_ids {
                make_groups_soon(pool, *id).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_split_is_one_oneuptime_knows() {
        assert_eq!(normalize_split(None), Ok(json!("Proportional")));
        assert_eq!(normalize_split(Some(&json!(""))), Ok(json!("Proportional")));
        assert_eq!(normalize_split(Some(&json!("Even"))), Ok(json!("Even")));
        for refused in [json!("even"), json!(1)] {
            assert_eq!(
                normalize_split(Some(&refused)),
                Err(DbError::BadData(SPLIT_ERROR.to_string()))
            );
        }
    }

    #[test]
    fn oneuptime_makes_the_groups_of_a_view_by_a_tag_or_by_owner_team() {
        let is_made = |view: Value| {
            let group = Map::from_iter([("cloudCostView".to_string(), view)]);
            is_in_a_made_view(&group)
        };
        assert!(is_made(json!({"grouping": "TagValue", "tagKey": "team"})));
        assert!(is_made(json!({"grouping": "OwnerTeam", "tagKey": null})));
        assert!(!is_made(json!({"grouping": "Rules", "tagKey": "team"})));
        assert!(!is_made(Value::Null));
    }

    #[test]
    fn rules_differ_only_when_they_read_differently() {
        let stored = json!([{"conditions": [
            {"field": "tag", "operator": "is", "key": "team", "values": ["payments"]}
        ]}]);
        let same = json!([{"conditions": [
            {"field": "tag", "operator": "is", "key": " team ", "values": ["payments ", "Payments"]}
        ]}]);
        let other = json!([{"conditions": [
            {"field": "tag", "operator": "is", "key": "team", "values": ["data"]}
        ]}]);
        assert!(!rules_differ(Some(&stored), Some(&same)));
        assert!(rules_differ(Some(&stored), Some(&other)));
        assert!(!rules_differ(None, Some(&json!([]))));
        let limit_msg = limit_error();
        assert!(limit_msg.contains(&MAX_GROUPS_PER_VIEW.to_string()));
    }
}
