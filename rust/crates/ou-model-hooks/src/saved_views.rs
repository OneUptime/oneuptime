//! The hooks of the saved log, trace, metric and exception views (`LogSavedViewService`,
//! `TraceSavedViewService`, `MetricSavedViewService`, `ExceptionSavedViewService`): a project's
//! first saved view is its default unless the create says otherwise, and a view made the
//! default takes it from the others ([`ProjectDefaultRow`]).
//!
//! A saved log view belongs to the page it was saved on, its `scope`: the Logs page's have
//! none, a Kubernetes cluster's Logs tab's name that cluster. A saved metric view is of the
//! metrics Viewer or of the Metric Explorer, by its `viewType`. Each page has a default of its
//! own.

use crate::js;
use crate::project_default_row::ProjectDefaultRow;
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow};
use serde_json::Value;
use uuid::Uuid;

/// The Logs page's own views (`EXPLORER_SAVED_VIEW_SCOPE`), never stored: they are the views
/// with no scope.
const EXPLORER_SAVED_VIEW_SCOPE: &str = "explorer";

/// The column that marks a view as the default, and those that name the page of a log view and
/// of a metric view.
const IS_DEFAULT: &str = "isDefault";
const SCOPE: &str = "scope";
const VIEW_TYPE: &str = "viewType";

/// The metrics Viewer's views (`TelemetrySavedViewType.List`), and those of no type, saved
/// before a view had one.
const VIEWER: &str = "list";

/// A log view's page as the column holds it (`getSavedViewScopeColumnValue`): trimmed, and
/// none at all for the Logs page and for a blank one.
pub fn saved_view_scope(scope: Option<&Value>) -> Option<&str> {
    let trimmed = js::trim(scope?.as_str()?);
    (!trimmed.is_empty() && trimmed != EXPLORER_SAVED_VIEW_SCOPE).then_some(trimmed)
}

/// The hooks of a table of saved views.
#[derive(Debug, Clone, Copy)]
pub struct SavedViewHooks {
    defaults: ProjectDefaultRow,
    /// Whether a view names its page by a `scope`.
    has_scopes: bool,
}

impl SavedViewHooks {
    /// Views with one default a project.
    pub const fn of_a_project() -> Self {
        Self {
            defaults: ProjectDefaultRow::new(IS_DEFAULT),
            has_scopes: false,
        }
    }

    /// The log views: one default for each `scope`.
    pub const fn of_logs() -> Self {
        Self {
            defaults: ProjectDefaultRow::new(IS_DEFAULT).per(SCOPE, None),
            has_scopes: true,
        }
    }

    /// The metric views: one default for the Viewer and one for the Metric Explorer.
    pub const fn of_metrics() -> Self {
        Self {
            defaults: ProjectDefaultRow::new(IS_DEFAULT).per(VIEW_TYPE, Some(VIEWER)),
            has_scopes: false,
        }
    }
}

#[async_trait]
impl ModelHooks for SavedViewHooks {
    /// The first view is the default when the create does not say. It takes the default from
    /// no other view before it is saved.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.has_scopes {
            match saved_view_scope(create_by.data.get(SCOPE)).map(str::to_string) {
                Some(scope) => create_by
                    .data
                    .insert(SCOPE.to_string(), Value::String(scope)),
                None => create_by.data.remove(SCOPE),
            };
        }
        if !create_by.data.contains_key(IS_DEFAULT) {
            if let Some(is_taken) = self.defaults.is_taken(&ctx, &create_by.data).await? {
                create_by
                    .data
                    .insert(IS_DEFAULT.to_string(), Value::Bool(!is_taken));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.defaults.after_create(&ctx, &created).await?;
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.defaults
            .after_update(&ctx, &on_update.update_by, updated_ids)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_page_is_kept_trimmed_and_the_logs_page_as_none() {
        assert_eq!(
            saved_view_scope(Some(&json!("  kubernetes-cluster:1 "))),
            Some("kubernetes-cluster:1")
        );
        for none in [
            json!(""),
            json!("   "),
            json!("explorer"),
            json!(" explorer "),
            json!(null),
            json!(5),
        ] {
            assert_eq!(saved_view_scope(Some(&none)), None, "{none}");
        }
        assert_eq!(saved_view_scope(None), None);
    }
}
