//! The hooks of a dismissed recommendation (`RecommendationDismissalService`).

use crate::js;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate};

/// Node's `RecommendationType`, in its order.
pub const RECOMMENDATION_TYPES: [&str; 5] = [
    "Monitor",
    "DataCheck",
    "DataSource",
    "SetupHealth",
    "DataIssue",
];

/// The hooks of `RecommendationDismissal`: `recommendationType` is a string column rather
/// than an enum, so nothing below the hook would refuse a typo, and a dismissal written under
/// "monitor" would be one the page never finds; a dismissal names its recommendation too.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecommendationDismissalHooks;

#[async_trait]
impl ModelHooks for RecommendationDismissalHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let kind = data.get("recommendationType");
        let Some(kind) = kind.filter(|_| !js::is_falsy(kind)) else {
            return Err(DbError::BadData(
                "Recommendation type is required.".to_string(),
            ));
        };
        if !kind
            .as_str()
            .is_some_and(|kind| RECOMMENDATION_TYPES.contains(&kind))
        {
            return Err(DbError::BadData(format!(
                "Invalid recommendation type: {}. Valid types are {}.",
                js::to_string(kind),
                RECOMMENDATION_TYPES.join(", ")
            )));
        }
        if js::is_falsy(data.get("recommendationId")) {
            return Err(DbError::BadData(
                "Recommendation ID is required.".to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }
}
