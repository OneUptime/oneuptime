//! The hooks of the models this crate's routes serve: what Node's
//! `FileService`, `ProjectService` and `TableViewService` override when they
//! read, and what `FileService` and `TableViewService` refuse when they
//! write, run by `PgService` where Node's `DatabaseService` runs them, so a
//! read or write through the CRUD API answers what it answers in Node.
//!
//! [`register_model_hooks`] registers them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`.

use crate::billing_projects::{
    recharge_if_balance_is_low, AI_AUTO_RECHARGE_FAILED_PREFIX, DIRECT_PLAN_UPDATE_REFUSED_MESSAGE,
    SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX,
};
use async_trait::async_trait;
use ou_billing::BillingProvider;
use ou_cache::CacheBackend;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate, PgHookRegistry, PgRow,
    UpdateBy,
};
use ou_security::malware_scan::MalwareScanner;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// The ID that names no record (Node's `ObjectID.getZeroObjectID()`).
const ZERO_ID: &str = "00000000-0000-0000-0000-000000000000";

/// The facet of a view shared with its project (`TABLE_VIEW_SHARED_KEY`).
const SHARED_WITH_PROJECT: &str = "_isSharedWithProject";

/// Who but OneUptime itself updates a file is refused, in Node's words.
pub const FILE_UPDATE_REFUSED_MESSAGE: &str = "Not authorized to update a file.";

/// Who but OneUptime itself deletes a file is refused, in Node's words.
pub const FILE_DELETE_REFUSED_MESSAGE: &str = "Not authorized to delete a file.";

/// Sharing a view with the project, refused to whoever may not manage the
/// project's shared views.
pub const VIEW_SHARE_REFUSED_MESSAGE: &str =
    "Only a Project Owner or Project Admin can share a saved view with the project.";

/// Changing a view that is someone else's, or one shared with the project
/// without the right to manage those.
pub const VIEW_EDIT_REFUSED_MESSAGE: &str = "You can only edit your own personal saved views.";

/// Deleting a view that is someone else's, or one shared with the project
/// without the right to manage those.
pub const VIEW_DELETE_REFUSED_MESSAGE: &str = "You can only delete your own personal saved views.";

/// Registers the hooks of `File`, `Project` and `TableView` into
/// `registry`.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    registry.register("File", Arc::new(FileHooks::from_process_env()))?;
    registry.register("Project", Arc::new(ProjectHooks::default()))?;
    registry.register("TableView", Arc::new(TableViewHooks))?;
    Ok(())
}

/// `File`'s hooks (Node's `FileService`), scanning uploads with their
/// malware scanner.
#[derive(Debug, Clone)]
pub struct FileHooks {
    scanner: MalwareScanner,
}

impl FileHooks {
    /// The hooks, scanning uploads with the ClamAV daemon the process's
    /// environment names (`CLAMAV_HOST`, `CLAMAV_PORT`), as Node's
    /// `MalwareScanner` reads it: without one, nothing is scanned.
    pub fn from_process_env() -> Self {
        Self::with_scanner(MalwareScanner::from_process_env())
    }

    /// The hooks, scanning uploads with `scanner`.
    pub fn with_scanner(scanner: MalwareScanner) -> Self {
        Self { scanner }
    }
}

#[async_trait]
impl ModelHooks for FileHooks {
    /// An upload is of a type OneUptime takes, private, in the project it
    /// was sent from, and scanned when the installation scans files
    /// (`FileService.onBeforeCreate`, [`crate::file_uploads`]).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        crate::file_uploads::on_before_create(&self.scanner, create_by).await
    }

    /// Whoever is not OneUptime itself reads public files only, whatever
    /// the query asks of `isPublic` (`FileService.onBeforeFind`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if !find_by.props.is_root {
            find_by
                .query
                .insert("isPublic".to_string(), Value::Bool(true));
        }
        Ok(OnFind::new(find_by))
    }

    /// Only OneUptime itself updates a file (`FileService.onBeforeUpdate`).
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            return Err(DbError::NotAuthorized(
                FILE_UPDATE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// Only OneUptime itself deletes a file (`FileService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(DbError::NotAuthorized(
                FILE_DELETE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// `Project`'s hooks (Node's `ProjectService`).
#[derive(Clone, Default)]
pub struct ProjectHooks {
    billing_enabled: bool,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for ProjectHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectHooks")
            .field("billing_enabled", &self.billing_enabled)
            .field("has_billing_provider", &self.billing_provider.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl ProjectHooks {
    /// Builds `ProjectHooks` wired with a payment provider and cache so turning on
    /// Auto Recharge triggers an immediate top-up when the balance is below threshold
    /// (`ProjectService.onBeforeUpdate` -> `rechargeIfBalanceIsLow`, #14264).
    pub fn with_billing(
        billing_enabled: bool,
        billing_provider: Option<Arc<dyn BillingProvider>>,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self {
            billing_enabled,
            billing_provider,
            cache,
        }
    }
}

fn read_i64_field(row: &PgRow, key: &str) -> Option<i64> {
    row.get(key).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_f64().map(|f| f.round() as i64))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
}

#[async_trait]
impl ModelHooks for ProjectHooks {
    /// A caller who belongs to no project reads none, unless OneUptime
    /// itself or a master admin: the read goes on as OneUptime's, for the
    /// project no ID names (`ProjectService.onBeforeFind`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let props = &find_by.props;
        let in_no_project = props
            .user_global_access_permission
            .as_ref()
            .is_none_or(|global| global.project_ids.is_empty());
        if !props.is_root && !props.is_master_admin && in_no_project {
            find_by.props.is_root = true;
            find_by
                .query
                .insert("_id".to_string(), Value::String(ZERO_ID.to_string()));
        }
        Ok(OnFind::new(find_by))
    }

    /// Blocks direct `paymentProviderPlanId` updates when billing is enabled and
    /// triggers `rechargeIfBalanceIsLow` when SMS/Call or AI Auto Recharge is
    /// turned on (`ProjectService.onBeforeUpdate`, #14264).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if self.billing_enabled
            && !update_by.props.is_root
            && !update_by.props.ignore_hooks
            && update_by
                .data
                .get("paymentProviderPlanId")
                .is_some_and(|v| !v.is_null())
        {
            return Err(DbError::BadData(
                DIRECT_PLAN_UPDATE_REFUSED_MESSAGE.to_string(),
            ));
        }

        let enable_sms =
            update_by.data.get("enableAutoRechargeSmsOrCallBalance") == Some(&Value::Bool(true));
        let enable_ai =
            update_by.data.get("enableAutoRechargeAiBalance") == Some(&Value::Bool(true));

        if self.billing_enabled && (enable_sms || enable_ai) {
            if let Some(provider) = self.billing_provider.as_ref() {
                let select: Map<String, Value> = [
                    "_id",
                    "paymentProviderCustomerId",
                    "smsOrCallCurrentBalanceInUSDCents",
                    "autoRechargeSmsOrCallByBalanceInUSD",
                    "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
                    "aiCurrentBalanceInUSDCents",
                    "autoAiRechargeByBalanceInUSD",
                    "autoRechargeAiWhenCurrentBalanceFallsInUSD",
                ]
                .into_iter()
                .map(|c| (c.to_string(), Value::Bool(true)))
                .collect();

                let projects = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;

                for row in &projects {
                    let Some(project_id) = row.get("_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let customer_id = row.get("paymentProviderCustomerId").and_then(Value::as_str);

                    if enable_sms {
                        let current =
                            read_i64_field(row, "smsOrCallCurrentBalanceInUSDCents").unwrap_or(0);
                        let recharge_by =
                            read_i64_field(&update_by.data, "autoRechargeSmsOrCallByBalanceInUSD")
                                .or_else(|| {
                                    read_i64_field(row, "autoRechargeSmsOrCallByBalanceInUSD")
                                })
                                .unwrap_or(0);
                        let threshold = read_i64_field(
                            &update_by.data,
                            "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
                        )
                        .or_else(|| {
                            read_i64_field(row, "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD")
                        })
                        .unwrap_or(0);

                        if let Some(added) = recharge_if_balance_is_low(
                            provider.as_ref(),
                            self.cache.as_ref(),
                            project_id,
                            customer_id,
                            current,
                            recharge_by,
                            threshold,
                            "SMS & Call Balance Auto-Recharge",
                            SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX,
                            true,
                        )
                        .await
                        .map_err(|err| DbError::BadData(err.to_string()))?
                        {
                            let new_balance = current
                                .saturating_add(added)
                                .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                            let mut set_data = Map::new();
                            set_data.insert(
                                "smsOrCallCurrentBalanceInUSDCents".to_string(),
                                json!(new_balance),
                            );
                            set_data.insert(
                                "lowCallAndSMSBalanceNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "failedCallAndSMSBalanceChargeNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "notEnabledSmsOrCallNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            let mut q = Map::new();
                            q.insert("_id".to_string(), Value::String(project_id.to_string()));
                            let mut root_props = InteractionProps::root();
                            root_props.ignore_hooks = true;
                            let mut update = UpdateBy::new(q, set_data, root_props);
                            update.limit = 1;
                            ctx.service.update_by(ctx.table, update).await?;
                        }
                    }

                    if enable_ai {
                        let current =
                            read_i64_field(row, "aiCurrentBalanceInUSDCents").unwrap_or(0);
                        let recharge_by =
                            read_i64_field(&update_by.data, "autoAiRechargeByBalanceInUSD")
                                .or_else(|| read_i64_field(row, "autoAiRechargeByBalanceInUSD"))
                                .unwrap_or(0);
                        let threshold = read_i64_field(
                            &update_by.data,
                            "autoRechargeAiWhenCurrentBalanceFallsInUSD",
                        )
                        .or_else(|| {
                            read_i64_field(row, "autoRechargeAiWhenCurrentBalanceFallsInUSD")
                        })
                        .unwrap_or(0);

                        if let Some(added) = recharge_if_balance_is_low(
                            provider.as_ref(),
                            self.cache.as_ref(),
                            project_id,
                            customer_id,
                            current,
                            recharge_by,
                            threshold,
                            "AI Balance Auto-Recharge",
                            AI_AUTO_RECHARGE_FAILED_PREFIX,
                            true,
                        )
                        .await
                        .map_err(|err| DbError::BadData(err.to_string()))?
                        {
                            let new_balance = current
                                .saturating_add(added)
                                .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                            let mut set_data = Map::new();
                            set_data.insert(
                                "aiCurrentBalanceInUSDCents".to_string(),
                                json!(new_balance),
                            );
                            set_data.insert(
                                "lowAiBalanceNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "failedAiBalanceChargeNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            set_data.insert(
                                "notEnabledAiNotificationSentToOwners".to_string(),
                                Value::Bool(false),
                            );
                            let mut q = Map::new();
                            q.insert("_id".to_string(), Value::String(project_id.to_string()));
                            let mut root_props = InteractionProps::root();
                            root_props.ignore_hooks = true;
                            let mut update = UpdateBy::new(q, set_data, root_props);
                            update.limit = 1;
                            ctx.service.update_by(ctx.table, update).await?;
                        }
                    }
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }
}

/// `TableView`'s hooks (Node's `TableViewService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TableViewHooks;

/// The columns a person's read of views had added, to be taken off the
/// views again (Node's `FindVisibilityCarryForward`).
#[derive(Debug, Clone, Copy)]
struct AddedToSelect {
    created_by_user_id: bool,
    facets: bool,
}

/// The person `props` reads views as, unless OneUptime itself, a master
/// admin or a caller who is no person reads them: all of them.
fn reading_person(props: &InteractionProps) -> Option<&str> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    props.user_id.as_deref()
}

/// Selects `column` unless `select` selects it already, saying whether it
/// had to (a column selected `false` or `null` is not read).
fn add_to_select(select: &mut Map<String, Value>, column: &str) -> bool {
    if select
        .get(column)
        .is_some_and(|value| value != &Value::Bool(false) && !value.is_null())
    {
        return false;
    }
    select.insert(column.to_string(), Value::Bool(true));
    true
}

/// Whether `view` is shared with its project: its facets say so, and say
/// it with `true` (`isTableViewSharedWithProject`).
fn is_shared_with_project(view: &PgRow) -> bool {
    view.get("facets")
        .and_then(Value::as_object)
        .and_then(|facets| facets.get(SHARED_WITH_PROJECT))
        == Some(&Value::Bool(true))
}

/// Whether `person` made `view`.
fn is_made_by(view: &PgRow, person: &str) -> bool {
    view.get("createdByUserId")
        .and_then(ou_db_pg::relation_id::read)
        .is_some_and(|maker| maker.eq_ignore_ascii_case(person))
}

/// Whether `props` may share views with the project, and change or delete
/// those shared with it: OneUptime itself, a master admin, or whoever holds
/// Project Owner, Project Admin or `action` in the project
/// (`canManageSharedViews`).
fn may_manage_shared_views(props: &InteractionProps, action: &str) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    props.normalized_tenant_id().is_some_and(|project| {
        crate::holds_any_of(props, &project, &["ProjectOwner", "ProjectAdmin", action])
    })
}

/// Whether a caller may change or delete `view`: a view shared with the
/// project if they may manage those, any other if they made it.
fn may_write_view(view: &PgRow, person: Option<&str>, may_manage_shared: bool) -> bool {
    if is_shared_with_project(view) {
        return may_manage_shared;
    }
    person.is_some_and(|person| is_made_by(view, person))
}

/// What a check of the views a write would touch reads of them.
fn view_owner_select() -> Map<String, Value> {
    ["_id", "createdByUserId", "facets"]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

#[async_trait]
impl ModelHooks for TableViewHooks {
    /// A person's read of views also reads who made each and its facets,
    /// which say whether it is shared (`TableViewService.onBeforeFind`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if reading_person(&find_by.props).is_none() {
            return Ok(OnFind::new(find_by));
        }
        let Some(select) = find_by.select.as_mut() else {
            return Ok(OnFind::new(find_by));
        };
        let added = AddedToSelect {
            created_by_user_id: add_to_select(select, "createdByUserId"),
            facets: add_to_select(select, "facets"),
        };
        Ok(OnFind::with_carry_forward(
            find_by,
            CarryForward::new(added),
        ))
    }

    /// A person is handed the views shared with the project and their own,
    /// without the columns their read did not ask for
    /// (`TableViewService.onFindSuccess`).
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let Some(person) = reading_person(&on_find.find_by.props) else {
            return Ok(rows);
        };
        let added = on_find.carry_forward.get::<AddedToSelect>().copied();
        Ok(rows
            .into_iter()
            .filter(|view| is_shared_with_project(view) || is_made_by(view, person))
            .map(|mut view| {
                if let Some(added) = added {
                    if added.created_by_user_id {
                        view.remove("createdByUserId");
                    }
                    if added.facets {
                        view.remove("facets");
                    }
                }
                view
            })
            .collect())
    }

    /// A view is created shared with the project only by whoever may manage
    /// the project's shared views (`TableViewService.onBeforeCreate`).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_shared_with_project(&create_by.data)
            && !may_manage_shared_views(&create_by.props, "CreateTableView")
        {
            return Err(DbError::NotAuthorized(
                VIEW_SHARE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    /// A person shares a view, or changes one shared with the project, only
    /// if they may manage those; any other view only if they made it. The
    /// update is held to the views checked (`TableViewService.onBeforeUpdate`).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root || update_by.props.is_master_admin {
            return Ok(OnUpdate::new(update_by));
        }
        let may_manage_shared = may_manage_shared_views(&update_by.props, "EditTableView");
        if is_shared_with_project(&update_by.data) && !may_manage_shared {
            return Err(DbError::NotAuthorized(
                VIEW_SHARE_REFUSED_MESSAGE.to_string(),
            ));
        }
        let views = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &view_owner_select())
            .await?;
        let person = update_by.props.user_id.as_deref();
        if !views
            .iter()
            .all(|view| may_write_view(view, person, may_manage_shared))
        {
            return Err(DbError::NotAuthorized(
                VIEW_EDIT_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A person deletes a view shared with the project only if they may
    /// manage those, any other only if they made it. The delete is held to
    /// the views checked (`TableViewService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root || delete_by.props.is_master_admin {
            return Ok(OnDelete::new(delete_by));
        }
        let may_manage_shared = may_manage_shared_views(&delete_by.props, "DeleteTableView");
        let views = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &view_owner_select())
            .await?;
        let person = delete_by.props.user_id.as_deref();
        if !views
            .iter()
            .all(|view| may_write_view(view, person, may_manage_shared))
        {
            return Err(DbError::NotAuthorized(
                VIEW_DELETE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}
