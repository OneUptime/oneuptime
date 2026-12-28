//! The costs by one of their tags, as `POST /cloud-cost/aggregate` sums them
//! (`CloudCostService.getTagKey`): what the Spend card, its environments and apps, the Cloud Cost
//! widget and the values offered in a cost group's rules read.

use super::accounts::refused_by_store;
use crate::AnalyticsApiError;
use ou_db_ch::{AggregateRequest, SortOrder};
use ou_model_hooks::js;
use ou_model_hooks::views::normalize_tag_key;
use serde_json::Value;

/// `request` with its `groupByAttributeKeys` read as the tag the costs are summed by: one at a
/// time, blank keys left out. Each row answers the tag and its value, "" for the costs without
/// it, as its `attributes`, and the costliest come first unless the request sorts them.
pub(crate) fn by_one_tag(
    mut request: AggregateRequest,
) -> Result<AggregateRequest, AnalyticsApiError> {
    let keys: Vec<Value> = request
        .group_by_attribute_keys
        .iter()
        .map(|key| js::trim(key))
        .filter(|key| !key.is_empty())
        .map(Value::from)
        .collect();
    if keys.len() > 1 {
        return Err(AnalyticsApiError::BadData(
            "Cloud costs are broken down by one tag at a time.".to_string(),
        ));
    }
    let tag_key = normalize_tag_key(keys.first()).map_err(refused_by_store)?;
    if tag_key.is_some() {
        // A row answers the tag asked for, and none of a cost's others.
        request.include_sample_attributes = false;
        if request.sort.is_empty() {
            request.sort = vec![(request.aggregate_column_name.clone(), SortOrder::Desc)];
        }
    }
    request.group_by_attribute_keys = tag_key.into_iter().collect();
    Ok(request)
}
