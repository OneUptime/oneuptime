//! ProjectHooks, SSO validation, and billing snapshots.

use super::*;

/// `Project`'s hooks (Node's `ProjectService`).
#[derive(Clone, Default)]
pub struct ProjectHooks {
    pub(super) billing_enabled: bool,
    pub(super) billing_settings: BillingSettings,
    pub(super) subscription_plans: SubscriptionPlans,
    pub(super) billing_provider: Option<Arc<dyn BillingProvider>>,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    pub(super) pool: Option<PgPool>,
    pub(super) saas_analytics: Arc<SaasAnalytics>,
    pub(super) permissions: PermissionRefreshRelay,
    pub(super) access_changes: AccessChangeRelay,
    pub(super) operator_slack: OperatorSlackWebhooks,
}

impl std::fmt::Debug for ProjectHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectHooks")
            .field("billing_enabled", &self.billing_enabled)
            .field("billing_settings", &self.billing_settings)
            .field("plans_count", &self.subscription_plans.plans().len())
            .field("has_billing_provider", &self.billing_provider.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("operator_slack", &self.operator_slack)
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
        Self::with_billing_config(ProjectBillingConfig {
            billing_enabled,
            billing_settings: BillingSettings {
                enabled: billing_enabled,
                ..BillingSettings::default()
            },
            subscription_plans: SubscriptionPlans::default(),
            billing_provider,
            cache,
            pool: None,
            saas_analytics: Arc::new(SaasAnalytics::default()),
            operator_slack: OperatorSlackWebhooks::default(),
        })
    }

    /// Builds `ProjectHooks` from a full [`ProjectBillingConfig`] (plans, settings,
    /// payment provider, and cache) for SaaS project billing lifecycle hooks.
    pub fn with_billing_config(config: ProjectBillingConfig) -> Self {
        Self {
            billing_enabled: config.billing_enabled,
            billing_settings: config.billing_settings,
            subscription_plans: config.subscription_plans,
            billing_provider: config.billing_provider,
            cache: config.cache,
            pool: config.pool,
            saas_analytics: config.saas_analytics,
            permissions: PermissionRefreshRelay::new(),
            access_changes: AccessChangeRelay::new(),
            operator_slack: config.operator_slack,
        }
    }

    /// Wires operator Slack webhooks (`NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT`,
    /// `NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT`, #14691).
    pub fn with_operator_slack(mut self, operator_slack: OperatorSlackWebhooks) -> Self {
        self.operator_slack = operator_slack;
        self
    }

    /// Attaches a `PermissionRefreshRelay` so new project creators immediately see
    /// their `Owners` team permissions in cached snapshots.
    pub fn with_permissions(mut self, permissions: PermissionRefreshRelay) -> Self {
        self.permissions = permissions;
        self
    }

    /// Attaches an `AccessChangeRelay` so `requireSsoForLogin`,
    /// `requireSsoWithSsoProviderId`, and `isBlocked` updates invalidate cached
    /// project standing immediately across replicas.
    pub fn with_access_changes(mut self, access_changes: AccessChangeRelay) -> Self {
        self.access_changes = access_changes;
        self
    }

    pub(super) async fn announce_deleted_projects(&self, deleted_ids: &[Uuid]) {
        for id in deleted_ids {
            let project_id = id.to_string();
            self.access_changes
                .announce(AccessChange::ProjectBlockChanged {
                    project_id: project_id.clone(),
                })
                .await;
            self.access_changes
                .announce(AccessChange::PermissionsChanged {
                    user_id: None,
                    project_id: Some(project_id),
                })
                .await;
        }
    }

    pub(super) async fn cancel_deleted_project_subscriptions(
        &self,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) {
        let Some(DeletedProjectBillingCarry {
            snapshots,
            deletion_reason,
        }) = on_delete.carry_forward.take::<DeletedProjectBillingCarry>()
        else {
            return;
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let notify_slack = self.operator_slack.on_deleted_project.is_some();
        let provider = self
            .billing_enabled
            .then_some(self.billing_provider.as_ref())
            .flatten();

        for snapshot in snapshots {
            if !deleted_set.contains(&snapshot.id.to_ascii_lowercase()) {
                continue;
            }
            if notify_slack {
                // Read subscription status BEFORE cancelling so Slack sees what the customer was
                // paying for (`ProjectService.sendProjectDeletedSlackNotification`, #14691).
                let mut subscription_status = snapshot.subscription_status.clone();
                if let (Some(provider), Some(sub_id)) =
                    (provider, snapshot.subscription_id.as_deref())
                {
                    match provider.get_subscription_status(sub_id).await {
                        Ok(status) => {
                            let s = status.as_str();
                            if !s.is_empty() {
                                subscription_status = Some(s.to_owned());
                            }
                        }
                        Err(err) => {
                            warn!(
                                project_id = %snapshot.id,
                                error = %err,
                                "Could not read the subscription status of deleted project for its Slack message"
                            );
                        }
                    }
                }
                self.operator_slack
                    .notify_project_deleted(&ProjectDeletedNotice {
                        project_id: Some(snapshot.id.clone()),
                        project_name: snapshot.name.clone(),
                        created_at: snapshot.created_at,
                        plan_name: snapshot.plan_name.clone(),
                        subscription_status,
                        created_by_name: snapshot.created_by_name.clone(),
                        created_by_email: snapshot.created_by_email.clone(),
                        deletion_reason: deletion_reason.clone(),
                    });
            }
            let Some(provider) = provider else {
                continue;
            };
            if let Some(sub_id) = snapshot.subscription_id.as_deref() {
                if let Err(err) = provider.cancel_subscription(sub_id).await {
                    warn!(
                        project_id = %snapshot.id,
                        subscription_id = %sub_id,
                        error = %err,
                        "failed to cancel flat-fee subscription after project deletion"
                    );
                }
            }
            if let Some(metered_sub_id) = snapshot.metered_subscription_id.as_deref() {
                if let Err(err) = provider.cancel_subscription(metered_sub_id).await {
                    warn!(
                        project_id = %snapshot.id,
                        subscription_id = %metered_sub_id,
                        error = %err,
                        "failed to cancel metered subscription after project deletion"
                    );
                }
            }
        }
    }
}

/// Static [`ServerMeteredPlan`] carrying a product's metered price for initial
/// project subscription creation (`ProjectService.onCreateSuccess`): a new
/// project has no usage yet, so `report_quantity_to_billing_provider` is a no-op.
#[derive(Debug, Clone)]
pub(super) struct InitialMeteredPlan {
    pub(super) price: MeteredPlanPrice,
}

#[async_trait]
impl ServerMeteredPlan for InitialMeteredPlan {
    fn price(&self) -> MeteredPlanPrice {
        self.price.clone()
    }

    async fn report_quantity_to_billing_provider(
        &self,
        _project_id: &str,
        _options: MeteredPlanReportOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub(super) struct DeletedProjectBillingSnapshot {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) created_at: Option<DateTime<Utc>>,
    pub(super) plan_name: Option<String>,
    pub(super) subscription_id: Option<String>,
    pub(super) metered_subscription_id: Option<String>,
    pub(super) subscription_status: Option<String>,
    pub(super) created_by_name: Option<String>,
    pub(super) created_by_email: Option<String>,
}

#[derive(Debug)]
pub(super) struct DeletedProjectBillingCarry {
    pub(super) snapshots: Vec<DeletedProjectBillingSnapshot>,
    pub(super) deletion_reason: Option<String>,
}

pub(super) fn billing_error_to_db_error(err: BillingError) -> DbError {
    match err {
        BillingError::NotEnabled => DbError::BadData(ou_billing::BILLING_NOT_ENABLED.to_string()),
        BillingError::BadData(msg) | BillingError::InvalidInput(msg) => DbError::BadData(msg),
        BillingError::PaymentRequired(msg) => DbError::PaymentRequired(msg),
        BillingError::ServiceUnavailable(msg) | BillingError::UsageWriteOutcomeUnknown(msg) => {
            DbError::ServiceUnavailable(msg)
        }
        BillingError::StripeApi { message, .. } => DbError::BadData(message),
        other => DbError::Database(other.to_string()),
    }
}

pub(super) fn read_text_field(row: &PgRow, key: &str) -> Option<String> {
    let val = row.get(key)?;
    let raw = val
        .as_str()
        .or_else(|| val.as_object().and_then(|obj| obj.get("value")?.as_str()))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Returns the lowercase UUIDs of every enabled SSO provider (`ProjectSSO`,
/// `ProjectOIDC`, `GlobalSSO`, `GlobalOIDC`) that can sign people in to
/// `project_id` (or to a brand-new project when `project_id` is `None`).
pub(super) async fn reaching_sso_provider_ids(
    service: &ou_db_pg::PgService,
    project_id: Option<&str>,
) -> Result<HashSet<String>, DbError> {
    let mut ids: HashSet<String> = HashSet::new();
    let id_select: Map<String, Value> = [("_id".to_string(), Value::Bool(true))]
        .into_iter()
        .collect();
    let root = InteractionProps::root_no_hooks();

    if let Some(pid) = project_id {
        for table_name in ["ProjectSSO", "ProjectOIDC"] {
            if let Some(table) = find_table(table_name) {
                let mut query = Map::new();
                query.insert("projectId".to_string(), Value::String(pid.to_string()));
                query.insert("isEnabled".to_string(), Value::Bool(true));
                let rows = service
                    .find_by(table, query, Some(&id_select), None, 0, 1_000, &root, false)
                    .await?
                    .rows;
                for row in rows {
                    if let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
                        ids.insert(id.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    let global_select: Map<String, Value> = [
        ("_id".to_string(), Value::Bool(true)),
        ("restrictToAttachedProjects".to_string(), Value::Bool(true)),
    ]
    .into_iter()
    .collect();

    for (global_table_name, link_table_name, link_col) in [
        ("GlobalSSO", "GlobalSSOProject", "globalSsoId"),
        ("GlobalOIDC", "GlobalOIDCProject", "globalOidcId"),
    ] {
        let Some(global_table) = find_table(global_table_name) else {
            continue;
        };
        let mut query = Map::new();
        query.insert("isEnabled".to_string(), Value::Bool(true));
        let rows = service
            .find_by(
                global_table,
                query,
                Some(&global_select),
                None,
                0,
                1_000,
                &root,
                false,
            )
            .await?
            .rows;
        let mut restricted: HashSet<String> = HashSet::new();
        for row in rows {
            let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let is_restricted = row
                .get("restrictToAttachedProjects")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if is_restricted {
                restricted.insert(id.to_ascii_lowercase());
            } else {
                ids.insert(id.to_ascii_lowercase());
            }
        }

        if !restricted.is_empty() {
            if let (Some(pid), Some(link_table)) = (project_id, find_table(link_table_name)) {
                let mut lq = Map::new();
                lq.insert("projectId".to_string(), Value::String(pid.to_string()));
                lq.insert("isEnabled".to_string(), Value::Bool(true));
                let link_select: Map<String, Value> = [(link_col.to_string(), Value::Bool(true))]
                    .into_iter()
                    .collect();
                let links = service
                    .find_by(
                        link_table,
                        lq,
                        Some(&link_select),
                        None,
                        0,
                        1_000,
                        &root,
                        false,
                    )
                    .await?
                    .rows;
                for link in links {
                    if let Some(gid) = link.get(link_col).and_then(ou_db_pg::relation_id::read) {
                        let key = gid.to_ascii_lowercase();
                        if restricted.contains(&key) {
                            ids.insert(key);
                        }
                    }
                }
            }
        }
    }

    Ok(ids)
}

/// Validates that requiring SSO (or pinning a required provider) will not lock
/// everyone out of the project (`SsoRequirementChanges.ts`).
pub(super) async fn assert_project_sso_requirement_valid(
    service: &ou_db_pg::PgService,
    project_id: Option<&str>,
    require_sso: bool,
    required_provider_id: Option<&str>,
) -> Result<(), DbError> {
    if !require_sso {
        return Ok(());
    }
    let reaching = reaching_sso_provider_ids(service, project_id).await?;
    if let Some(req_id) = required_provider_id {
        if !reaching.contains(&req_id.to_ascii_lowercase()) {
            return Err(DbError::BadData(
                REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE.to_string(),
            ));
        }
    } else if reaching.is_empty() {
        return Err(DbError::BadData(
            NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

pub(super) fn read_i64_field(row: &PgRow, key: &str) -> Option<i64> {
    row.get(key).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_f64().map(|f| f.round() as i64))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
}

#[async_trait]
impl ModelHooks for ProjectHooks {
    /// Refuses creating a project with `requireSsoForLogin: true` when no enabled
    /// unrestricted global SSO provider can sign people in to it
    /// (`ProjectService.onBeforeCreate` -> `SsoRequirementChanges.beforeProjectCreate`).
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;

        // Validate project settings and normalize fields before create (`ProjectService.onBeforeCreate`).
        crate::project_defaults::validate_project_settings(
            &mut create_by.data,
            billing_enabled,
            true,
        )?;
        crate::project_defaults::apply_call_voice_rules(
            ctx.service,
            &mut create_by.data,
            &create_by.props,
            billing_enabled,
        )
        .await?;
        crate::project_defaults::assert_project_telemetry_retention_within_limit(
            ctx.service,
            ctx.table,
            &create_by.data,
            None,
            create_by.props.is_root,
        )
        .await?;

        // Match ProjectService.onBeforeCreate (#6803): a new project never had the
        // checklist before this one, so it starts with `{ "startedWithOutcomes": true }`
        // and no caller-provided `goals`.
        if !create_by.props.is_root {
            create_by.data.insert(
                "welcomeChecklistState".to_string(),
                json!({ "startedWithOutcomes": true }),
            );
            create_by.data.remove("goals");
        } else if create_by
            .data
            .get("welcomeChecklistState")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "welcomeChecklistState".to_string(),
                json!({ "startedWithOutcomes": true }),
            );
        }

        // Refuse missing name, check creator existence & disableUserProjectCreation,
        // refuse duplicate project name for the same creator, and copy creator contact
        // & UTM attribution fields onto the new project.
        crate::project_defaults::apply_creator_checks_and_contact(
            ctx.service,
            ctx.table,
            &mut create_by.data,
            &create_by.props,
        )
        .await?;

        if self.billing_enabled && !create_by.props.is_root && !create_by.props.ignore_hooks {
            let plan_id =
                read_text_field(&create_by.data, "paymentProviderPlanId").ok_or_else(|| {
                    DbError::BadData("Plan required to create the project.".to_string())
                })?;
            let plan = self
                .subscription_plans
                .by_id(&plan_id)
                .ok_or_else(|| DbError::BadData("Invalid plan.".to_string()))?;
            if let Some(plan_type) = PlanType::parse(plan.name()) {
                create_by.props.current_plan = Some(plan_type);
                create_by.data.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
            }
            create_by.props.is_subscription_unpaid = false;

            if let (Some(promo_code), Some(provider)) = (
                read_text_field(&create_by.data, "paymentProviderPromoCode"),
                self.billing_provider.as_ref(),
            ) {
                let valid = provider
                    .is_promo_code_valid(&promo_code)
                    .await
                    .map_err(billing_error_to_db_error)?;
                if !valid {
                    return Err(DbError::BadData("Invalid promo code.".to_string()));
                }
            }
        }
        if !create_by.props.is_root && !create_by.props.ignore_hooks {
            let require_sso = create_by
                .data
                .get("requireSsoForLogin")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let required_provider = create_by
                .data
                .get("requireSsoWithSsoProviderId")
                .and_then(ou_db_pg::relation_id::read);
            if require_sso || required_provider.is_some() {
                assert_project_sso_requirement_valid(
                    ctx.service,
                    None,
                    require_sso,
                    required_provider.as_deref(),
                )
                .await?;
            }
        }

        // Apply new-project defaults (INC-/IE-/ALT-/AE-/SM-/CASE- prefixes, 8 AI switches ON,
        // enableSecurityRiskCases = true, securityTrustPrivateAddresses = false,
        // requireUniqueNames = true).
        crate::project_defaults::apply_new_project_defaults(&mut create_by.data);

        Ok(OnCreate::new(create_by))
    }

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
        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;

        // Validate and normalize project settings on update (`ProjectService.onBeforeUpdate`).
        crate::project_defaults::validate_project_settings(
            &mut update_by.data,
            billing_enabled,
            false,
        )?;
        crate::project_defaults::apply_call_voice_rules(
            ctx.service,
            &mut update_by.data,
            &update_by.props,
            billing_enabled,
        )
        .await?;

        // Three "can turn on" safety checks (public note approval, required on-call policy,
        // required incoming request secret), plus project-owned postmortem status, next-number
        // counter, AI hold priority, and telemetry retention maximum checks.
        crate::project_defaults::assert_public_note_approval_can_turn_on(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::assert_require_on_call_policy_can_turn_on(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::assert_incoming_request_secret_can_turn_on(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::assert_kept_postmortem_statuses_are_the_projects(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        let patch_snapshot = update_by.data.clone();
        let is_root = update_by.props.is_root;
        crate::project_defaults::assert_project_telemetry_retention_within_limit(
            ctx.service,
            ctx.table,
            &patch_snapshot,
            Some(&mut update_by),
            is_root,
        )
        .await?;
        crate::project_defaults::check_numbers_start_above_highest(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::check_security_case_ai_hold_priority(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;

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

        if !update_by.props.is_root && !update_by.props.ignore_hooks {
            validate_sso_requirement_on_update(ctx, &mut update_by).await?;
        }

        self.maybe_auto_recharge_balances(ctx, &mut update_by)
            .await?;

        Ok(OnUpdate::new(update_by))
    }

    /// Announces `SignInRulesChanged` / `ProjectBlockChanged` so cached project
    /// standing (`PgAuthResolver`) immediately reflects `requireSsoForLogin`,
    /// `requireSsoWithSsoProviderId`, and `isBlocked` updates. A project's
    /// ingestion budgets, or whether it publishes its usage as metrics, apply at
    /// once to this server's ingest, and within a minute on every other's
    /// (`clearProjectCache`, `forgetProject`).
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let budgets_changed = ou_telemetry::PROJECT_BUDGET_COLUMNS
            .iter()
            .any(|column| data.contains_key(*column));
        let usage_metrics_changed = data.contains_key("publishTelemetryUsageMetrics");
        for id in updated_ids {
            let project_id = id.to_string();
            if budgets_changed {
                ou_telemetry::forget_project_budgets(&project_id);
            } else if usage_metrics_changed {
                ou_telemetry::forget_project_attribution(&project_id);
            }
        }

        let sign_in_changed = on_update.update_by.data.contains_key("requireSsoForLogin")
            || on_update
                .update_by
                .data
                .contains_key("requireSsoWithSsoProviderId");
        let block_changed = on_update.update_by.data.contains_key("isBlocked");

        if sign_in_changed || block_changed {
            for id in updated_ids {
                let project_id = id.to_string();
                if sign_in_changed {
                    self.access_changes
                        .announce(AccessChange::SignInRulesChanged {
                            project_id: Some(project_id.clone()),
                        })
                        .await;
                }
                if block_changed {
                    self.access_changes
                        .announce(AccessChange::ProjectBlockChanged { project_id })
                        .await;
                }
            }
        }
        Ok(())
    }

    /// Creates the Stripe customer & flat-fee/metered subscriptions when billing is
    /// enabled (`ProjectService.onCreateSuccess`), then seeds default project lookup
    /// rows (`MonitorStatus`, `IncidentState`, `IncidentSeverity`, `AlertState`,
    /// `AlertSeverity`, `ScheduledMaintenanceState`, `IncidentPostmortemStatus`,
    /// `IncidentRole`, `SecurityCasePriority`, `SecurityCaseStatus`), default
    /// `Team` / `TeamPermission` / creator `TeamMember` rows, and default
    /// `UserNotificationSetting` rows (`#14336`).
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = created.get("_id").and_then(ou_db_pg::relation_id::read);
        let creator_id = created
            .get("createdByUserId")
            .and_then(ou_db_pg::relation_id::read);

        if self.billing_enabled {
            let billing_marketplace = read_text_field(&created, "billingMarketplace");
            let plan_id = read_text_field(&created, "paymentProviderPlanId");
            let plan = plan_id
                .as_deref()
                .and_then(|id| self.subscription_plans.by_id(id));

            if let (None, Some(project_id_str), Some(provider), Some(plan_id_str), Some(plan)) = (
                billing_marketplace.as_deref(),
                project_id.as_deref(),
                self.billing_provider.as_ref(),
                plan_id.as_deref(),
                plan,
            ) {
                let mut owner_email = read_text_field(&created, "createdOwnerEmail");
                let mut owner_name = read_text_field(&created, "createdOwnerName");
                let owner_user_id =
                    creator_id
                        .as_deref()
                        .or(on_create.create_by.props.user_id.as_deref());

                if let (true, Some(uid), Some(user_table)) = (
                    owner_email.is_none() || owner_name.is_none(),
                    owner_user_id,
                    find_table("User"),
                ) {
                    if let Ok(user_uuid) = Uuid::parse_str(uid) {
                        let mut uselect = Map::new();
                        uselect.insert("email".to_string(), Value::Bool(true));
                        uselect.insert("name".to_string(), Value::Bool(true));
                        if let Some(user_row) = ctx
                            .service
                            .find_one_by_id(
                                user_table,
                                user_uuid,
                                Some(&uselect),
                                &InteractionProps::root_no_hooks(),
                            )
                            .await?
                        {
                            if owner_email.is_none() {
                                owner_email = read_text_field(&user_row, "email");
                            }
                            if owner_name.is_none() {
                                owner_name = read_text_field(&user_row, "name");
                            }
                        }
                    }
                }

                let project_name = read_text_field(&created, "name").unwrap_or_default();
                let customer_id = provider
                    .create_customer(NewCustomer {
                        name: &project_name,
                        id: project_id_str,
                        email: owner_email.as_deref().unwrap_or_default(),
                    })
                    .await
                    .map_err(billing_error_to_db_error)?;

                let mut customer_update = Map::new();
                customer_update.insert(
                    "paymentProviderCustomerId".to_string(),
                    Value::String(customer_id.clone()),
                );
                customer_update.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
                if let Some(ref email) = owner_email {
                    customer_update.insert(
                        "createdOwnerEmail".to_string(),
                        Value::String(email.clone()),
                    );
                }
                if let Some(ref name) = owner_name {
                    customer_update
                        .insert("createdOwnerName".to_string(), Value::String(name.clone()));
                }
                let mut q1 = Map::new();
                q1.insert("_id".to_string(), Value::String(project_id_str.to_string()));
                let mut u1 = UpdateBy::new(q1, customer_update, InteractionProps::root_no_hooks());
                u1.limit = 1;
                ctx.service.update_by(ctx.table, u1).await?;

                let billing_service =
                    BillingService::new(self.billing_settings.clone(), Some(Arc::clone(provider)));
                let metered_plans: Vec<Arc<dyn ServerMeteredPlan>> = ProductType::ALL
                    .into_iter()
                    .map(|pt| {
                        Arc::new(InitialMeteredPlan {
                            price: billing_service.metered_plan(pt),
                        }) as Arc<dyn ServerMeteredPlan>
                    })
                    .collect();

                let promo_code = read_text_field(&created, "paymentProviderPromoCode");
                let is_yearly = plan.yearly_plan_id() == Some(plan_id_str);
                let subscription = provider
                    .subscribe_to_plan(SubscribeToPlan {
                        project_id: project_id_str,
                        customer_id: &customer_id,
                        server_metered_plans: &metered_plans,
                        plan,
                        quantity: 1,
                        is_yearly,
                        trial: Trial::PlansTrial,
                        default_payment_method_id: None,
                        promo_code: promo_code.as_deref(),
                    })
                    .await
                    .map_err(billing_error_to_db_error)?;

                let trial_ends_at_value = subscription
                    .trial_ends_at
                    .map(|dt| Value::String(dt.to_rfc3339()))
                    .unwrap_or(Value::Null);

                let mut sub_update = Map::new();
                sub_update.insert(
                    "paymentProviderCustomerId".to_string(),
                    Value::String(customer_id.clone()),
                );
                sub_update.insert(
                    "paymentProviderSubscriptionId".to_string(),
                    Value::String(subscription.subscription_id.clone()),
                );
                sub_update.insert(
                    "paymentProviderMeteredSubscriptionId".to_string(),
                    Value::String(subscription.metered_subscription_id.clone()),
                );
                sub_update.insert("paymentProviderSubscriptionSeats".to_string(), json!(1));
                sub_update.insert("trialEndsAt".to_string(), trial_ends_at_value.clone());
                sub_update.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
                let mut q2 = Map::new();
                q2.insert("_id".to_string(), Value::String(project_id_str.to_string()));
                let mut u2 = UpdateBy::new(q2, sub_update, InteractionProps::root_no_hooks());
                u2.limit = 1;
                ctx.service.update_by(ctx.table, u2).await?;

                created.insert(
                    "paymentProviderCustomerId".to_string(),
                    Value::String(customer_id),
                );
                created.insert(
                    "paymentProviderSubscriptionId".to_string(),
                    Value::String(subscription.subscription_id),
                );
                created.insert(
                    "paymentProviderMeteredSubscriptionId".to_string(),
                    Value::String(subscription.metered_subscription_id),
                );
                created.insert("paymentProviderSubscriptionSeats".to_string(), json!(1));
                created.insert("trialEndsAt".to_string(), trial_ends_at_value);
                created.insert(
                    "planName".to_string(),
                    Value::String(plan.name().to_string()),
                );
                if let Some(email) = owner_email.clone() {
                    created.insert("createdOwnerEmail".to_string(), Value::String(email));
                }
                if let Some(name) = owner_name {
                    created.insert("createdOwnerName".to_string(), Value::String(name));
                }

                if let Some(email) = owner_email.as_deref() {
                    let created_at = read_text_field(&created, "createdAt")
                        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(Utc::now);
                    let attribution = AttributionRow::from_pg_row(&created);
                    self.saas_analytics.on_subscription_started(
                        self.pool.as_ref().or(ctx.service.primary_pool()),
                        SubscriptionStartedInput {
                            project_id: project_id_str,
                            owner_email: email,
                            plan,
                            plan_id: plan_id_str,
                            seats: 1,
                            trial_ends_at: subscription.trial_ends_at,
                            created_at,
                            attribution: &attribution,
                        },
                    );
                }
            }
        }

        if let Some(ref project_id) = project_id {
            let reseller_id = created
                .get("resellerId")
                .and_then(ou_db_pg::relation_id::read);
            crate::project_defaults::seed_project_defaults_with_reseller(
                ctx.service,
                project_id,
                creator_id.as_deref(),
                reseller_id.as_deref(),
                &self.permissions,
            )
            .await?;

            // Copy server-configured default incident, alert, and telemetry retention
            // from GlobalConfig onto the new project (`ProjectService.applyServerRetentionDefaults`).
            let retention_applied = crate::project_defaults::apply_server_retention_defaults(
                ctx.service,
                ctx.table,
                project_id,
            )
            .await;
            for (k, v) in retention_applied {
                created.insert(k, v);
            }
        }
        if let (Some(ref project_id), Some(ref creator_id)) = (&project_id, &creator_id) {
            if let Err(err) =
                seed_default_notification_settings_via_service(ctx.service, project_id, creator_id)
                    .await
            {
                warn!(
                    project_id = %project_id,
                    user_id = %creator_id,
                    error = %err,
                    "failed to seed default notification settings on project creation"
                );
            }
        }
        if let (Some(project_id_str), Some(owner_email)) = (
            project_id.as_deref(),
            read_text_field(&created, "createdOwnerEmail"),
        ) {
            let plan_name = read_text_field(&created, "planName").unwrap_or_default();
            let attribution = AttributionRow::from_pg_row(&created);
            self.saas_analytics.on_project_created(
                project_id_str,
                &owner_email,
                &plan_name,
                &attribution,
            );
        }
        if self.operator_slack.on_created_project.is_some() {
            let mut owner_name = read_text_field(&created, "createdOwnerName");
            let mut owner_email = read_text_field(&created, "createdOwnerEmail");
            let owner_user_id =
                creator_id
                    .as_deref()
                    .or(on_create.create_by.props.user_id.as_deref());
            if let (true, Some(uid), Some(user_table)) = (
                owner_name.is_none() || owner_email.is_none(),
                owner_user_id,
                find_table("User"),
            ) {
                if let Ok(user_uuid) = Uuid::parse_str(uid) {
                    let mut uselect = Map::new();
                    uselect.insert("email".to_string(), Value::Bool(true));
                    uselect.insert("name".to_string(), Value::Bool(true));
                    if let Ok(Some(user_row)) = ctx
                        .service
                        .find_one_by_id(
                            user_table,
                            user_uuid,
                            Some(&uselect),
                            &InteractionProps::root_no_hooks(),
                        )
                        .await
                    {
                        if owner_name.is_none() {
                            owner_name = read_text_field(&user_row, "name");
                        }
                        if owner_email.is_none() {
                            owner_email = read_text_field(&user_row, "email");
                        }
                    }
                }
            }
            self.operator_slack
                .notify_project_created(&ProjectCreatedNotice {
                    project_id: project_id.clone(),
                    project_name: read_text_field(&created, "name"),
                    created_owner_name: owner_name,
                    created_owner_email: owner_email,
                    plan_name: read_text_field(&created, "planName"),
                    subscription_status: read_text_field(
                        &created,
                        "paymentProviderSubscriptionStatus",
                    ),
                    is_billing_enabled: self.billing_enabled,
                });
        }
        Ok(created)
    }

    /// Snapshots subscription IDs and project metadata on projects about to be deleted so
    /// [`Self::on_delete_success`] can notify Slack and cancel their Stripe subscriptions
    /// (`ProjectService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let needs_billing = self.billing_enabled && self.billing_provider.is_some();
        let needs_slack = self.operator_slack.on_deleted_project.is_some();
        if !needs_billing && !needs_slack {
            return Ok(OnDelete::new(delete_by));
        }
        let select: Map<String, Value> = [
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("createdAt".to_string(), Value::Bool(true)),
            ("planName".to_string(), Value::Bool(true)),
            (
                "paymentProviderSubscriptionId".to_string(),
                Value::Bool(true),
            ),
            (
                "paymentProviderMeteredSubscriptionId".to_string(),
                Value::Bool(true),
            ),
            (
                "paymentProviderSubscriptionStatus".to_string(),
                Value::Bool(true),
            ),
            ("createdByUserId".to_string(), Value::Bool(true)),
            ("createdOwnerName".to_string(), Value::Bool(true)),
            ("createdOwnerEmail".to_string(), Value::Bool(true)),
        ]
        .into_iter()
        .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let deletion_reason: Option<String> = delete_by
            .misc_data_props
            .get("deletionReason")
            .and_then(Value::as_str)
            .map(|s| {
                s.replace('\0', "")
                    .trim()
                    .chars()
                    .take(5_000)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        let user_table = find_table("User");
        let mut snapshots = Vec::new();
        for row in rows {
            let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let subscription_id = read_text_field(&row, "paymentProviderSubscriptionId");
            let metered_subscription_id =
                read_text_field(&row, "paymentProviderMeteredSubscriptionId");
            if !needs_slack && subscription_id.is_none() && metered_subscription_id.is_none() {
                continue;
            }
            let created_at = row
                .get("createdAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            let mut created_by_name = read_text_field(&row, "createdOwnerName");
            let mut created_by_email = read_text_field(&row, "createdOwnerEmail");
            if needs_slack {
                if let (Some(uid), Some(user_table)) = (
                    row.get("createdByUserId")
                        .and_then(ou_db_pg::relation_id::read),
                    user_table,
                ) {
                    if let Ok(user_uuid) = Uuid::parse_str(&uid) {
                        let mut uselect = Map::new();
                        uselect.insert("name".to_string(), Value::Bool(true));
                        uselect.insert("email".to_string(), Value::Bool(true));
                        if let Ok(Some(user_row)) = ctx
                            .service
                            .find_one_by_id(
                                user_table,
                                user_uuid,
                                Some(&uselect),
                                &InteractionProps::root_no_hooks(),
                            )
                            .await
                        {
                            if let Some(name) = read_text_field(&user_row, "name") {
                                created_by_name = Some(name);
                            }
                            if let Some(email) = read_text_field(&user_row, "email") {
                                created_by_email = Some(email);
                            }
                        }
                    }
                }
            }
            snapshots.push(DeletedProjectBillingSnapshot {
                id,
                name: read_text_field(&row, "name"),
                created_at,
                plan_name: read_text_field(&row, "planName"),
                subscription_id,
                metered_subscription_id,
                subscription_status: read_text_field(&row, "paymentProviderSubscriptionStatus"),
                created_by_name,
                created_by_email,
            });
        }
        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(DeletedProjectBillingCarry {
                    snapshots,
                    deletion_reason,
                }),
            ))
        }
    }

    /// Announces realtime access invalidation and cancels flat-fee and metered
    /// subscriptions for deleted projects, logging any provider errors
    /// non-fatally so project deletion never gets stuck
    /// (`ProjectService.onDeleteSuccess`).
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.announce_deleted_projects(deleted_ids).await;
        self.cancel_deleted_project_subscriptions(on_delete, deleted_ids)
            .await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.announce_deleted_projects(deleted_ids).await;
        self.cancel_deleted_project_subscriptions(on_delete, deleted_ids)
            .await;
        Ok(())
    }
}

async fn validate_sso_requirement_on_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let sets_require_sso_true =
        update_by.data.get("requireSsoForLogin") == Some(&Value::Bool(true));
    let sets_required_provider = update_by
        .data
        .get("requireSsoWithSsoProviderId")
        .and_then(ou_db_pg::relation_id::read)
        .is_some();

    if !sets_require_sso_true && !sets_required_provider {
        return Ok(());
    }

    let sso_select: Map<String, Value> = [
        ("_id".to_string(), Value::Bool(true)),
        ("requireSsoForLogin".to_string(), Value::Bool(true)),
        ("requireSsoWithSsoProviderId".to_string(), Value::Bool(true)),
    ]
    .into_iter()
    .collect();
    let projects = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &sso_select)
        .await?;

    let explicit_require_sso = update_by
        .data
        .get("requireSsoForLogin")
        .and_then(Value::as_bool);
    let has_provider_key = update_by.data.contains_key("requireSsoWithSsoProviderId");
    let explicit_provider = update_by
        .data
        .get("requireSsoWithSsoProviderId")
        .and_then(ou_db_pg::relation_id::read);

    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let effective_require_sso = explicit_require_sso.unwrap_or_else(|| {
            row.get("requireSsoForLogin")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        });
        let effective_provider = if has_provider_key {
            explicit_provider.clone()
        } else {
            row.get("requireSsoWithSsoProviderId")
                .and_then(ou_db_pg::relation_id::read)
        };
        assert_project_sso_requirement_valid(
            ctx.service,
            Some(&project_id),
            effective_require_sso,
            effective_provider.as_deref(),
        )
        .await?;
    }
    Ok(())
}

struct AutoRechargeColumns {
    balance_col: &'static str,
    recharge_by_col: &'static str,
    threshold_col: &'static str,
    low_flag_col: &'static str,
    failed_flag_col: &'static str,
    not_enabled_flag_col: &'static str,
    description: &'static str,
    error_prefix: &'static str,
}

const SMS_CALL_RECHARGE_COLS: AutoRechargeColumns = AutoRechargeColumns {
    balance_col: "smsOrCallCurrentBalanceInUSDCents",
    recharge_by_col: "autoRechargeSmsOrCallByBalanceInUSD",
    threshold_col: "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
    low_flag_col: "lowCallAndSMSBalanceNotificationSentToOwners",
    failed_flag_col: "failedCallAndSMSBalanceChargeNotificationSentToOwners",
    not_enabled_flag_col: "notEnabledSmsOrCallNotificationSentToOwners",
    description: "SMS & Call Balance Auto-Recharge",
    error_prefix: SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX,
};

const AI_RECHARGE_COLS: AutoRechargeColumns = AutoRechargeColumns {
    balance_col: "aiCurrentBalanceInUSDCents",
    recharge_by_col: "autoAiRechargeByBalanceInUSD",
    threshold_col: "autoRechargeAiWhenCurrentBalanceFallsInUSD",
    low_flag_col: "lowAiBalanceNotificationSentToOwners",
    failed_flag_col: "failedAiBalanceChargeNotificationSentToOwners",
    not_enabled_flag_col: "notEnabledAiNotificationSentToOwners",
    description: "AI Balance Auto-Recharge",
    error_prefix: AI_AUTO_RECHARGE_FAILED_PREFIX,
};

impl ProjectHooks {
    async fn maybe_auto_recharge_balances(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let enable_sms =
            update_by.data.get("enableAutoRechargeSmsOrCallBalance") == Some(&Value::Bool(true));
        let enable_ai =
            update_by.data.get("enableAutoRechargeAiBalance") == Some(&Value::Bool(true));
        if !self.billing_enabled || (!enable_sms && !enable_ai) {
            return Ok(());
        }
        let Some(provider) = self.billing_provider.as_ref() else {
            return Ok(());
        };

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
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        for row in &projects {
            let Some(project_id) = row.get("_id").and_then(Value::as_str) else {
                continue;
            };
            let customer_id = row.get("paymentProviderCustomerId").and_then(Value::as_str);

            if enable_sms {
                self.apply_single_auto_recharge(
                    ctx,
                    provider.as_ref(),
                    project_id,
                    customer_id,
                    row,
                    &update_by.data,
                    &SMS_CALL_RECHARGE_COLS,
                )
                .await?;
            }
            if enable_ai {
                self.apply_single_auto_recharge(
                    ctx,
                    provider.as_ref(),
                    project_id,
                    customer_id,
                    row,
                    &update_by.data,
                    &AI_RECHARGE_COLS,
                )
                .await?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_single_auto_recharge(
        &self,
        ctx: HookContext<'_>,
        provider: &dyn BillingProvider,
        project_id: &str,
        customer_id: Option<&str>,
        row: &PgRow,
        patch: &Map<String, Value>,
        cols: &AutoRechargeColumns,
    ) -> Result<(), DbError> {
        let current = read_i64_field(row, cols.balance_col).unwrap_or(0);
        let recharge_by = read_i64_field(patch, cols.recharge_by_col)
            .or_else(|| read_i64_field(row, cols.recharge_by_col))
            .unwrap_or(0);
        let threshold = read_i64_field(patch, cols.threshold_col)
            .or_else(|| read_i64_field(row, cols.threshold_col))
            .unwrap_or(0);

        let Some(added) = recharge_if_balance_is_low(
            provider,
            self.cache.as_ref(),
            project_id,
            customer_id,
            current,
            recharge_by,
            threshold,
            cols.description,
            cols.error_prefix,
            true,
        )
        .await
        .map_err(|err| DbError::BadData(err.to_string()))?
        else {
            return Ok(());
        };

        if let (Some(pool), Ok(pid)) = (ctx.service.primary_pool(), Uuid::parse_str(project_id)) {
            let sql = format!(
                r#"UPDATE "Project"
                   SET "{bal}" = LEAST(2147483647, GREATEST(-2147483648, COALESCE("{bal}", 0)::bigint + $2))::int4,
                       "{low}" = false,
                       "{failed}" = false,
                       "{not_enabled}" = false,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                bal = cols.balance_col,
                low = cols.low_flag_col,
                failed = cols.failed_flag_col,
                not_enabled = cols.not_enabled_flag_col,
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .bind(added)
                .execute(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
        } else {
            let new_balance = current
                .saturating_add(added)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
            let mut set_data = Map::new();
            set_data.insert(cols.balance_col.to_string(), json!(new_balance));
            set_data.insert(cols.low_flag_col.to_string(), Value::Bool(false));
            set_data.insert(cols.failed_flag_col.to_string(), Value::Bool(false));
            set_data.insert(cols.not_enabled_flag_col.to_string(), Value::Bool(false));
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(project_id.to_string()));
            let mut root_props = InteractionProps::root();
            root_props.ignore_hooks = true;
            let mut update = UpdateBy::new(q, set_data, root_props);
            update.limit = 1;
            ctx.service.update_by(ctx.table, update).await?;
        }
        Ok(())
    }
}
