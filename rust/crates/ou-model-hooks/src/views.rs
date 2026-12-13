//! The hooks of a cost view (`CloudCostViewService`): how a view's groups are made, as it
//! is written - by hand, per value of a tag (which needs the tag's key), or per owner team.
//!
//! Node's success hooks also make the groups of a view made per tag value or owner team
//! right after the save (`CloudCostViewSync.makeGroupsForView`); Rust has no such sync yet,
//! so they are not run here (the hourly job makes them).

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, UpdateBy};
use serde_json::{json, Map, Value};

/// `CLOUD_COST_VIEW_GROUPING_ERROR`.
pub const CLOUD_COST_VIEW_GROUPING_ERROR: &str =
    "Choose how the view's groups are made: Rules, TagValue or OwnerTeam.";
/// `CLOUD_COST_VIEW_TAG_KEY_ERROR`.
pub const CLOUD_COST_VIEW_TAG_KEY_ERROR: &str =
    "A view with one group per tag value needs the tag's key, such as team or cost-center.";
/// `CLOUD_COST_TAG_KEY_MAX_LENGTH`: the longest tag key a cloud's cost keeps.
pub const CLOUD_COST_TAG_KEY_MAX_LENGTH: usize = 128;

/// `CloudCostViewGrouping`: groups written by hand, one per tag value, one per owner team.
pub const CLOUD_COST_VIEW_GROUPINGS: [&str; 3] = ["Rules", "TagValue", "OwnerTeam"];
const RULES: &str = "Rules";
const TAG_VALUE: &str = "TagValue";

/// `normalizeGrouping`: a view's grouping as kept, `Rules` when it names none.
pub fn normalize_grouping(value: Option<&Value>) -> Result<Value, DbError> {
    match value {
        None | Some(Value::Null) => Ok(json!(RULES)),
        Some(Value::String(grouping)) if grouping.is_empty() => Ok(json!(RULES)),
        Some(Value::String(grouping)) if CLOUD_COST_VIEW_GROUPINGS.contains(&grouping.as_str()) => {
            Ok(json!(grouping))
        }
        Some(_) => Err(DbError::BadData(CLOUD_COST_VIEW_GROUPING_ERROR.to_string())),
    }
}

/// `normalizeTagKey`: a tag's key as a view keeps it, trimmed as the clouds write it; `None`
/// for none.
pub fn normalize_tag_key(value: Option<&Value>) -> Result<Option<String>, DbError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let text = js::to_string(value);
    let key = js::trim(&text);
    if js::length(key) > CLOUD_COST_TAG_KEY_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "A tag's key is at most {CLOUD_COST_TAG_KEY_MAX_LENGTH} characters."
        )));
    }
    Ok((!key.is_empty()).then(|| key.to_string()))
}

/// The hooks of `CloudCostView`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudCostViewHooks;

#[async_trait]
impl ModelHooks for CloudCostViewHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let grouping = normalize_grouping(data.get("grouping"))?;
        let tag_key = normalize_tag_key(data.get("tagKey"))?;
        if grouping == TAG_VALUE && tag_key.is_none() {
            return Err(DbError::BadData(CLOUD_COST_VIEW_TAG_KEY_ERROR.to_string()));
        }
        data.insert("grouping".to_string(), grouping);
        match tag_key {
            Some(key) => data.insert("tagKey".to_string(), Value::String(key)),
            None => data.remove("tagKey"),
        };
        Ok(OnCreate::new(create_by))
    }

    /// A view made per tag value keeps a key: one asked to be made so, or whose key is
    /// taken away, is read with what it holds now.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if data.contains_key("grouping") {
            let grouping = normalize_grouping(data.get("grouping"))?;
            data.insert("grouping".to_string(), grouping);
        }
        if data.contains_key("tagKey") {
            let key = normalize_tag_key(data.get("tagKey"))?;
            data.insert("tagKey".to_string(), key.map_or(Value::Null, Value::String));
        }
        let sent_grouping = data.get("grouping").cloned();
        let sent_key = data.get("tagKey").cloned();
        let takes_key_away = sent_key.as_ref().is_some_and(Value::is_null);
        if sent_grouping.as_ref().is_some_and(|g| g == TAG_VALUE) || takes_key_away {
            let select: Map<String, Value> = [("grouping", true), ("tagKey", true)]
                .into_iter()
                .map(|(column, on)| (column.to_string(), Value::Bool(on)))
                .collect();
            let views = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for view in views {
                let grouping = sent_grouping.as_ref().or(view.get("grouping"));
                let tag_key = match &sent_key {
                    Some(key) => Some(key),
                    None => view.get("tagKey"),
                };
                if grouping.is_some_and(|g| g == TAG_VALUE) && js::is_falsy(tag_key) {
                    return Err(DbError::BadData(CLOUD_COST_VIEW_TAG_KEY_ERROR.to_string()));
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grouping_and_a_tag_key_read_as_a_view_keeps_them() -> Result<(), DbError> {
        assert_eq!(normalize_grouping(None)?, json!("Rules"));
        assert_eq!(normalize_grouping(Some(&json!(null)))?, json!("Rules"));
        assert_eq!(normalize_grouping(Some(&json!("")))?, json!("Rules"));
        assert_eq!(
            normalize_grouping(Some(&json!("OwnerTeam")))?,
            json!("OwnerTeam")
        );
        for refused in [json!("tagvalue"), json!(1)] {
            assert_eq!(
                normalize_grouping(Some(&refused)),
                Err(DbError::BadData(CLOUD_COST_VIEW_GROUPING_ERROR.to_string()))
            );
        }
        assert_eq!(
            normalize_tag_key(Some(&json!("  team "))),
            Ok(Some("team".to_string()))
        );
        assert_eq!(
            normalize_tag_key(Some(&json!(42))),
            Ok(Some("42".to_string()))
        );
        assert_eq!(normalize_tag_key(Some(&json!("   "))), Ok(None));
        assert_eq!(normalize_tag_key(Some(&json!(null))), Ok(None));
        assert_eq!(normalize_tag_key(None), Ok(None));
        assert_eq!(
            normalize_tag_key(Some(&json!("k".repeat(129)))),
            Err(DbError::BadData(
                "A tag's key is at most 128 characters.".to_string()
            ))
        );
        Ok(())
    }
}
