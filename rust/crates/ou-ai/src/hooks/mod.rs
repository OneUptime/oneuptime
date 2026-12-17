//! The hooks of the AI models whose records the dashboard lists and edits through the
//! generic API, as Node's services override them:
//!
//! - `LlmProvider` (`LlmProviderService`): a new provider is its project's default unless it
//!   says otherwise, a project has one default (`ProjectDefaultRow`), and only those who may
//!   read a provider's API key change where it is sent (its Base URL).
//! - `AIConversation`, `AIConversationMessage` and `AIRunEvent` (`pinQueryToRequestingUser`):
//!   a person's AI conversations, and the events of their AI runs, are theirs alone - reads
//!   (and a conversation's updates and deletes) are held to the person's own.
//! - `ExternalMcpServer` (`ExternalMcpServerService`): see [`external_mcp_server`].
//! - `ExternalMcpToolReadOnlyMark` (`ExternalMcpToolReadOnlyMarkService`): see
//!   [`external_mcp_tool_read_only_mark`].
//! - `AIRun` and `AIAgentTaskPullRequest` (`AIRunService`, `AIAgentTaskPullRequestService`):
//!   who reads OneUptime AI's runs and the pull requests they opened, and what a run created
//!   through the API carries; see [`ai_run`].
//!
//! [`register_model_hooks`] registers them into the registry the server hands every
//! `PgService`.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{
    operational_wildcard_for, CreateBy, DatabaseRequestType, DbError, DeleteBy, FindBy,
    HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind,
    OnUpdate, PgHookRegistry, PgRow, PgService, RbacEngine, UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::daily_limits::apply_ai_daily_limit_rules;

pub mod ai_run;
pub mod external_mcp_server;
pub mod external_mcp_tool_read_only_mark;

pub use ai_run::{
    AiAgentTaskPullRequestHooks, AiRunHooks, AI_RUNS_ARE_PERSONAL_MESSAGE,
    PULL_REQUEST_AI_RUN_NOT_FOUND_MESSAGE,
};
pub use external_mcp_server::ExternalMcpServerHooks;
pub use external_mcp_tool_read_only_mark::ExternalMcpToolReadOnlyMarkHooks;

/// Who may change a provider's Base URL, told to anyone else (`getBaseUrlRefusal`): the
/// titles of the column's update permissions.
pub const BASE_URL_REFUSAL: &str = "Only Project Owner or Project Admin can change the Base URL of an LLM provider: its API key and Additional Parameters are sent to that address.";

/// A person's AI conversations, asked for by no person (`pinQueryToRequestingUser`).
pub const AI_CONVERSATIONS_ARE_PERSONAL_MESSAGE: &str =
    "AI conversations are personal and can only be accessed by the user who created them.";

/// A request made by no one (`DatabaseCommonInteractionPropsUtil.assertCredentialsPresent`).
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// The hooks of `LlmProvider` (`LlmProviderService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmProviderHooks;

/// Whether `props` may write a provider's Base URL on an update (`mayChangeBaseUrl`):
/// OneUptime, a master admin, or a caller who holds one of the column's update permissions,
/// by the rule the update's column check holds them to.
fn may_change_base_url(ctx: &HookContext<'_>, props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let permissions = ctx
        .table
        .find_column("baseUrl")
        .map(|column| column.update_permissions())
        .unwrap_or_default();
    RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref()).is_granted_any(
        permissions,
        operational_wildcard_for(ctx.table, DatabaseRequestType::Update),
    )
}

/// The id a row holds in `column`.
fn id_in(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(ou_db_pg::relation_id::read)
}

/// The table named `name`.
fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::metadata::find_table(name)
        .ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// The first row of `table` that `query` matches, read as OneUptime with `columns`.
async fn root_read(
    service: &PgService,
    table: &'static PgTableDescriptor,
    query: Value,
    columns: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let query = query.as_object().cloned().unwrap_or_default();
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// Whether `id` is an id as Node takes one (`ObjectID.isValidUUID`): five groups of hex digits,
/// of either case, joined by hyphens.
fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Takes the default from every other row of `project_id` (`takeDefaultFromOtherRows`): the
/// rows `keep_ids` names stay its default.
async fn take_default_from_other_rows(
    ctx: &HookContext<'_>,
    project_id: &str,
    keep_ids: &[String],
) -> Result<(), DbError> {
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert("isDefault".to_string(), Value::Bool(true));
    query.insert(
        "_id".to_string(),
        json!({"_type": "IncludesNoneOrNull", "value": keep_ids}),
    );
    let mut data = Map::new();
    data.insert("isDefault".to_string(), Value::Bool(false));
    ctx.service
        .update_by(
            ctx.table,
            UpdateBy::new(query, data, InteractionProps::root()),
        )
        .await?;
    Ok(())
}

#[async_trait]
impl ModelHooks for LlmProviderHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: ou_db_pg::CreateBy,
    ) -> Result<OnCreate, DbError> {
        // A new provider is its project's default unless it says otherwise.
        create_by
            .data
            .entry("isDefault".to_string())
            .or_insert(Value::Bool(true));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if created.get("isDefault") == Some(&Value::Bool(true)) {
            if let (Some(id), Some(project_id)) =
                (id_in(&created, "_id"), id_in(&created, "projectId"))
            {
                take_default_from_other_rows(&ctx, &project_id, &[id]).await?;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("baseUrl") && !may_change_base_url(&ctx, &update_by.props) {
            return Err(DbError::NotAuthorized(BASE_URL_REFUSAL.to_string()));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if on_update.update_by.data.get("isDefault") != Some(&Value::Bool(true))
            || updated_ids.is_empty()
        {
            return Ok(());
        }
        let ids: Vec<String> = updated_ids.iter().map(Uuid::to_string).collect();
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({"_type": "Includes", "value": ids}),
        );
        let select: Map<String, Value> = [("_id", true), ("projectId", true)]
            .into_iter()
            .map(|(column, on)| (column.to_string(), Value::Bool(on)))
            .collect();
        let limit = u32::try_from(updated_ids.len()).unwrap_or(u32::MAX);
        let updated = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await?;
        // Each project's rows the update made its default stay its default.
        let mut by_project: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in &updated.rows {
            if let (Some(id), Some(project_id)) = (id_in(row, "_id"), id_in(row, "projectId")) {
                by_project.entry(project_id).or_default().push(id);
            }
        }
        for (project_id, keep_ids) in &by_project {
            take_default_from_other_rows(&ctx, project_id, keep_ids).await?;
        }
        Ok(())
    }
}

/// The hooks that keep a person's AI conversations, and their runs' events, theirs: reads, and
/// with `pins_writes` updates and deletes, are held to the rows whose `user_column` is the
/// caller (`pinQueryToRequestingUser`).
#[derive(Debug, Clone, Copy)]
pub struct PersonalRecordHooks {
    /// The column that names the record's person.
    pub user_column: &'static str,
    /// Whether updates and deletes are held to the person's rows as well.
    pub pins_writes: bool,
}

/// `query`, held to the caller's own rows (`pinQueryToRequestingUser`): OneUptime and a
/// master admin reach every row; anyone else must be a person.
fn pin_to_requesting_user(
    query: &mut Map<String, Value>,
    props: &InteractionProps,
    user_column: &str,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let Some(user_id) = props.user_id.clone() else {
        return Err(DbError::NotAuthorized(
            AI_CONVERSATIONS_ARE_PERSONAL_MESSAGE.to_string(),
        ));
    };
    query.insert(user_column.to_string(), Value::String(user_id));
    Ok(())
}

#[async_trait]
impl ModelHooks for PersonalRecordHooks {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        pin_to_requesting_user(&mut find_by.query, &find_by.props, self.user_column)?;
        Ok(OnFind::new(find_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if self.pins_writes {
            pin_to_requesting_user(&mut update_by.query, &update_by.props, self.user_column)?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if self.pins_writes {
            pin_to_requesting_user(&mut delete_by.query, &delete_by.props, self.user_column)?;
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Model hooks enforcing `ProjectService.applyAiDailyLimitRules` on `Project` creates and
/// updates (`#14196`): blank strings clear to `null`, numeric strings coerce to numbers,
/// out-of-range/non-whole/non-numeric values return `DbError::BadData`, and non-null spend
/// limits are refused when billing is off.
///
/// Not registered by [`register_model_hooks`] because `ou-domain-core` owns the `"Project"`
/// hook entry in the shared registry; compose via [`apply_ai_daily_limit_rules`] or register
/// directly when running `Project` writes in isolation.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectAiDailyLimitsHooks {
    /// Whether billing is enabled on this server (`BILLING_ENABLED`).
    pub billing_enabled: bool,
}

impl ProjectAiDailyLimitsHooks {
    /// Creates `Project` AI daily limit hooks with the given billing mode.
    pub const fn new(billing_enabled: bool) -> Self {
        Self { billing_enabled }
    }
}

#[async_trait]
impl ModelHooks for ProjectAiDailyLimitsHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        apply_ai_daily_limit_rules(&mut create_by.data, self.billing_enabled)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        apply_ai_daily_limit_rules(&mut update_by.data, self.billing_enabled)?;
        Ok(OnUpdate::new(update_by))
    }
}

/// The tables whose hooks this crate holds, each with them.
fn model_hooks() -> [(&'static str, Arc<dyn ModelHooks>); 6] {
    [
        ("LlmProvider", Arc::new(LlmProviderHooks)),
        ("ExternalMcpServer", Arc::new(ExternalMcpServerHooks)),
        (
            "ExternalMcpToolReadOnlyMark",
            Arc::new(ExternalMcpToolReadOnlyMarkHooks),
        ),
        (
            "AIConversation",
            Arc::new(PersonalRecordHooks {
                user_column: "createdByUserId",
                pins_writes: true,
            }),
        ),
        (
            "AIConversationMessage",
            Arc::new(PersonalRecordHooks {
                user_column: "userId",
                pins_writes: false,
            }),
        ),
        // `AIRunEventService.onBeforeFind`: its updates and deletes are no one's but
        // OneUptime's (the table permits none).
        (
            "AIRunEvent",
            Arc::new(PersonalRecordHooks {
                user_column: "userId",
                pins_writes: false,
            }),
        ),
    ]
}

/// Registers the hooks of the AI models into `registry`: an AI run created through the API is
/// refused while a product it works on is off, as `server_products` and what an admin saved say.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    server_products: &ServerProductsSource,
) -> Result<(), HookRegistryError> {
    for (table, hooks) in model_hooks() {
        registry.register(table, hooks)?;
    }
    registry.register("AIRun", Arc::new(AiRunHooks::new(server_products.clone())))?;
    registry.register(
        "AIAgentTaskPullRequest",
        Arc::new(AiAgentTaskPullRequestHooks),
    )?;
    Ok(())
}
