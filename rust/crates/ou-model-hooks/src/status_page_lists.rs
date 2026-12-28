//! The hooks of a status page's header links and its history chart's bar color rules
//! (`StatusPageHeaderLinkService`, `StatusPageHistoryChartBarColorRuleService`): lists their
//! owners put in order by dragging, whose `order` the service keeps for every caller. A delete
//! names one by its id, so a query that names none - a workflow's delete of many - cannot empty
//! a page's list.

use async_trait::async_trait;
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::{
    relation_id, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete,
};
use serde_json::{Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The hooks of a list of a status page.
#[derive(Debug, Clone, Copy)]
pub struct StatusPageListHooks {
    /// The refusal of one made on no status page.
    needs_a_page: &'static str,
    /// The refusal of a delete that does not name one by its id.
    delete_needs_an_id: &'static str,
    /// Optional per-status-page maximum item count (`@TotalItemsBy("statusPageId", max, refusal)`).
    max_per_page: Option<(u64, &'static str)>,
}

/// The hooks of `StatusPageHeaderLink`.
pub const HEADER_LINKS: StatusPageListHooks = StatusPageListHooks {
    needs_a_page: "statusPageId is required",
    delete_needs_an_id: "_id should be present when deleting status page header link. Please try the delete with objectId",
    max_per_page: Some((3, "This status page cannot have more than 3 header links")),
};

/// The hooks of `StatusPageFooterLink` (`StatusPageFooterLinkService`, `#16634`).
pub const FOOTER_LINKS: StatusPageListHooks = StatusPageListHooks {
    needs_a_page: "statusPageId is required",
    delete_needs_an_id: "_id should be present when deleting status page footer link. Please try the delete with objectId",
    max_per_page: Some((3, "This status page cannot have more than 3 footer links")),
};

/// The hooks of `StatusPageHistoryChartBarColorRule`.
pub const HISTORY_CHART_BAR_COLOR_RULES: StatusPageListHooks = StatusPageListHooks {
    needs_a_page: "Status Page Resource statusPageId is required",
    delete_needs_an_id: "_id should be present when deleting status page resource. Please try the delete with objectId",
    max_per_page: None,
};

/// Advisory-locked transactional cap for per-status-page link counts (`@TotalItemsBy`, #21704).
#[derive(Debug)]
struct StatusPageListCountLimit {
    table_name: &'static str,
    status_page_id: Uuid,
    max_count: u64,
    refusal: &'static str,
    lock_key: String,
}

impl StatusPageListCountLimit {
    fn new(
        table_name: &'static str,
        status_page_id: Uuid,
        max_count: u64,
        refusal: &'static str,
    ) -> Self {
        let lock_key = format!("status-page-list-limit:{table_name}:{status_page_id}");
        Self {
            table_name,
            status_page_id,
            max_count,
            refusal,
            lock_key,
        }
    }
}

#[async_trait]
impl CreateLimit for StatusPageListCountLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut sqlx::PgConnection) -> Result<(), DbError> {
        let sql = format!(
            r#"SELECT COUNT(*)::bigint FROM "{}"
               WHERE "statusPageId" = $1 AND "deletedAt" IS NULL"#,
            self.table_name
        );
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.status_page_id)
            .fetch_one(connection)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        if u64::try_from(count).unwrap_or(0) >= self.max_count {
            return Err(DbError::BadData(self.refusal.to_string()));
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for StatusPageListHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(status_page_id) = create_by
            .data
            .get("statusPageId")
            .and_then(relation_id::read)
        else {
            return Err(DbError::BadData(self.needs_a_page.to_string()));
        };
        if let Some((max_count, refusal)) = self.max_per_page {
            let mut query = Map::new();
            query.insert(
                "statusPageId".to_string(),
                Value::String(status_page_id.clone()),
            );
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            let limit = u32::try_from(max_count).unwrap_or(u32::MAX);
            let existing = ctx
                .service
                .find_by(
                    ctx.table,
                    query,
                    Some(&select),
                    None,
                    0,
                    limit,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            if u64::try_from(existing.len()).unwrap_or(0) >= max_count {
                return Err(DbError::BadData(refusal.to_string()));
            }
            if let Ok(page_uuid) = Uuid::parse_str(status_page_id.trim()) {
                create_by
                    .limits
                    .push(Arc::new(StatusPageListCountLimit::new(
                        ctx.table.table_name,
                        page_uuid,
                        max_count,
                        refusal,
                    )));
            }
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
