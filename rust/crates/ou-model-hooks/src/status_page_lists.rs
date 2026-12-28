//! The hooks of a status page's header links and its history chart's bar color rules
//! (`StatusPageHeaderLinkService`, `StatusPageHistoryChartBarColorRuleService`): lists their
//! owners put in order by dragging, whose `order` the service keeps for every caller. A delete
//! names one by its id, so a query that names none - a workflow's delete of many - cannot empty
//! a page's list.

use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete,
};

/// The hooks of a list of a status page.
#[derive(Debug, Clone, Copy)]
pub struct StatusPageListHooks {
    /// The refusal of one made on no status page.
    needs_a_page: &'static str,
    /// The refusal of a delete that does not name one by its id.
    delete_needs_an_id: &'static str,
}

/// The hooks of `StatusPageHeaderLink`.
pub const HEADER_LINKS: StatusPageListHooks = StatusPageListHooks {
    needs_a_page: "statusPageId is required",
    delete_needs_an_id: "_id should be present when deleting status page header link. Please try the delete with objectId",
};

/// The hooks of `StatusPageFooterLink` (`StatusPageFooterLinkService`, `#16634`).
pub const FOOTER_LINKS: StatusPageListHooks = StatusPageListHooks {
    needs_a_page: "statusPageId is required",
    delete_needs_an_id: "_id should be present when deleting status page footer link. Please try the delete with objectId",
};

/// The hooks of `StatusPageHistoryChartBarColorRule`.
pub const HISTORY_CHART_BAR_COLOR_RULES: StatusPageListHooks = StatusPageListHooks {
    needs_a_page: "Status Page Resource statusPageId is required",
    delete_needs_an_id: "_id should be present when deleting status page resource. Please try the delete with objectId",
};

#[async_trait]
impl ModelHooks for StatusPageListHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if create_by
            .data
            .get("statusPageId")
            .and_then(relation_id::read)
            .is_none()
        {
            return Err(DbError::BadData(self.needs_a_page.to_string()));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && crate::js::is_falsy(delete_by.query.get("_id")) {
            return Err(DbError::BadData(self.delete_needs_an_id.to_string()));
        }
        Ok(OnDelete::new(delete_by))
    }
}
