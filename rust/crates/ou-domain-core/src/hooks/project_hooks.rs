//! ProjectHooks, SSO validation, and billing snapshots.

use super::*;
use ou_cache::generations::{dispatch_bump_message, note_change_here};
use ou_db_pg::check_text_length;

/// Which of the projects an update writes were served before it (`ProjectUpdateCarryForward`,
/// `#12697`), so [`ProjectHooks::on_update_success`] makes the probe work of each newly served
/// project due immediately.
struct ProjectsServedBefore(HashSet<Uuid>);

/// Reads a subscription status column written by an update: absent -> `None`, explicit `null` ->
/// `Some(None)` (served), string -> `Some(Some(status))`.
fn optional_status_write<'a>(data: &'a Map<String, Value>, key: &str) -> Option<Option<&'a str>> {
    match data.get(key) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.as_str())),
        Some(_) => None,
    }
}

/// `Project`'s hooks (Node's `ProjectService`).
#[derive(Clone, Default)]
pub struct ProjectHooks {
    pub(super) billing_enabled: bool,
    pub(super) billing_settings: BillingSettings,
    pub(super) subscription_plans: SubscriptionPlans,
    pub(super) billing_provider: Option<Arc<dyn BillingProvider>>,
    pub(super) balance_recharges: BalanceRechargesRelay,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    pub(super) pool: Option<PgPool>,
    pub(super) saas_analytics: Arc<SaasAnalytics>,
    pub(super) permissions: PermissionRefreshRelay,
    pub(super) access_changes: AccessChangeRelay,
    pub(super) operator_slack: OperatorSlackWebhooks,
    pub(super) enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    pub(super) hook_cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for ProjectHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectHooks")
            .field("billing_enabled", &self.billing_enabled)
            .field("billing_settings", &self.billing_settings)
            .field("plans_count", &self.subscription_plans.plans().len())
            .field("has_billing_provider", &self.billing_provider.is_some())
            .field("balance_recharges", &self.balance_recharges)
            .field("has_cache", &self.cache.is_some())
            .field("has_hook_cache", &self.hook_cache.is_some())
            .field("operator_slack", &self.operator_slack)
            .finish()
    }
}

impl ProjectHooks {
    /// Builds `ProjectHooks` wired with a payment provider and cache, on a server with no plans
    /// and nothing to tell of a project's billing.
    #[cfg(any(test, feature = "testkit"))]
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
            ..ProjectBillingConfig::default()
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
            balance_recharges: config.balance_recharges,
            cache: config.cache,
            pool: config.pool,
            saas_analytics: config.saas_analytics,
            permissions: PermissionRefreshRelay::new(),
            access_changes: AccessChangeRelay::new(),
            operator_slack: config.operator_slack,
            enterprise_features: None,
            hook_cache: None,
        }
    }

    /// Wires a shared [`HookCache`] (cache + Pub/Sub) so project deletion bumps API key and
    /// telemetry ingestion key cache generations across every replica immediately.
    pub fn with_hook_cache(mut self, hook_cache: Option<Arc<dyn HookCache>>) -> Self {
        self.hook_cache = hook_cache;
        self
    }

    /// Says which edition the server runs: a new project's sources of security events are those
    /// it has data for. A server that does not say is the Community Edition.
    pub fn with_enterprise_features(
        mut self,
        features: Option<Arc<dyn EnterpriseFeatures>>,
    ) -> Self {
        self.enterprise_features = features;
        self
    }

    /// Wires operator Slack webhooks (`NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT`,
    /// `NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT`, #14691).
    pub fn with_operator_slack(mut self, operator_slack: OperatorSlackWebhooks) -> Self {
        self.operator_slack = operator_slack;
        self
    }

    /// Snapshots which matching projects were already served before an update that may serve a
    /// project again (`ProjectService.readProjectsServedBefore`, #12697, #21224).
    async fn read_projects_served_before(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<Option<HashSet<Uuid>>, DbError> {
        let is_blocked = update_by.data.get("isBlocked").and_then(Value::as_bool);
        let flat_status =
            optional_status_write(&update_by.data, "paymentProviderSubscriptionStatus");
        let metered_status =
            optional_status_write(&update_by.data, "paymentProviderMeteredSubscriptionStatus");
        if !crate::projects_served_again::may_serve_again(is_blocked, flat_status, metered_status) {
            return Ok(None);
        }
        let Some(pool) = self.pool.as_ref().or(ctx.service.primary_pool()) else {
            return Ok(None);
        };
        let select: Map<String, Value> = [("_id".to_string(), Value::Bool(true))]
            .into_iter()
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(relation_id::read))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        Ok(crate::projects_served_again::read_served_before(pool, &ids, true).await)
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

    async fn bump_generations<I, S>(&self, namespace: &str, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        if let Some(hook_cache) = self.hook_cache.as_deref() {
            bump_cache_generations(hook_cache, namespace, keys, DEFAULT_GENERATION_TTL).await;
            return;
        }
        let unique: BTreeSet<String> = keys
            .into_iter()
            .map(|k| k.as_ref().trim().to_string())
            .filter(|k| !k.is_empty())
            .collect();
        for key in unique {
            let token = Uuid::new_v4().to_string();
            let payload = json!([namespace, key, token]).to_string();
            note_change_here(namespace);
            dispatch_bump_message(&payload);
            if let Some(cache) = self.cache.as_deref() {
                let full_key = format_cache_key(namespace, &key);
                if let Err(err) = cache.set(&full_key, token, DEFAULT_GENERATION_TTL).await {
                    warn!(
                        namespace,
                        key = %key,
                        error = %err,
                        "failed to write cache generation token on project deletion"
                    );
                }
            }
        }
    }

    async fn read_ingestion_key_ids_by_project(
        pool: &PgPool,
        project_ids: &[Uuid],
    ) -> HashMap<Uuid, Vec<String>> {
        if project_ids.is_empty() {
            return HashMap::new();
        }
        let rows: Result<Vec<(Uuid, Uuid)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "_id", "projectId" FROM "TelemetryIngestionKey"
               WHERE "projectId" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(project_ids)
        .fetch_all(pool)
        .await;
        match rows {
            Ok(rows) => {
                let mut by_project: HashMap<Uuid, Vec<String>> = HashMap::new();
                for (key_id, project_id) in rows {
                    by_project
                        .entry(project_id)
                        .or_default()
                        .push(key_id.to_string().to_ascii_lowercase());
                }
                by_project
            }
            Err(err) => {
                warn!(
                    error = %err,
                    projects = ?project_ids,
                    "failed to list telemetry ingestion keys for deleted projects"
                );
                HashMap::new()
            }
        }
    }

    pub(super) async fn announce_deleted_projects(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) {
        if deleted_ids.is_empty() {
            return;
        }
        for id in deleted_ids {
            let project_id = id.to_string();
            self.permissions
                .forget_permissions_of_everyone_in(&project_id)
                .await;
            self.access_changes
                .announce(AccessChange::ProjectBlockChanged {
                    project_id: project_id.clone(),
                })
                .await;
            self.access_changes
                .announce(AccessChange::SignInRulesChanged {
                    project_id: Some(project_id.clone()),
                })
                .await;
            self.access_changes
                .announce(AccessChange::PermissionsChanged {
                    user_id: None,
                    project_id: Some(project_id.clone()),
                })
                .await;
            ou_telemetry::forget_project_admission(&project_id);
            ou_telemetry::forget_project_budgets(&project_id);
        }
        self.bump_generations(API_KEY_CACHE_GENERATION_NAMESPACE, ["all"])
            .await;

        let mut ingestion_key_ids: Vec<String> = Vec::new();
        let mut had_snapshot = false;
        if let Some(carry) = on_delete.carry_forward.get_mut::<DeletedProjectCarry>() {
            if !carry.ingestion_key_ids_by_project.is_empty() {
                had_snapshot = true;
                for id in deleted_ids {
                    if let Some(keys) = carry.ingestion_key_ids_by_project.remove(id) {
                        ingestion_key_ids.extend(keys);
                    }
                }
            }
        }
        if !had_snapshot {
            if let Some(pool) = self.pool.as_ref().or(ctx.service.primary_pool()) {
                let fallback = Self::read_ingestion_key_ids_by_project(pool, deleted_ids).await;
                for id in deleted_ids {
                    if let Some(keys) = fallback.get(id) {
                        ingestion_key_ids.extend(keys.iter().cloned());
                    }
                }
            }
        }
        if !ingestion_key_ids.is_empty() {
            self.bump_generations(
                TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE,
                ingestion_key_ids,
            )
            .await;
        }
    }

    pub(super) async fn cancel_deleted_project_subscriptions(
        &self,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) {
        let Some(DeletedProjectCarry {
            snapshots,
            deletion_reason,
            ..
        }) = on_delete.carry_forward.take::<DeletedProjectCarry>()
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

/// The subscription that a new project was made with, for those who hear of it once the project is
/// there.
#[derive(Debug)]
struct StartedSubscription {
    trial_ends_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
pub(super) struct DeletedProjectCarry {
    pub(super) snapshots: Vec<DeletedProjectBillingSnapshot>,
    pub(super) deletion_reason: Option<String>,
    pub(super) ingestion_key_ids_by_project: HashMap<Uuid, Vec<String>>,
}

pub(super) fn billing_error_to_db_error(err: BillingError) -> DbError {
    match err {
        BillingError::NotEnabled => DbError::BadData(ou_billing::BILLING_NOT_ENABLED.to_string()),
        BillingError::BadData(msg) | BillingError::InvalidInput(msg) => DbError::BadData(msg),
        BillingError::PaymentRequired(msg) => DbError::PaymentRequired(msg),
        BillingError::ServiceUnavailable(msg)
        | BillingError::UsageWriteOutcomeUnknown(msg)
        | BillingError::PaymentOutcomeUnknown(msg) => DbError::ServiceUnavailable(msg),
        BillingError::StripeApi { message, .. }
        | BillingError::UsageWriteRefused { message, .. } => DbError::BadData(message),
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

pub(super) fn read_i64_field(row: &PgRow, key: &str) -> Option<i64> {
    row.get(key).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_f64().map(|f| f.round() as i64))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
}

#[async_trait]
impl ModelHooks for ProjectHooks {
    /// Checks the new project's settings and fills in what every project starts with
    /// (`ProjectService.onBeforeCreate`). Whether it may require single sign-on is
    /// `ou_auth::sso_hooks`' to say.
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
        crate::project_defaults::assert_audit_log_settings_change_is_licensed_on_create(
            &create_by.data,
            &create_by.props,
            billing_enabled,
            self.enterprise_features.as_deref(),
        )?;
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
            if plan.is_custom_pricing() && !create_by.props.is_master_admin {
                return Err(DbError::BadData(
                    "Custom pricing plans cannot be selected directly. Please contact sales."
                        .to_string(),
                ));
            }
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
        // Apply new-project defaults (INC-/IE-/ALT-/AE-/SM-/CASE- prefixes, 8 AI switches ON,
        // enableSecurityRiskCases = true, securityTrustPrivateAddresses = false,
        // requireUniqueNames = true).
        crate::project_defaults::apply_new_project_defaults(&mut create_by.data);

        Ok(OnCreate::new(create_by))
    }

    /// A project is made whole or not at all. Its default lookup rows (`MonitorStatus`,
    /// `IncidentState`, `IncidentSeverity`, `AlertState`, `AlertSeverity`,
    /// `ScheduledMaintenanceState`, `IncidentPostmortemStatus`, `IncidentRole`,
    /// `SecurityCasePriority`, `SecurityCaseStatus`), and its `Team` / `TeamPermission` / creator
    /// `TeamMember` rows, are written with it. When billing is enabled its Stripe customer &
    /// flat-fee/metered subscriptions are made before it, and named by it from the start. Node's
    /// `ProjectService.onCreateSuccess` made all of them once the project was there.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let CreateBy {
            data,
            props,
            writes,
            ..
        } = &mut on_create.create_by;
        let id_in = |column: &str| data.get(column).and_then(relation_id::read);
        let Some(project_id) = id_in("_id") else {
            return Ok(());
        };
        let reseller_id = id_in("resellerId");
        // Who the create is about to be stamped with.
        let creator_id = props.user_id.clone().or_else(|| id_in("createdByUserId"));
        let is_enterprise_edition = self
            .enterprise_features
            .as_ref()
            .is_some_and(|features| features.is_enterprise_edition());
        let with_project = crate::project_defaults::default_records_of_new_project(
            ctx.service,
            &project_id,
            creator_id.as_deref(),
            reseller_id.as_deref(),
            is_enterprise_edition,
        )
        .await?;
        on_create.rows.extend(with_project.rows);
        writes.extend(with_project.writes);
        // Last, so that as little as can be keeps the project from being made after it.
        if self.billing_enabled {
            // The create refuses a longer name as well, but only after this.
            if let (Some(name), false) = (read_text_field(data, "name"), props.is_root) {
                check_text_length("Project", "name", &name)?;
            }
            let started = self.provision_billing_on_create(ctx, &project_id, creator_id, data);
            if let Some(started) = started.await? {
                on_create.carry_forward = CarryForward::new(started);
            }
        }
        Ok(())
    }

    /// Checks and tidies the project's settings, and refuses a plan written directly on a
    /// server that bills its projects (`ProjectService.onBeforeUpdate`).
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
        crate::project_defaults::assert_audit_log_settings_change_is_licensed_on_update(
            ctx.service,
            ctx.table,
            &mut update_by,
            billing_enabled,
            self.enterprise_features.as_deref(),
        )
        .await?;

        // Three "can turn on" safety checks (public note approval, required on-call policy,
        // required incoming request secret), plus project-owned postmortem status and severity,
        // next-number counter, AI hold priority, and telemetry retention maximum checks.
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
        crate::project_defaults::assert_severities_let_through_are_the_projects(
            ctx.service,
            ctx.table,
            &mut update_by,
        )
        .await?;
        crate::project_defaults::assert_signal_shares_are_within_the_project(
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

        let served_before = self
            .read_projects_served_before(ctx, &mut update_by)
            .await?;
        Ok(match served_before {
            Some(served) => OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(ProjectsServedBefore(served)),
            ),
            None => OnUpdate::new(update_by),
        })
    }

    /// Keeps who lets OneUptime AI contain on its own, then recharges a low balance as Auto
    /// Recharge is turned on or saved again: only now, when the caller may write every column of
    /// the update (`ProjectService.onUpdatePermitted`), and the charge last, so nobody is charged
    /// for a save that is refused.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        crate::project_defaults::keep_who_lets_security_case_ai_contain(
            ctx.service,
            ctx.table,
            update_by,
        )
        .await?;
        self.charge_auto_recharge_turned_on(ctx, update_by).await
    }

    /// Announces `SignInRulesChanged` / `ProjectBlockChanged` so cached project
    /// standing (`PgAuthResolver`) immediately reflects `requireSsoForLogin`,
    /// `requireSsoWithSsoProviderId`, and `isBlocked` updates. A project's
    /// ingestion budgets, or whether it publishes its usage as metrics, apply at
    /// once to this server's ingest, and within a minute on every other's
    /// (`clearProjectCache`, `forgetProject`).
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        // Its owners are told once that a channel is off: from here on again (#18245).
        let is_a_channel_switched = PaidMessagingChannel::ALL
            .iter()
            .any(|channel| data.contains_key(channel.project_flag_column()));
        if let (true, Some(pool)) = (
            is_a_channel_switched,
            self.pool.as_ref().or(ctx.service.primary_pool()),
        ) {
            if let Err(error) = channels_switched(pool, updated_ids).await {
                warn!(%error, projects = ?updated_ids, "a channel that was switched on may still be kept as one whose owners know that it is off");
            }
        }
        let budgets_changed = ou_telemetry::PROJECT_BUDGET_COLUMNS
            .iter()
            .any(|column| data.contains_key(*column));
        let usage_metrics_changed = data.contains_key("publishTelemetryUsageMetrics");
        let incoming_secret_policy_changed = data.contains_key("requireIncomingRequestSecret");
        for id in updated_ids {
            let project_id = id.to_string();
            if budgets_changed {
                ou_telemetry::forget_project_budgets(&project_id);
            } else if usage_metrics_changed {
                ou_telemetry::forget_project_attribution(&project_id);
            }
            if incoming_secret_policy_changed {
                if let Some(cache) = self.cache.as_ref() {
                    let key = ou_model_hooks::defaults::incoming_request_secret_policy_cache_key(
                        &project_id,
                    );
                    if let Err(err) = cache.delete(&key).await {
                        warn!(
                            project_id = %project_id,
                            error = %err,
                            "failed to evict incoming-request-secret-policy-v3 cache on Project update"
                        );
                    }
                }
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
                    ou_telemetry::forget_project_admission(&project_id);
                    self.access_changes
                        .announce(AccessChange::ProjectBlockChanged { project_id })
                        .await;
                }
            }
        }

        // Served again - unblocked, or its subscriptions active again: make set-aside probe work
        // due now and wake each probe (`ProjectsServedAgain.resume`, #12697, #21224).
        if let (Some(ProjectsServedBefore(served_before)), Some(pool)) = (
            on_update.carry_forward.take::<ProjectsServedBefore>(),
            self.pool.as_ref().or(ctx.service.primary_pool()),
        ) {
            crate::projects_served_again::resume(
                pool,
                self.cache.as_deref(),
                updated_ids,
                Some(&served_before),
            )
            .await;
        }
        Ok(())
    }

    /// Has its creator see the project, tells of the subscription and the records it was made with
    /// ([`Self::on_create_permitted`]), seeds the server's retention, and sets the creator up to be
    /// paged (`#14336`).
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

        let started = on_create.carry_forward.take::<StartedSubscription>();
        if let (Some(started), Some(project_id)) = (started, project_id.as_deref()) {
            self.tell_of_subscription(ctx, project_id, &created, &started);
        }

        if let Some(ref project_id) = project_id {
            if let Some(ref creator_id) = creator_id {
                crate::project_defaults::refresh_creator_permissions(
                    &self.permissions,
                    project_id,
                    creator_id,
                )
                .await;
            }
            let records = std::mem::take(&mut on_create.rows);
            crate::project_defaults::announce_default_records(ctx.service, records).await;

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
        if let (Some(project_id), Some(creator_id)) = (&project_id, &creator_id) {
            crate::project_defaults::set_up_creator(ctx.service, project_id, creator_id).await;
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
            self.notify_operator_slack_on_create(
                ctx,
                &on_create.create_by.props,
                project_id,
                creator_id.as_deref(),
                &created,
            )
            .await;
        }
        Ok(created)
    }

    /// Snapshots subscription IDs, project metadata, and telemetry ingestion key IDs on projects
    /// about to be deleted so [`Self::on_delete_success`] and [`Self::on_hard_delete_success`] can
    /// invalidate cached credentials, notify Slack, and cancel Stripe subscriptions
    /// (`ProjectService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let needs_billing = self.billing_enabled && self.billing_provider.is_some();
        let needs_slack = self.operator_slack.on_deleted_project.is_some();
        let pool = self.pool.as_ref().or(ctx.service.primary_pool());
        if !needs_billing && !needs_slack && pool.is_none() {
            return Ok(OnDelete::new(delete_by));
        }
        let mut select: Map<String, Value> = [("_id".to_string(), Value::Bool(true))]
            .into_iter()
            .collect();
        if needs_billing || needs_slack {
            for col in [
                "name",
                "createdAt",
                "planName",
                "paymentProviderSubscriptionId",
                "paymentProviderMeteredSubscriptionId",
                "paymentProviderSubscriptionStatus",
                "createdByUserId",
                "createdOwnerName",
                "createdOwnerEmail",
            ] {
                select.insert(col.to_string(), Value::Bool(true));
            }
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let project_uuids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        let ingestion_key_ids_by_project = match pool {
            Some(pool) => Self::read_ingestion_key_ids_by_project(pool, &project_uuids).await,
            None => HashMap::new(),
        };
        let deletion_reason: Option<String> = delete_by
            .misc_data_props
            .get("deletionReason")
            .and_then(Value::as_str)
            .map(|s| {
                ou_wire::strip_nul(s)
                    .trim()
                    .chars()
                    .take(5_000)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        let user_table = find_table("User");
        let mut snapshots = Vec::new();
        if needs_billing || needs_slack {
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
        }
        if snapshots.is_empty() && ingestion_key_ids_by_project.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(DeletedProjectCarry {
                    snapshots,
                    deletion_reason,
                    ingestion_key_ids_by_project,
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
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.announce_deleted_projects(ctx, on_delete, deleted_ids)
            .await;
        self.cancel_deleted_project_subscriptions(on_delete, deleted_ids)
            .await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.announce_deleted_projects(ctx, on_delete, deleted_ids)
            .await;
        self.cancel_deleted_project_subscriptions(on_delete, deleted_ids)
            .await;
        Ok(())
    }
}

/// Auto Recharge of a balance as `data` turns it on, or saves it again while it is on, with its
/// amounts: the columns that say whether it is on, what it adds, and the balance it adds at.
/// `None` when `data` does neither, and for an amount too large for its column: that save is
/// refused as it is written, so nothing is charged for it.
fn auto_recharge_turned_on(
    data: &PgRow,
    [is_enabled, recharge_by, recharge_at]: [&str; 3],
) -> Option<AutoRechargeChange> {
    let amount = |column| read_i64_field(data, column).map(i32::try_from).transpose();
    let change = AutoRechargeChange {
        recharge_by_in_usd: amount(recharge_by).ok()?,
        when_balance_falls_to_in_usd: amount(recharge_at).ok()?,
    };
    (data.get(is_enabled) == Some(&Value::Bool(true))).then_some(change)
}

impl ProjectHooks {
    /// Recharges at once a balance that is below the one Auto Recharge, being turned on or saved
    /// again, recharges it at (`ProjectService.chargeAutoRechargeTurnedOn`, #11090). A charge
    /// that fails refuses the save, whose dialog says why.
    async fn charge_auto_recharge_turned_on(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let sms_or_call = auto_recharge_turned_on(
            &update_by.data,
            [
                "enableAutoRechargeSmsOrCallBalance",
                "autoRechargeSmsOrCallByBalanceInUSD",
                "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
            ],
        );
        let ai = auto_recharge_turned_on(
            &update_by.data,
            [
                "enableAutoRechargeAiBalance",
                "autoAiRechargeByBalanceInUSD",
                "autoRechargeAiWhenCurrentBalanceFallsInUSD",
            ],
        );
        if !self.billing_enabled || (sms_or_call.is_none() && ai.is_none()) {
            return Ok(());
        }
        let Some(recharges) = self.balance_recharges.get() else {
            return Ok(());
        };
        let projects = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                update_by,
                &crate::cloud_shared::select_of(&["_id"]),
            )
            .await?;
        for project in &projects {
            let Some(project_id) = read_text_field(project, "_id")
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok())
            else {
                continue;
            };
            if let Some(change) = &sms_or_call {
                recharges
                    .recharge_sms_or_call_as_saved(project_id, change)
                    .await?;
            }
            if let Some(change) = &ai {
                recharges.recharge_ai_as_saved(project_id, change).await?;
            }
        }
        Ok(())
    }

    async fn lookup_owner_contact(
        ctx: HookContext<'_>,
        owner_user_id: Option<&str>,
        mut owner_email: Option<String>,
        mut owner_name: Option<String>,
    ) -> Result<(Option<String>, Option<String>), DbError> {
        if let (true, Some(uid), Some(user_table)) = (
            owner_email.is_none() || owner_name.is_none(),
            owner_user_id,
            find_table("User"),
        ) {
            if let Ok(user_uuid) = Uuid::parse_str(uid) {
                let uselect = crate::cloud_shared::select_of(&["email", "name"]);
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
        Ok((owner_email, owner_name))
    }

    /// Has a new project made a customer of the payment provider's and subscribed to its plan, and
    /// writes both into `project`, which is not stored yet. `None` for one that is billed in
    /// another way. The provider ends the subscriptions of a project that does not come about.
    async fn provision_billing_on_create(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        creator_id: Option<String>,
        project: &mut PgRow,
    ) -> Result<Option<StartedSubscription>, DbError> {
        let billing_marketplace = read_text_field(project, "billingMarketplace");
        let plan_id = read_text_field(project, "paymentProviderPlanId");
        let plan = plan_id
            .as_deref()
            .and_then(|id| self.subscription_plans.by_id(id));

        let (None, Some(provider), Some(plan_id_str), Some(plan)) = (
            billing_marketplace.as_deref(),
            self.billing_provider.as_ref(),
            plan_id.as_deref(),
            plan,
        ) else {
            return Ok(None);
        };

        let (owner_email, owner_name) = Self::lookup_owner_contact(
            ctx,
            creator_id.as_deref(),
            read_text_field(project, "createdOwnerEmail"),
            read_text_field(project, "createdOwnerName"),
        )
        .await?;

        let project_name = read_text_field(project, "name").unwrap_or_default();
        let customer_id = provider
            .create_customer(NewCustomer {
                name: &project_name,
                id: project_id,
                email: owner_email.as_deref().unwrap_or_default(),
            })
            .await
            .map_err(billing_error_to_db_error)?;

        let billing_service =
            BillingService::new(self.billing_settings.clone(), Some(Arc::clone(provider)));
        let metered_plans: Vec<Arc<dyn ServerMeteredPlan>> = ProductType::ALL
            .into_iter()
            .map(|pt| {
                Arc::new(crate::billing_projects::StaticMeteredPlan {
                    price: billing_service.metered_plan(pt),
                }) as Arc<dyn ServerMeteredPlan>
            })
            .collect();

        let promo_code = read_text_field(project, "paymentProviderPromoCode");
        let is_yearly = plan.yearly_plan_id() == Some(plan_id_str);
        let subscription = provider
            .subscribe_to_plan(SubscribeToPlan {
                project_id,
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

        let trial_ends_at = subscription.trial_ends_at;
        let named = json!({
            "paymentProviderCustomerId": customer_id,
            "paymentProviderSubscriptionId": subscription.subscription_id,
            "paymentProviderMeteredSubscriptionId": subscription.metered_subscription_id,
            "paymentProviderSubscriptionSeats": 1,
            "trialEndsAt": trial_ends_at.map(|ends_at| ends_at.to_rfc3339()),
            "planName": plan.name(),
        });
        if let Value::Object(columns) = named {
            project.extend(columns);
        }
        for (column, contact) in [
            ("createdOwnerEmail", owner_email),
            ("createdOwnerName", owner_name),
        ] {
            if let Some(contact) = contact {
                project.insert(column.to_string(), Value::String(contact));
            }
        }
        Ok(Some(StartedSubscription { trial_ends_at }))
    }

    /// Tells the analytics of the subscription a new project was made with.
    fn tell_of_subscription(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        created: &PgRow,
        started: &StartedSubscription,
    ) {
        let (Some(email), Some(plan_id)) = (
            read_text_field(created, "createdOwnerEmail"),
            read_text_field(created, "paymentProviderPlanId"),
        ) else {
            return;
        };
        let Some(plan) = self.subscription_plans.by_id(&plan_id) else {
            return;
        };
        let created_at = read_text_field(created, "createdAt")
            .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(Utc::now);
        let attribution = AttributionRow::from_pg_row(created);
        self.saas_analytics.on_subscription_started(
            self.pool.as_ref().or(ctx.service.primary_pool()),
            SubscriptionStartedInput {
                project_id,
                owner_email: &email,
                plan,
                plan_id: &plan_id,
                seats: 1,
                trial_ends_at: started.trial_ends_at,
                created_at,
                attribution: &attribution,
            },
        );
    }

    async fn notify_operator_slack_on_create(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
        project_id: Option<String>,
        creator_id: Option<&str>,
        created: &PgRow,
    ) {
        let initial_email = read_text_field(created, "createdOwnerEmail");
        let initial_name = read_text_field(created, "createdOwnerName");
        let (owner_email, owner_name) = Self::lookup_owner_contact(
            ctx,
            creator_id.or(props.user_id.as_deref()),
            initial_email.clone(),
            initial_name.clone(),
        )
        .await
        .unwrap_or((initial_email, initial_name));

        self.operator_slack
            .notify_project_created(&ProjectCreatedNotice {
                project_id,
                project_name: read_text_field(created, "name"),
                created_owner_name: owner_name,
                created_owner_email: owner_email,
                plan_name: read_text_field(created, "planName"),
                subscription_status: read_text_field(created, "paymentProviderSubscriptionStatus"),
                is_billing_enabled: self.billing_enabled,
            });
    }
}
