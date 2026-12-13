//! The hooks of the models whose services the notification code owns in Node, run by
//! `PgService` where Node's `DatabaseService` runs them.
//!
//! [`register_model_hooks`] registers every one of them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

use async_trait::async_trait;
use ou_db_pg::{
    find_table, CreateBy, DbError, DeleteBy, FindBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgHookRegistry, UpdateBy,
};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// The table of the links between a OneUptime user and their Slack or Microsoft Teams
/// account (`WorkspaceUserAuthToken`).
pub const WORKSPACE_USER_AUTH_TOKEN_TABLE: &str = "WorkspaceUserAuthToken";

/// What a write of a link by anybody but the sign-ins is refused with
/// (`WorkspaceUserAuthTokenService.WRITTEN_BY_SIGN_IN_ONLY_MESSAGE`).
pub const WRITTEN_BY_SIGN_IN_ONLY_MESSAGE: &str = "A Slack or Microsoft Teams account is connected only by signing in to it, under User Settings > Workspace.";

/// A read of the links, held to the ones a sign-in wrote (`onlyLinksMadeBySignIn`): a link
/// that names its creator was typed in through the API, when the API still wrote links,
/// and counts for nobody. A read that asks about the creator itself is left as it asks.
pub fn only_links_made_by_sign_in(mut query: Map<String, Value>) -> Map<String, Value> {
    if !query.contains_key("createdByUserId") && !query.contains_key("createdByUser") {
        query.insert("createdByUserId".to_string(), json!({ "_type": "IsNull" }));
    }
    query
}

/// The table of a person's notification methods that point at their link of each chat
/// (`WorkspaceType`): a method goes when its link goes.
fn notification_method_table(workspace_type: Option<&str>) -> Option<&'static str> {
    match workspace_type? {
        "Slack" => Some("UserSlack"),
        "MicrosoftTeams" => Some("UserMicrosoftTeams"),
        "Mattermost" => Some("UserMattermost"),
        _ => None,
    }
}

/// The hooks of `WorkspaceUserAuthToken` (`WorkspaceUserAuthTokenService`): only the
/// sign-ins write a link, as OneUptime, and a read finds only the links they wrote. A
/// link that goes takes its person's notification methods of that chat in the project
/// with it: a rule routed to a method whose link is gone fails, where a person with no
/// such method is still reached through their verified methods.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceUserAuthTokenHooks;

#[async_trait]
impl ModelHooks for WorkspaceUserAuthTokenHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            return Err(DbError::NotAuthorized(
                WRITTEN_BY_SIGN_IN_ONLY_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        find_by.query = only_links_made_by_sign_in(std::mem::take(&mut find_by.query));
        Ok(OnFind::new(find_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            return Err(DbError::NotAuthorized(
                WRITTEN_BY_SIGN_IN_ONLY_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select =
            json!({ "_id": true, "projectId": true, "userId": true, "workspaceType": true });
        let select = select.as_object().cloned().unwrap_or_default();
        let links = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        for link in links {
            let (Some(project_id), Some(user_id), Some(table)) = (
                link.get("projectId").filter(|id| !id.is_null()),
                link.get("userId").filter(|id| !id.is_null()),
                notification_method_table(link.get("workspaceType").and_then(Value::as_str))
                    .and_then(find_table),
            ) else {
                continue;
            };
            let mut methods = Map::new();
            methods.insert("projectId".to_string(), project_id.clone());
            methods.insert("userId".to_string(), user_id.clone());
            let mut methods = DeleteBy::new(methods, InteractionProps::root());
            methods.limit = LIMIT_MAX;
            ctx.service.delete_by(table, methods).await?;
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// The tables whose hooks this crate holds, each with them.
fn model_hooks() -> [(&'static str, Arc<dyn ModelHooks>); 1] {
    [(
        WORKSPACE_USER_AUTH_TOKEN_TABLE,
        Arc::new(WorkspaceUserAuthTokenHooks),
    )]
}

/// Registers the hooks of every model this crate owns into `registry`.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    for (table, hooks) in model_hooks() {
        registry.register(table, hooks)?;
    }
    Ok(())
}
