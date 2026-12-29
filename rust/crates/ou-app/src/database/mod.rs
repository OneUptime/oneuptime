//! The app's database layer, as Node's services share one `DatabaseService`:
//! one [`PgService`], which the API and every store that takes one share, and
//! the [`PgServiceConfig`] it is built from. The config holds Node's
//! encryption secrets, the RBAC engine with OneUptime's billing gates, the
//! live updates' emitter on the realtime bus (`RealtimeModelEventEmitter`,
//! the bus the `/realtime` socket listens to, through Valkey), and every
//! crate's model hooks in one [`PgHookRegistry`], run where Node's
//! `DatabaseService` runs them (#14041), with what they need beside the
//! service in one [`ModelHookDeps`], read once as Node reads its settings.
//!
//! The audit log emitter is the Enterprise module's audit log recorder
//! ([`crate::enterprise`]), as only Node's Enterprise Edition records the
//! audit log of its `@EnableAuditLog` models: the Community Edition has none.
//! The workflow trigger emitter ([`PgWorkflowTriggerEmitter`]) starts enabled
//! workflows of `@EnableWorkflow` models, writing their `WorkflowLog` rows and
//! queueing their runs on PostgreSQL's `Workflow` job queue.
//!
//! With a PostgreSQL read replica (`DATABASE_READ_REPLICA_*`), the API's
//! counts and the pages and records of the tables that only grow are read
//! from it, while no write in the window could be missed: every write of the
//! config's services, and every change told to open pages, leaves its marks
//! ([`replica_router`]), in Valkey when there is one, so that the writes of
//! every process count. Every other read goes to the primary.

mod analytics_sink;
mod hooks;
mod metrics_behind;

pub use hooks::*;
pub use metrics_behind::MetricsBehind;
pub(crate) use metrics_behind::Work;

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::code_fix::fix_production::verifier::FixProductionVerifier;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::{FirstResponder, ProjectLlm, ProjectLlmRelay};
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_auth::passkeys::{CacheChallengeStore, ChallengeStore};
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_billing::{
    BalanceRecharge, BalanceRecharged, BillingError, BillingProvider, BillingService,
    BillingSettings, BillingSubscription, Invoice, InvoiceCharge, InvoicePaymentResult,
    MarketplaceBalanceRecharge, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentIntentState, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan,
    SubscribeToPlan, SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus,
    SubscriptionStatusPage,
};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend, LockWhileAwayToo};
use ou_code_host::hosts::http::GuardedTransport;
use ou_code_host::linked_pull_requests::{LinkedPullRequestReader, LinkedPullRequestsRelay};
use ou_config::automatic_records::AutomaticRecord;
use ou_config::EnvSource;
use ou_db_pg::milestones::{MilestoneAnalyticsSink, ProjectMilestones};
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{
    AccessChangeRelay, DbError, HookRegistryError, MarkingRealtimeEmitter, ModelEventEmitters,
    PermissionRefreshRelay, PgExecutor, PgHookRegistry, PgService, PgServiceConfig, RbacEngine,
    ReadReplicaRouter, RealtimeEventEmitter, RehashOnUse, SqlxPgExecutor, WorkflowTriggerEmitter,
    WorkspaceMessagingRelay,
};
use ou_domain_core::billing_projects::BalanceRechargesRelay;
use ou_domain_core::hooks::{
    CoreHookDeps, ProjectBillingConfig, PublicNoteApproverReconcilerRelay,
};
use ou_domain_core::monitor_lifecycle::MonitorLifecycleHooks;
use ou_domain_core::network_alert_policy_engine::MonitorPlanCheck;
use ou_domain_core::network_sites::register_network_hooks_with_plans;
use ou_domain_core::saas_analytics::SaasAnalytics;
use ou_domain_core::LiveDomainVerifier;
use ou_domain_incidents::call_transcripts::{CallTranscripts, CallTranscriptsRelay};
use ou_domain_incidents::hooks::{
    FormFollowUpStateChangeRelay, PostmortemExternalNoteChangeCallback,
};
use ou_domain_incidents::policy_runs::run_starter::{RunStarter, RunStarterRelay};
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_domain_incidents::policy_runs::undelivered_level::{
    UndeliveredLevels, UndeliveredLevelsRelay,
};
use ou_domain_incidents::record_locks::lock_among_servers;
use ou_domain_platform::data_security::fix_verification::LiveDataSecurityFixVerifier;
use ou_domain_platform::data_security::linked_fixes::{
    DataSecurityLinkedFixStarterRelay, DataSecurityLinkedFixes,
};
use ou_domain_platform::security_case_pull_request_follower::ShippedLinkDeploysRelay;
use ou_domain_platform::security_data_arrivals::SecurityDataArrivals;
use ou_domain_platform::status_page_content::{self, StatusPageGenerations};
use ou_domain_platform::threat_intel::range_lengths;
use ou_frontend_host::uploaded_certificates::register_uploaded_certificate_hooks;
use ou_model_hooks::resource_rules::{install_new_resource_rules, NewResourceRules};
use ou_model_hooks::{
    DashboardUrl, ModelHookDeps, PrivateUserInvitationsRelay, ReadinessCacheInvalidatorRelay,
    ScheduleRosterRefresherRelay, StatusPageSubscriberMessagesRelay, WebhookAddresses,
};
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::operator_slack::OperatorSlackWebhooks;
use ou_notifications::playbook_approval::ApprovalSigningKey;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_realtime::{
    create_ydoc_from_state, publish_external_postmortem_change, ydoc_to_markdown,
    PgPostmortemDocumentStore, RealtimeBus, RealtimeModelEventEmitter,
};
use ou_security::{CacheRateLimitStore, ClientIpResolver};
use ou_telemetry::telemetry_config::{self, TelemetryConfigVersions};
use ou_telemetry::{CacheClock, PgBillingProjectAdmission, SystemClock};
use ou_workers::{PgQueueBackend, WorkerQueueBackend};
use ou_workflow::builder::graph_changes::version_changes;
use ou_workflow::hooks::{ClusterKeySource, WorkflowHookDeps, WorkflowServiceNotice};
use ou_workflow::{PgRunQueue, PgWorkflowTriggerEmitter};
use parking_lot::RwLock;
use sqlx::PgPool;
use uuid::Uuid;

use crate::datastores::Datastores;
use crate::enterprise::{self, EnterpriseModule};
use crate::features::WiredParts;
use crate::identity::SignInEmailStatus;
use crate::keys;
use crate::licensing::{AppEditionWriteGate, EnterpriseLicensing, LicensingRelay};

pub(super) const STANDARD_SUBSCRIPTION_PLAN_VARS: [&str; 5] = [
    "SUBSCRIPTION_PLAN_FREE",
    "SUBSCRIPTION_PLAN_BASIC",
    "SUBSCRIPTION_PLAN_GROWTH",
    "SUBSCRIPTION_PLAN_SCALE",
    "SUBSCRIPTION_PLAN_ENTERPRISE",
];

pub(super) fn subscription_plans_from_env(
    env: &EnvSource,
    env_names: &[String],
) -> SubscriptionPlans {
    let mut seen: HashSet<String> = HashSet::new();
    let mut vars: Vec<(String, String)> = Vec::new();
    for key in STANDARD_SUBSCRIPTION_PLAN_VARS {
        if let Some(val) = env.get_non_empty(key) {
            seen.insert(key.to_string());
            vars.push((key.to_string(), val));
        }
    }
    for name in env_names {
        if name.starts_with("SUBSCRIPTION_PLAN_") && seen.insert(name.clone()) {
            if let Some(val) = env.get_non_empty(name) {
                vars.push((name.clone(), val));
            }
        }
    }
    SubscriptionPlans::from_env(vars)
}

/// Late-bound holder for the server's shared [`BillingProvider`], populated once
/// `EnterpriseModule` initializes during boot (same pattern as [`LicensingRelay`],
/// [`AccessChangeRelay`], and [`PermissionRefreshRelay`]).
///
/// Before a provider is installed, every [`BillingProvider`] call returns
/// [`BillingError::NotEnabled`].
#[derive(Debug, Clone, Default)]
pub struct BillingProviderRelay {
    pub(super) inner: Arc<RwLock<Option<Arc<dyn BillingProvider>>>>,
}

impl BillingProviderRelay {
    /// Creates an empty relay awaiting Enterprise boot wiring.
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs the live [`BillingProvider`] backing all billing hooks and gates.
    pub fn set(&self, provider: Arc<dyn BillingProvider>) {
        *self.inner.write() = Some(provider);
    }

    pub(super) fn provider(&self) -> Result<Arc<dyn BillingProvider>, BillingError> {
        self.inner
            .read()
            .as_ref()
            .cloned()
            .ok_or(BillingError::NotEnabled)
    }
}

#[async_trait]
impl BillingProvider for BillingProviderRelay {
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError> {
        self.provider()?.create_customer(customer).await
    }

    async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        self.provider()?.subscribe_to_plan(request).await
    }

    async fn subscribe_to_metered_plan(
        &self,
        request: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        self.provider()?.subscribe_to_metered_plan(request).await
    }

    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        self.provider()?.is_promo_code_valid(promo_code).await
    }

    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.provider()?
            .change_plan(subscription_id, current_items, new_plan_price_id)
            .await
    }

    async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        plan_price_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .change_quantity(subscription_id, quantity, plan_price_id)
            .await
    }

    async fn add_or_update_metered_pricing(
        &self,
        subscription_id: &str,
        plan: &MeteredPlanPrice,
        quantity: u64,
        options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        self.provider()?
            .add_or_update_metered_pricing(subscription_id, plan, quantity, options)
            .await
    }

    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        self.provider()?.pay_invoice(invoice_id).await
    }

    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        self.provider()?
            .extend_trial(subscription_id, trial_days, now_unix_secs)
            .await
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        self.provider()?.cancel_subscription(subscription_id).await
    }

    async fn cancel_subscription_with_final_invoice(
        &self,
        subscription_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .cancel_subscription_with_final_invoice(subscription_id)
            .await
    }

    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError> {
        self.provider()?.get_customer_balance(customer_id).await
    }

    async fn get_subscription_items(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        self.provider()?
            .get_subscription_items(subscription_id)
            .await
    }

    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.provider()?.get_subscription(subscription_id).await
    }

    async fn get_subscription_status(
        &self,
        subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError> {
        self.provider()?
            .get_subscription_status(subscription_id)
            .await
    }

    async fn list_subscription_statuses(
        &self,
        starting_after: Option<&str>,
        limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        self.provider()?
            .list_subscription_statuses(starting_after, limit)
            .await
    }

    async fn get_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError> {
        self.provider()?.get_payment_methods(customer_id).await
    }

    async fn has_payment_methods(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.provider()?.has_payment_methods(customer_id).await
    }

    async fn metered_billing_start(
        &self,
        customer_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        self.provider()?
            .metered_billing_start(customer_id, now)
            .await
    }

    async fn set_default_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .set_default_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn make_payment_method_default(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .make_payment_method_default(customer_id, payment_method_id)
            .await
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        customer_id: &str,
    ) -> Result<Vec<String>, BillingError> {
        self.provider()?
            .sync_subscription_payment_methods_with_customer_default(customer_id)
            .await
    }

    async fn delete_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.provider()?
            .delete_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn get_setup_intent_secret(&self, customer_id: &str) -> Result<String, BillingError> {
        self.provider()?.get_setup_intent_secret(customer_id).await
    }

    async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        self.provider()?.get_invoices(customer_id).await
    }

    async fn get_invoice(
        &self,
        customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        self.provider()?.get_invoice(customer_id, invoice_id).await
    }

    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        self.provider()?.void_invoice(invoice_id).await
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.provider()?
            .generate_invoice_and_charge_customer(charge)
            .await
    }

    async fn pay_invoice_with_options(
        &self,
        customer_id: &str,
        invoice_id: &str,
        can_surface_authentication_prompt: bool,
    ) -> Result<InvoicePaymentResult, BillingError> {
        self.provider()?
            .pay_invoice_with_options(customer_id, invoice_id, can_surface_authentication_prompt)
            .await
    }

    async fn get_payment_intent(
        &self,
        payment_intent_id: &str,
    ) -> Result<PaymentIntentState, BillingError> {
        self.provider()?.get_payment_intent(payment_intent_id).await
    }

    async fn should_send_invoices_by_email(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.provider()?
            .should_send_invoices_by_email(customer_id)
            .await
    }

    async fn recharge_balance(
        &self,
        recharge: BalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        self.provider()?.recharge_balance(recharge).await
    }

    async fn settle_balance_recharges(&self) -> Result<u64, BillingError> {
        self.provider()?.settle_balance_recharges().await
    }

    async fn record_marketplace_balance_recharge(
        &self,
        recharge: MarketplaceBalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        self.provider()?
            .record_marketplace_balance_recharge(recharge)
            .await
    }
}

/// Registers the server's single PAYG and active-monitor plan limit hooks
/// (`TelemetryIngestionKeyPaygHooks` and `MonitorPaygHooks`) used when `BILLING_ENABLED=true`
/// (`#21811`).
pub fn register_payg_hooks(
    registry: &mut PgHookRegistry,
    admission: Arc<PgBillingProjectAdmission>,
    monitor_plans: MonitorPlanCheck,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "TelemetryIngestionKey",
        Arc::new(TelemetryIngestionKeyPaygHooks::new(Arc::clone(&admission))),
    )?;
    registry.register_additional(
        "Monitor",
        Arc::new(MonitorPaygHooks::new(admission, monitor_plans)),
    )?;
    Ok(())
}

/// Registers every crate's model hooks into `registry`, the one the app
/// hands every `PgService`, with `deps`, what they need beside the service:
/// whether the server bills its projects (only then do a plan's limits
/// hold), and the pool the services' own statements run in (a new incident
/// or alert takes its project's next number there, and without one is
/// refused), among the rest. A crate that ports its models' hooks adds its
/// line here; a crate without any yet registers nothing. The workflow models'
/// hooks take `workflow`, what they need beside the service.
#[cfg(any(test, feature = "testkit"))]
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
    workflow: &WorkflowHookDeps,
) -> Result<(), HookRegistryError> {
    register_model_hooks_inner(
        registry,
        deps,
        workflow,
        ProjectBillingConfig::default(),
        (keys::DEFAULT_ENCRYPTION_SECRET, None),
        MonitorPlanCheck::off(),
        &HookRelays::default(),
    )
}

/// What the incidents' and on-call models' hooks reach that is built after them: the app puts
/// each here once it has it.
#[derive(Debug, Clone, Default)]
pub(super) struct HookRelays {
    /// The project's AI service.
    pub(super) project_llm: ProjectLlmRelay,
    /// What says whether OneUptime AI may respond to a new incident or alert before its on-call
    /// policies page.
    pub(super) first_responder: FirstResponder,
    /// What tells a change of who is on call at once.
    pub(super) schedule_change_teller: ScheduleChangeTellerRelay,
    /// What works out who is on call again in a schedule whose layers changed, or somebody of
    /// which left the project, and tells whoever that puts on call.
    pub(super) schedule_rosters: ScheduleRosterRefresherRelay,
    /// Clears cached on-call readiness answers when server-wide notification settings change
    /// (#13518, #21210).
    pub(super) readiness_cache: ReadinessCacheInvalidatorRelay,
    /// What asks the approvers of the public notes waiting for approval again, once who belongs
    /// to a project's teams changes.
    pub(super) public_note_approvers: PublicNoteApproverReconcilerRelay,
    /// What moves a run on from a level whose every page was reported undelivered.
    pub(super) undelivered_levels: UndeliveredLevelsRelay,
    /// What pages the first level of the on-call runs a record's hooks write.
    pub(super) run_starter: RunStarterRelay,
    /// The work on incidents' call transcripts, which takes back what was posted of a deleted
    /// call's transcript.
    pub(super) call_transcripts: CallTranscriptsRelay,
    /// What reads a pull request linked to a security case.
    pub(super) linked_pull_requests: LinkedPullRequestsRelay,
    /// What finds the deploy that shipped a pull request linked to a security case.
    pub(super) linked_fix_deploys: ShippedLinkDeploysRelay,
    /// What starts following a pull request linked to a Data Security issue once it is kept.
    pub(super) data_security_linked_fixes: DataSecurityLinkedFixStarterRelay,
    /// What answers a key pressed on another telephony provider's call (the notification
    /// stores ask it; the incidents domain fills it).
    pub(super) keypad_answers: ou_notifications::on_call_answers::OnCallKeypadAnswersRelay,
    /// What works out who is on call for the notification routes (the incidents domain fills it).
    pub(super) on_call_duty: ou_notifications::on_call_duty::OnCallDutyRelay,
    /// What pages people for somebody who asks for it in a chat (the incidents domain fills it).
    pub(super) on_call_pages: ou_notifications::on_call_pages::OnCallPagesRelay,
    /// What tells a record's feed when an on-call run starts, leaves waiting, or ends from a
    /// crate outside `ou-domain-incidents` (`ou-notifications`, `ou-monitor`, `ou-ai`).
    pub(super) on_call_run_feed: OnCallRunFeedRelay,
    /// OneUptime Cloud's probe addresses (`IP_WHITELIST`), which no block may touch.
    pub(super) ip_whitelist: String,
    /// OneUptime's own host (`HOST`) and the host status pages point their DNS at
    /// (`STATUS_PAGE_CNAME_RECORD`), which no block of a domain may touch.
    pub(super) oneuptime_hosts: (String, String),
    /// Whether this server opens no incidents by itself: those of alert rules wait.
    pub(super) holds_incidents_back: bool,
    /// Public & team message rate limits for `TeamMember` invitations.
    pub(super) message_limits: Option<Arc<MessageLimits>>,
    /// Whom each project emailed an invitation within the hour.
    pub(super) invitation_windows: Option<Arc<dyn ChallengeStore>>,
    /// Writes the measurements and the metrics of incidents, alerts and scheduled maintenance
    /// (`A4-T2-04`), behind the requests that change them.
    pub(super) metrics_behind: Option<MetricsBehind>,
    /// Relay notifying public form followers when an incident, alert, or scheduled maintenance
    /// moves to a new current state (`A4-T3-02`).
    pub(super) form_follow_up_state_changes: FormFollowUpStateChangeRelay,
    /// The locks a monitor's status is changed under: a result's status change takes them too.
    pub(super) status_locks: Option<Arc<LockWhileAwayToo>>,
    /// The bus an open postmortem hears on of a note written outside its editor.
    pub(super) realtime_bus: Option<RealtimeBus>,
}

fn build_hook_relays(env: &EnvSource, datastores: &Datastores, bus: &RealtimeBus) -> HookRelays {
    let message_limits = Arc::new(MessageLimits::new(
        Arc::new(CacheRateLimitStore::new(datastores.app_cache())),
        MessageLimitConfig::from_env(env),
        ClientIpResolver::from_env(env),
    ));
    let metrics_behind = MetricsBehind::new(
        datastores.postgres.clone(),
        datastores.clickhouse.clone(),
        datastores.cache.clone(),
    );
    HookRelays {
        ip_whitelist: env.get_non_empty("IP_WHITELIST").unwrap_or_default(),
        oneuptime_hosts: (
            env.get_non_empty("HOST").unwrap_or_default(),
            env.get_non_empty("STATUS_PAGE_CNAME_RECORD")
                .unwrap_or_default(),
        ),
        holds_incidents_back: !env.opens_automatically(AutomaticRecord::Incident),
        message_limits: Some(message_limits),
        invitation_windows: Some(Arc::new(CacheChallengeStore::new(datastores.app_cache()))),
        metrics_behind: Some(metrics_behind),
        status_locks: Some(datastores.lock_while_away_too()),
        realtime_bus: Some(bus.clone()),
        ..HookRelays::default()
    }
}

/// Reads the live collaborative postmortem Yjs state (base state + un-settled
/// `IncidentPostmortemDocumentEdit` rows) as Markdown so `IncidentPostmortemVersion`
/// snapshots (`Saved` and `BeforeReplace`) never lose live collaborative edits (#16631).
fn live_postmortem_markdown_reader(
    pool: PgPool,
) -> ou_domain_incidents::hooks::PostmortemMarkdownReader {
    Arc::new(move |incident_id: String| {
        let pool = pool.clone();
        Box::pin(async move {
            let Ok(incident_uuid) = Uuid::parse_str(incident_id.trim()) else {
                return Ok(None);
            };
            let store = PgPostmortemDocumentStore::new(pool);
            let Some(state) = store
                .read_document_state(incident_uuid)
                .await
                .map_err(|err| {
                    DbError::Database(format!(
                        "Could not read live postmortem document state: {err}"
                    ))
                })?
            else {
                return Ok(None);
            };
            let doc = create_ydoc_from_state(&state).map_err(|err| {
                DbError::Database(format!("Could not decode live postmortem Yjs state: {err}"))
            })?;
            Ok(Some(ydoc_to_markdown(&doc)))
        })
    })
}

/// Merges a postmortem note written outside the editor - over the API, by a workflow or by
/// OneUptime AI - into its live document, and sends the change to everyone who has the
/// postmortem open, on any server (`PostmortemCollaboration.onNoteWrittenElsewhere`). The write
/// that changed the note never waits for it: this waits for the document, which the editor holds
/// while it saves the note through the same hooks. A document that could not take the note reads
/// it again when it is next opened.
fn postmortem_note_written_elsewhere(
    pool: PgPool,
    bus: RealtimeBus,
) -> PostmortemExternalNoteChangeCallback {
    Arc::new(
        move |project_id: String, incident_id: String, note: String| {
            let (pool, bus) = (pool.clone(), bus.clone());
            ou_runtime::requests::spawn(async move {
                let store = PgPostmortemDocumentStore::new(pool);
                if let Err(error) = publish_external_postmortem_change(
                    &store,
                    &bus,
                    &project_id,
                    &incident_id,
                    &note,
                )
                .await
                {
                    tracing::error!(
                        %error,
                        project_id,
                        incident_id,
                        "a postmortem note written outside the editor was not merged into its live document"
                    );
                }
            });
            Box::pin(std::future::ready(()))
        },
    )
}

pub(super) fn register_model_hooks_inner(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
    workflow: &WorkflowHookDeps,
    project_billing: ProjectBillingConfig,
    (encryption_secret, previous_encryption_secret): (&str, Option<String>),
    monitor_plans: MonitorPlanCheck,
    relays: &HookRelays,
) -> Result<(), HookRegistryError> {
    ou_model_hooks::register_model_hooks(registry, deps)?;
    // After these: a certificate is checked against the full name they give a new domain.
    register_uploaded_certificate_hooks(registry)?;
    let mut incidents = ou_domain_incidents::hooks::IncidentsHookDeps::new(deps.billing_enabled)
        .with_incidents_held_back(relays.holds_incidents_back)
        .with_encryption_secret(encryption_secret)
        .with_workspace_messaging(deps.workspace_messaging.clone())
        .with_previous_encryption_secret(previous_encryption_secret.clone())
        .with_dashboard_url(deps.dashboard_url.clone())
        .with_project_llm(relays.project_llm.clone())
        .with_first_responder(relays.first_responder.clone())
        .with_schedule_change_teller(relays.schedule_change_teller.clone())
        .with_undelivered_levels(relays.undelivered_levels.clone())
        .with_run_starter(relays.run_starter.clone())
        .with_call_transcripts(relays.call_transcripts.clone())
        .with_form_follow_up_state_changes(relays.form_follow_up_state_changes.clone());
    if let Some(metrics) = &relays.metrics_behind {
        incidents = incidents.with_measurement_and_analytics_sink(Arc::new(metrics.clone()));
    }
    if let Some(pool) = &deps.postgres {
        incidents = incidents
            .with_postgres(pool.clone())
            .with_postmortem_markdown_reader(live_postmortem_markdown_reader(pool.clone()));
        // A note written outside the postmortem's editor goes into its live document.
        if let Some(bus) = &relays.realtime_bus {
            incidents = incidents.with_postmortem_external_note_change(
                postmortem_note_written_elsewhere(pool.clone(), bus.clone()),
            );
        }
    }
    if let Some(cache) = &deps.cache {
        incidents = incidents.with_cache(Arc::clone(cache) as Arc<dyn CacheBackend>);
    }
    ou_domain_incidents::hooks::register_model_hooks(registry, &incidents)?;
    ou_ai::hooks::register_model_hooks(registry, &deps.server_products)?;
    ou_analytics_api::exception_search_hooks::register_model_hooks(registry)?;
    ou_notifications::model_hooks::register_model_hooks(registry)?;
    ou_domain_core::hooks::register_model_hooks_with_deps(
        registry,
        CoreHookDeps {
            permissions: deps.permissions.clone(),
            access_changes: deps.access_changes.clone(),
            billing: project_billing,
            message_limits: relays.message_limits.clone(),
            invitation_windows: relays.invitation_windows.clone(),
            enterprise_features: deps.enterprise_features.clone(),
            schedule_roster_refresher: deps.schedule_roster_refresher.clone(),
            public_note_approver_reconciler: relays.public_note_approvers.clone(),
            hook_cache: deps.cache.clone(),
            webhook_addresses: deps.webhook_addresses.clone(),
        },
    )?;
    // A network alert policy's monitors are held to the project's plan, as Node's engine holds them.
    register_network_hooks_with_plans(registry, Arc::new(monitor_plans))?;
    // Network rules, hidden map nodes and site status history; infrastructure tables.
    ou_domain_core::network_rules::register_network_rule_hooks(registry)?;
    // Probes are told of the work these tables ask for through the app's Valkey.
    let probe_cache = deps
        .cache
        .clone()
        .map(|cache| cache as Arc<dyn ou_cache::CacheBackend>);
    ou_domain_core::infra_hooks::register_infra_hooks(registry, probe_cache.clone())?;
    ou_domain_core::probe_work_hooks::register_probe_work_hooks(registry, probe_cache)?;
    ou_domain_platform::network_address_names::register_network_address_name_hooks(registry)?;
    ou_domain_platform::public_form::register_form_template_hooks(registry)?;
    // `ou_model_hooks` owns the primary `"Monitor"` hook slot; attach
    // `MonitorStatusUpdateHooks` BEFORE `MonitorLifecycleHooks` (matching Node's
    // `MonitorService.ts:3056-3135`) so turning monitoring off writes the
    // actor-attributed monitoring-switch status event before auto-resolving
    // open incidents flips the monitor back to Operational.
    let status_locks: Arc<dyn DistributedLock> = match &relays.status_locks {
        Some(locks) => Arc::clone(locks) as Arc<dyn DistributedLock>,
        None => Arc::new(LocalCacheBackend::new(1_000)),
    };
    ou_domain_core::monitor_status_hooks::register_monitor_status_hooks(
        registry,
        status_locks,
        deps.dashboard_url.clone(),
    )?;
    let lifecycle = MonitorLifecycleHooks::new(deps.dashboard_url.clone());
    registry.register_additional("Monitor", Arc::new(lifecycle))?;
    // After the mark that its monitoring was turned off or on: what still pauses it speaks last.
    if let Some(pool) = &deps.postgres {
        ou_domain_incidents::hooks::register_monitor_pause_hooks(registry, pool)?;
    }
    registry.register_additional(
        "Project",
        Arc::new(ou_ai::ProjectAiDailyLimitsHooks::new(deps.billing_enabled)),
    )?;
    ou_workflow::hooks::register_model_hooks(registry, workflow)?;
    // The app's Valkey too, where Node's `GlobalCache` keeps what the other processes read: a
    // blocklist's request for a whole pass, a probe told its Data Security work is due.
    let mut security_data_deps =
        ou_domain_platform::security_data_hooks::SecurityDataHookDeps::new(
            deps.postgres.clone(),
            deps.cache
                .clone()
                .map(|cache| cache as Arc<dyn ou_cache::CacheBackend>),
        )
        .with_dashboard_url(deps.dashboard_url.clone())
        // A pull request linked to a security case is read through the reader the server fills
        // once its database service is built.
        .with_linked_pull_requests(Arc::new(relays.linked_pull_requests.clone()))
        // One linked merged already is followed to its deploy at once, through the finder the
        // server fills once its database service is built.
        .with_linked_fix_deploys(Arc::new(relays.linked_fix_deploys.clone()))
        // A pull request linked to a Data Security issue starts following immediately: leak
        // baseline taken at once, already-merged fix checked at once.
        .with_data_security_linked_fixes(Arc::new(relays.data_security_linked_fixes.clone()))
        .with_encryption_secrets(encryption_secret, previous_encryption_secret);
    // A block is held to everything the project protects, OneUptime Cloud's probes among it.
    if let Some(pool) = deps.postgres.clone() {
        security_data_deps = security_data_deps.with_protected_addresses(Arc::new(
            ou_domain_platform::security_protected_addresses::ProtectedAddresses::new(
                pool,
                relays.ip_whitelist.clone(),
                ou_http_kit::ssrf::SsrfPolicy::default(),
            )
            .with_oneuptime_hosts(
                relays.oneuptime_hosts.0.clone(),
                relays.oneuptime_hosts.1.clone(),
            ),
        ));
    }
    ou_domain_platform::security_data_hooks::register_model_hooks(registry, &security_data_deps)?;
    ou_domain_security::register_model_hooks(
        registry,
        deps.postgres.clone(),
        Arc::new(deps.workspace_messaging.clone()),
    )?;
    ou_auth::sso_hooks::register_sso_model_hooks(registry)?;
    ou_auth::sso_provider_writes::register_sign_in_rule_announcements(
        registry,
        &deps.access_changes,
    )?;
    ou_auth::session_audit::register_session_audit_hooks(registry)?;
    register_telemetry_validation_hooks(registry, deps.postgres.clone())?;
    // Collector Configs: checked before they can reach a host, and versioned.
    ou_ingest::host_collector::register_model_hooks(registry)?;
    Ok(())
}

/// What finds the deploy that shipped a pull request linked to a security case
/// (`FixProductionVerifier.findDeployContainingFix`): the project's recorded changes, a later
/// commit than the merge told by its host's compare - GitHub's as the OneUptime GitHub App, when
/// this server is configured with one; GitLab's, Forgejo's and Gitea's through each repository's
/// connection and the egress guard.
pub(crate) fn linked_fix_deploys(
    env: &EnvSource,
    service: &Arc<PgService>,
    datastores: &Datastores,
) -> FixProductionVerifier {
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut Vec::new());
    let verifier = FixProductionVerifier::new(
        datastores.postgres.clone(),
        Arc::clone(service),
        datastores.clickhouse.clone(),
    )
    .with_code_hosts(CodeHosts::guarded(Arc::clone(service), block_private));
    match crate::features::github_app(env) {
        Some(app) => verifier.with_github_app(Arc::new(app)),
        None => verifier,
    }
}

/// Live Data Security fix verifier (`TelemetryLeak` and `StoreConfiguration` checks, linked fixes
/// and hourly leak re-watch).
pub(crate) fn data_security_fix_verifier(
    datastores: &Datastores,
    realtime: &Arc<dyn RealtimeEventEmitter>,
) -> Arc<LiveDataSecurityFixVerifier> {
    Arc::new(
        LiveDataSecurityFixVerifier::new(datastores.postgres.clone())
            .with_realtime(Arc::clone(realtime)),
    )
}

/// Follower and starter for pull requests linked to Data Security issues
/// (`DataSecurityLinkedFixes`): takes telemetry-leak baselines on link, checks already-merged
/// links immediately, and follows open links on their code hosts every 15 minutes.
pub(crate) fn data_security_linked_fixes(
    env: &EnvSource,
    service: &Arc<PgService>,
    datastores: &Datastores,
    realtime: &Arc<dyn RealtimeEventEmitter>,
) -> DataSecurityLinkedFixes {
    let ds_verifier = data_security_fix_verifier(datastores, realtime);
    let verifier = linked_fix_deploys(env, service, datastores).with_data_security(ds_verifier);
    DataSecurityLinkedFixes::new(
        datastores.postgres.clone(),
        Arc::clone(service),
        Arc::new(verifier),
    )
    .with_reader(Arc::new(linked_pull_request_reader(env, service)))
    .with_realtime(Arc::clone(realtime))
}

/// What reads a pull request linked to a security case (`LinkedPullRequestReader`): GitHub's as
/// the OneUptime GitHub App, when this server is configured with one; GitLab's, Forgejo's and
/// Gitea's through each repository's connection and the egress guard (`DataSourceEgressGuard`).
pub(crate) fn linked_pull_request_reader(
    env: &EnvSource,
    service: &Arc<PgService>,
) -> LinkedPullRequestReader {
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut Vec::new());
    let reader = LinkedPullRequestReader::new(
        Arc::clone(service),
        Arc::new(GuardedTransport::new(block_private)),
    );
    match crate::features::github_app(env) {
        Some(app) => reader.with_github_app(Arc::new(app)),
        None => reader,
    }
}

/// Which of the API's reads PostgreSQL's read replica may serve
/// (`DATABASE_READ_REPLICA_HOST`), by the marks every write leaves: in Valkey,
/// so that the writes of every process count, as Node's marks did; without
/// Valkey, in this process, the one process of a single-node install. Without
/// a replica, none.
pub(super) fn replica_router(datastores: &Datastores) -> ReadReplicaRouter {
    match &datastores.read_replica {
        Some(replica) => {
            let router = ReadReplicaRouter::new(true).with_stats(Arc::clone(replica.stats()));
            match &datastores.cache {
                Some(valkey) => router.with_marks(Arc::clone(valkey) as Arc<dyn CacheBackend>),
                None => router,
            }
        }
        None => ReadReplicaRouter::new(false),
    }
}

/// What the model hooks need beside the service, read from `env` and taken
/// from `datastores` once, as Node reads its settings when it starts:
/// whether the server bills its projects (`BILLING_ENABLED`), the app's pool
/// and its Valkey, where the dashboard is (`HTTP_PROTOCOL` and `HOST`), what
/// a source map (`SOURCE_MAP_*`) and a project on the Free plan
/// (`ALLOWED_*_IN_FREE_PLAN`) are held to, whether the server can send email
/// (never asked on OneUptime Cloud, which always can), the machine's DNS servers
/// for the TXT record that verifies a domain, and the relay the hooks
/// announce access changes through, which the composition fills with its
/// session checks' resolver ([`AppDatabase::access_changes`]).
pub fn model_hook_deps(env: &EnvSource, datastores: &Datastores) -> ModelHookDeps {
    let mut warnings = Vec::new();
    let free_plan = ou_config::FreePlanLimits::from_env(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    // The source map upload routes say what is wrong with these settings.
    let source_map_limits = ou_config::SourceMapLimits::from_env(env, &mut Vec::new());
    // Where the webhooks a project's team writes may be, as when a message is sent to one.
    let webhook_addresses = WebhookAddresses::new(webhook_ssrf_policy(env));
    let billing_enabled = crate::billing_enabled(env);
    let server_products =
        ou_db_pg::server_products::ServerProductsSource::from_env(env, &mut Vec::new());
    server_products.clone().install();
    let deps = ModelHookDeps::new()
        .with_billing_enabled(billing_enabled)
        .with_postgres(datastores.postgres.clone())
        .with_dashboard_url(DashboardUrl::from_env(env))
        .with_cache(datastores.app_cache())
        .with_source_map_limits(source_map_limits)
        .with_free_plan_limits(free_plan)
        .with_app_version(env.app_version())
        .with_inbound_email_domain(env.get_non_empty("INBOUND_EMAIL_DOMAIN"))
        .with_webhook_addresses(webhook_addresses)
        .with_domain_txt_records(Arc::new(LiveDomainVerifier::new()))
        .with_server_products(server_products)
        .with_workflow_changes(version_changes);
    if billing_enabled {
        return deps;
    }
    let server_email = SignInEmailStatus::new(env, datastores.postgres.clone());
    deps.with_server_email(Arc::new(server_email))
}

/// What the workflow models' hooks need: the app's database, and notices
/// to the workflow service in this app (Node's `WorkflowHostname`,
/// `SERVER_APP_HOSTNAME:APP_PORT`), presenting the installation's cluster
/// key, read on the first notice (`getInstallationClusterKey`).
pub fn workflow_hook_deps(env: &EnvSource, postgres: &PgPool) -> WorkflowHookDeps {
    let host = env
        .get_non_empty("SERVER_APP_HOSTNAME")
        .unwrap_or_else(|| "localhost".to_string());
    let app = format!(
        "http://{host}:{}",
        env.parse_port("APP_PORT", 80, &mut Vec::new())
    );
    let (env, pool) = (env.clone(), postgres.clone());
    let key_source: ClusterKeySource = Arc::new(move || {
        let (env, pool) = (env.clone(), pool.clone());
        Box::pin(async move {
            let signing_key = keys::token_signing_key(&pool, &env).await?;
            Ok(keys::installation_cluster_key(&env, &signing_key))
        })
    });
    WorkflowHookDeps::new(
        postgres.clone(),
        WorkflowServiceNotice::new(app, key_source),
    )
}

/// When the projects' telemetry configuration last changed: every write of it that goes through
/// `hooks` is announced to every server's ingest.
fn announced_telemetry_config(
    datastores: &Datastores,
    hooks: &mut PgHookRegistry,
) -> Result<Arc<TelemetryConfigVersions>, HookRegistryError> {
    let versions = Arc::new(TelemetryConfigVersions::new(
        Some(datastores.cache_backend()),
        Some(datastores.pubsub_backend()),
        Arc::new(SystemClock) as Arc<dyn CacheClock>,
    ));
    telemetry_config::announce_writes(hooks, &versions)?;
    Ok(versions)
}

/// The app's database layer: the config every `PgService` is built from,
/// and the service the app's stores share.
#[derive(Debug, Clone)]
pub struct AppDatabase {
    pub(super) config: PgServiceConfig,
    pub(super) service: Arc<PgService>,
    pub(super) emitters: ModelEventEmitters,
    pub(super) realtime_bus: Option<RealtimeBus>,
    pub(super) realtime_model_emitter: Option<Arc<RealtimeModelEventEmitter>>,
    pub(super) access_changes: AccessChangeRelay,
    pub(super) permissions: PermissionRefreshRelay,
    pub(super) licensing: LicensingRelay,
    pub(super) enterprise_features: Arc<dyn ou_db_pg::enterprise_features::EnterpriseFeatures>,
    pub(super) billing_provider: BillingProviderRelay,
    /// What recharges a project's balances for whoever asked: filled once OneUptime AI, which
    /// recharges the AI credits, is built, where the server bills its projects.
    pub(super) balance_recharges: BalanceRechargesRelay,
    pub(super) workspace_messaging: WorkspaceMessagingRelay,
    /// What counts and sends a new private user's invitation: filled once the identity routes,
    /// whose mail and counts it uses, are built.
    pub(super) private_user_invitations: PrivateUserInvitationsRelay,
    /// What sends a status page subscriber created through the API its confirmation or welcome:
    /// filled once the status page domain is built.
    pub(super) status_page_subscriber_messages: StatusPageSubscriberMessagesRelay,
    pub(super) relays: HookRelays,
    /// The key a playbook step's approval buttons are signed under, once the installation's token
    /// signing key is loaded.
    pub(super) approval_signing_key: ApprovalSigningKey,
    pub(super) trial_gate: Arc<dyn TrialFeatureGate>,
    /// Pay-as-you-go billing's admission of a project, where billing is on.
    pub(super) payg_admission: Option<Arc<PgBillingProjectAdmission>>,
    /// Server-side product analytics (PostHog), outbound marketing events, and GA4 Measurement Protocol (`#14695`, `#15568`).
    pub(super) saas_analytics: Arc<SaasAnalytics>,
    /// Per-project activation milestone recorder shared across PG hooks, ClickHouse ingest,
    /// identity invitations, on-call execution, and subscribers (`#14805`).
    pub(super) milestones: Arc<ProjectMilestones>,
    /// The queue workflows are started on.
    pub(super) workflow_runs: Arc<PgRunQueue>,
    /// Process-wide `RehashOnUse` tracker shared by credential verifiers during
    /// `ENCRYPTION_SECRET` rotation.
    pub(super) rehash_on_use: Arc<RehashOnUse>,
    /// When the projects' scrub rules, drop filters, pipelines and prices last changed.
    pub(super) telemetry_config: Arc<TelemetryConfigVersions>,
    /// What says that something left a project's status pages.
    pub(super) status_page_generations: Arc<StatusPageGenerations>,
    /// What notes the projects whose data this server stores, for the security pipelines; none
    /// without a Valkey.
    pub(super) security_data_arrivals: Option<SecurityDataArrivals>,
}

/// What says that something left a project's status pages: every write through `hooks` that can
/// take something off them is announced to every server.
fn announced_status_page_writes(
    datastores: &Datastores,
    hooks: &mut PgHookRegistry,
) -> Result<Arc<StatusPageGenerations>, HookRegistryError> {
    let generations = Arc::new(StatusPageGenerations::new(
        datastores.cache_backend(),
        Some(datastores.pubsub_backend()),
    ));
    status_page_content::announce_writes(hooks, &generations)?;
    Ok(generations)
}

/// Has the telemetry somebody sends read for the milestones of its projects, and all rows
/// ClickHouse stores for this server for which projects the security pipelines have something to
/// do; and has this server hear of the address ranges that any server stores for a threat intel
/// feed. Returns what notes the projects; none without a Valkey.
fn observe_stored_rows(
    datastores: &Datastores,
    milestones: &Arc<ProjectMilestones>,
) -> Option<SecurityDataArrivals> {
    let clickhouse = &datastores.clickhouse;
    let milestones = Arc::clone(milestones);
    clickhouse.set_received_telemetry_observer(Arc::new(move |table: &str, rows: &[u8]| {
        milestones.note_clickhouse_insert(table, rows);
    }));
    let arrivals = datastores.cache.clone().map(SecurityDataArrivals::new);
    if let Some(noted) = arrivals.clone() {
        clickhouse.set_insert_observer(Arc::new(move |table: &str, rows: &[u8]| {
            noted.note(table, rows);
        }));
    }
    range_lengths::install(datastores.cache_backend(), datastores.pubsub_backend());
    arrivals
}

impl AppDatabase {
    /// The database layer on `datastores`, set up from `env` as Node's
    /// `DatabaseService` is: `ENCRYPTION_SECRET` for the encrypted and hashed
    /// columns, with `ENCRYPTION_SECRET_PREVIOUS` read too during a rotation,
    /// model changes published on the realtime bus when there is a Valkey,
    /// every crate's model hooks, and the permission checks of an install
    /// that bills its projects or not, as Node reads `BILLING_ENABLED`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(env: &EnvSource, datastores: &Datastores) -> Result<Self, HookRegistryError> {
        Self::with_enterprise(env, datastores, None)
    }

    /// The same, with the hooks and the audit log recorder of the
    /// Enterprise Edition's `module`, where the server runs one
    /// ([`crate::enterprise`]).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_enterprise(
        env: &EnvSource,
        datastores: &Datastores,
        module: Option<&Arc<dyn EnterpriseModule>>,
    ) -> Result<Self, HookRegistryError> {
        Self::with_enterprise_env(env, &[], datastores, module)
    }

    /// The same, with the environment variable names `env_names` so
    /// `SUBSCRIPTION_PLAN_*` plan limits are enforced when workflow triggers
    /// evaluate a project's plan on a server with billing enabled.
    pub fn with_enterprise_env(
        env: &EnvSource,
        env_names: &[String],
        datastores: &Datastores,
        module: Option<&Arc<dyn EnterpriseModule>>,
    ) -> Result<Self, HookRegistryError> {
        // The hooks post to the workspaces through the relay the engine fills once the service
        // it reads is built, below.
        let licensing = LicensingRelay::new();
        let workspace_messaging = WorkspaceMessagingRelay::new();
        let private_user_invitations = PrivateUserInvitationsRelay::new();
        let status_page_subscriber_messages = StatusPageSubscriberMessagesRelay::new();
        let bus = RealtimeBus::with_pubsub(datastores.pubsub_backend());
        let mut relays = build_hook_relays(env, datastores, &bus);
        let billing_enabled = crate::billing_enabled(env);
        let enterprise_features =
            crate::licensing::server_features(module.is_some(), billing_enabled, licensing.clone());
        let deps = model_hook_deps(env, datastores)
            .with_workspace_messaging(workspace_messaging.clone())
            .with_private_user_invitations(private_user_invitations.clone())
            .with_status_page_subscriber_messages(status_page_subscriber_messages.clone())
            .with_enterprise_features(Arc::clone(&enterprise_features))
            .with_schedule_roster_refresher(relays.schedule_rosters.clone())
            .with_readiness_cache(relays.readiness_cache.clone())
            .with_on_call_run_feed(relays.on_call_run_feed.clone())
            .with_seat_limit_checker(Arc::new(crate::identity::LicensingRelaySeatLimitChecker(
                licensing.clone(),
            )));
        let billing_relay = BillingProviderRelay::new();
        let billing_settings = BillingSettings::new(
            billing_enabled,
            env.get("BILLING_PRIVATE_KEY").unwrap_or_default(),
            env.get("WATCHED_TABLE_STRIPE_PRICE_ID").unwrap_or_default(),
        );
        let subscription_plans = subscription_plans_from_env(env, env_names);
        relays.first_responder = FirstResponder::new(
            relays.project_llm.clone(),
            billing_enabled.then(|| subscription_plans.clone()),
        );
        let billing_provider: Arc<dyn BillingProvider> = Arc::new(billing_relay.clone());
        let balance_recharges = BalanceRechargesRelay::default();
        let saas_analytics = Arc::new(SaasAnalytics::from_env(env, module.is_some()));
        let project_billing = ProjectBillingConfig {
            billing_enabled,
            billing_settings: billing_settings.clone(),
            subscription_plans: subscription_plans.clone(),
            billing_provider: Some(Arc::clone(&billing_provider)),
            balance_recharges: balance_recharges.clone(),
            cache: Some(datastores.cache_backend()),
            pool: Some(datastores.postgres.clone()),
            saas_analytics: Arc::clone(&saas_analytics),
            operator_slack: OperatorSlackWebhooks::from_lookup(|name| env.get_non_empty(name)),
        };
        let encryption_secret = keys::encryption_secret(env);
        let previous_encryption_secret = env.previous_encryption_secret();
        let rehash_on_use = Arc::new(RehashOnUse::new(
            datastores.postgres.clone(),
            &encryption_secret,
            previous_encryption_secret.as_deref(),
        ));
        if let Some(valkey) = &datastores.cache {
            lock_among_servers(Semaphore::from_backend(Some(valkey)));
        }
        let mut hooks = PgHookRegistry::new();
        let workflow = workflow_hook_deps(env, &datastores.postgres);
        let monitor_plans = MonitorPlanCheck::from_env(env, billing_enabled);
        register_model_hooks_inner(
            &mut hooks,
            &deps,
            &workflow,
            project_billing,
            (&encryption_secret, previous_encryption_secret.clone()),
            monitor_plans.clone(),
            &relays,
        )?;
        // What a trial without a card is held back from (`ou_db_pg::trial_features`):
        // nothing on a self-hosted server.
        let mut trial_gate: Arc<dyn TrialFeatureGate> = Arc::new(NothingHeldBack);
        let mut payg_admission = None;
        if billing_enabled {
            let billing_service = Arc::new(BillingService::new(
                billing_settings,
                Some(billing_provider),
            ));
            let admission = Arc::new(PgBillingProjectAdmission::new(
                datastores.postgres.clone(),
                true,
                subscription_plans,
                Some(billing_service),
                Some(datastores.cache_backend()),
                Arc::new(SystemClock) as Arc<dyn CacheClock>,
            ));
            register_payg_hooks(&mut hooks, Arc::clone(&admission), monitor_plans)?;
            payg_admission = Some(Arc::clone(&admission));
            trial_gate = admission as Arc<dyn TrialFeatureGate>;
            crate::trial_features::register_trial_feature_hooks(&mut hooks, &trial_gate)?;
        }
        enterprise::register_model_hooks(module, &mut hooks)?;
        let telemetry_config = announced_telemetry_config(datastores, &mut hooks)?;
        let status_page_generations = announced_status_page_writes(datastores, &mut hooks)?;
        let realtime_model_emitter = Arc::new(RealtimeModelEventEmitter::new(&bus));
        let realtime_emitter: Arc<dyn RealtimeEventEmitter> =
            Arc::clone(&realtime_model_emitter) as Arc<dyn RealtimeEventEmitter>;
        let realtime_bus = Some(bus);
        let edition_gate = Arc::new(AppEditionWriteGate::new(
            module.is_some(),
            billing_enabled,
            licensing.clone(),
        ));
        let replica_router = Arc::new(replica_router(datastores));
        let base_config = PgServiceConfig {
            encryption_secret: encryption_secret.clone(),
            previous_encryption_secret: previous_encryption_secret.clone(),
            rbac: RbacEngine::new()
                .with_billing_enabled(billing_enabled)
                .with_edition_gate(edition_gate),
            replica_router: Arc::clone(&replica_router),
            audit_emitter: enterprise::audit_log_recorder(module, datastores),
            workflow_emitter: None,
            realtime_emitter: Some(Arc::clone(&realtime_emitter)),
            hooks,
        };
        let executor: Arc<dyn PgExecutor> = Arc::new(SqlxPgExecutor::new(
            datastores.postgres.clone(),
            datastores.read_replica.clone(),
        ));
        let analytics: Option<Arc<dyn MilestoneAnalyticsSink>> =
            crate::milestones::PostHogMilestoneAnalytics::from_env(
                env,
                billing_enabled,
                module.is_some(),
            )
            .map(|sink| Arc::new(sink) as Arc<dyn MilestoneAnalyticsSink>);
        let milestones = Arc::new(ProjectMilestones::new(
            datastores.postgres.clone(),
            deps.access_changes.clone(),
            analytics,
        ));
        let security_data_arrivals = observe_stored_rows(datastores, &milestones);
        // WorkflowLog rows are written through a service without a workflow emitter: the emitter
        // is made of it below. The table starts no workflows.
        let runs_service = Arc::new(
            PgService::new(Arc::clone(&executor), base_config.clone())
                .with_access_changes(deps.access_changes.clone())
                .with_milestones(Arc::clone(&milestones)),
        );
        let mut server_products_warnings = Vec::new();
        let server_products = ou_db_pg::server_products::ServerProducts::from_env(
            Arc::clone(&runs_service),
            env,
            &mut server_products_warnings,
        );
        for warning in &server_products_warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        let standing_settings = PgAuthSettings {
            encryption_secret: Some(encryption_secret),
            previous_encryption_secret,
            billing_enabled,
            subscription_plans: SubscriptionPlan::from_env(crate::env_vars(env, env_names)),
            mcp_oauth_enabled: false,
            enterprise_edition: module.is_some(),
        };
        let standing_resolver = PgAuthResolver::with_signing_key(
            datastores.postgres.clone(),
            standing_settings,
            String::new(),
        )
        .with_shared_cache(datastores.cache_backend());
        let standing: Arc<dyn AuthResolver> = Arc::new(standing_resolver);
        let jobs: Arc<dyn WorkerQueueBackend> =
            Arc::new(PgQueueBackend::new(datastores.postgres.clone()));
        let quota_cache = ou_workflow::WorkflowQuotaCache::new(
            datastores.cache_backend(),
            datastores.atomic_cache(),
            ou_workflow::workflow_quota_cache_ttl(env),
        );
        let runs = Arc::new(
            PgRunQueue::new(datastores.postgres.clone(), runs_service, standing, jobs)
                .with_quota_cache(quota_cache),
        );
        let workflow_emitter: Arc<dyn WorkflowTriggerEmitter> = Arc::new(
            PgWorkflowTriggerEmitter::new(datastores.postgres.clone(), Arc::clone(&runs)),
        );
        // What is written round the service and told to open pages marks its table for the
        // read replica's routing as it is told; the service marks its own writes.
        let emitters = ModelEventEmitters {
            audit: base_config.audit_emitter.clone(),
            workflow: Arc::clone(&workflow_emitter),
            realtime: MarkingRealtimeEmitter::wrap(realtime_emitter, replica_router),
        };
        let config = PgServiceConfig {
            rbac: base_config
                .rbac
                .with_server_products(server_products.clone()),
            workflow_emitter: Some(workflow_emitter),
            ..base_config
        };
        let service = Arc::new(
            PgService::new(executor, config.clone())
                .with_access_changes(deps.access_changes.clone())
                .with_milestones(Arc::clone(&milestones))
                .with_server_products(server_products),
        );
        if let Some(metrics) = &relays.metrics_behind {
            metrics.set_service(&service);
        }
        // Install the server's shared PgService for discovered resource label/owner rules so
        // auto-discovery paths emit full hooks, audit logs, workflow triggers, and realtime updates
        // instead of falling back to an ephemeral PgServiceConfig::default() (#16632).
        install_new_resource_rules(NewResourceRules::new(
            Arc::clone(&service),
            deps.dashboard_url.clone(),
        ));
        // The writers that hold only a pool tell of what they write through it (#17122).
        ou_db_pg::install_server_service(Arc::clone(&service));
        let http_protocol = env.http_protocol();
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let public_base_url = format!("{http_protocol}://{host}");
        let approval_signing_key = ApprovalSigningKey::default();
        let approval_protected = Arc::new(
            ou_domain_platform::security_protected_addresses::ProtectedAddresses::new(
                datastores.postgres.clone(),
                relays.ip_whitelist.clone(),
                ou_http_kit::ssrf::SsrfPolicy::default(),
            )
            .with_oneuptime_hosts(
                relays.oneuptime_hosts.0.clone(),
                relays.oneuptime_hosts.1.clone(),
            ),
        );
        let approval_evidence = Arc::new(
            ou_domain_platform::security_playbook_decision::PlatformPlaybookApprovalEvidenceReader::new(
                Some(datastores.clickhouse.clone()),
                approval_protected,
            ),
        );
        let live_workspace_messaging = LiveWorkspaceMessaging::new(
            datastores.postgres.clone(),
            Arc::clone(&service),
            public_base_url,
        )
        .with_approval_signing_key(approval_signing_key.clone())
        .with_playbook_approval_evidence(approval_evidence);
        workspace_messaging.fill(Arc::new(live_workspace_messaging));
        relays
            .linked_pull_requests
            .fill(Arc::new(linked_pull_request_reader(env, &service)));
        relays
            .linked_fix_deploys
            .fill(Arc::new(linked_fix_deploys(env, &service, datastores)));
        relays
            .data_security_linked_fixes
            .fill(Arc::new(data_security_linked_fixes(
                env,
                &service,
                datastores,
                &emitters.realtime,
            )));
        Ok(Self {
            config,
            service,
            emitters,
            realtime_bus,
            realtime_model_emitter: Some(realtime_model_emitter),
            access_changes: deps.access_changes,
            permissions: deps.permissions,
            licensing,
            enterprise_features,
            billing_provider: billing_relay,
            balance_recharges,
            workspace_messaging,
            private_user_invitations,
            status_page_subscriber_messages,
            relays,
            approval_signing_key,
            trial_gate,
            payg_admission,
            saas_analytics,
            milestones,
            workflow_runs: runs,
            rehash_on_use,
            telemetry_config,
            status_page_generations,
            security_data_arrivals,
        })
    }

    /// What notes the projects whose data this server stores, for the security pipelines; none
    /// without a Valkey.
    pub fn security_data_arrivals(&self) -> Option<SecurityDataArrivals> {
        self.security_data_arrivals.clone()
    }

    /// Process-wide [`RehashOnUse`] tracker for `ENCRYPTION_SECRET` key rotation.
    pub fn rehash_on_use(&self) -> Arc<RehashOnUse> {
        Arc::clone(&self.rehash_on_use)
    }

    /// When the projects' telemetry configuration last changed: what this process's ingest goes
    /// by, and every write of that configuration made here is told to.
    pub fn telemetry_config(&self) -> Arc<TelemetryConfigVersions> {
        Arc::clone(&self.telemetry_config)
    }

    /// What says that something left a project's status pages: told of every write through
    /// [`Self::service`], and asked before a page kept from an earlier read is shown.
    pub fn status_page_generations(&self) -> Arc<StatusPageGenerations> {
        Arc::clone(&self.status_page_generations)
    }

    /// Shared server-side product analytics, outbound marketing event dispatcher, and
    /// Google Analytics Measurement Protocol client (`#14695`, `#15568`).
    pub fn saas_analytics(&self) -> Arc<SaasAnalytics> {
        Arc::clone(&self.saas_analytics)
    }

    /// The shared [`ProjectMilestones`] recorder wired to Postgres, `AccessChangeRelay`,
    /// ClickHouse ingest, and optional PostHog analytics (`#14805`).
    pub fn milestones(&self) -> Arc<ProjectMilestones> {
        Arc::clone(&self.milestones)
    }

    /// The queue workflows are started on, for what starts one that no record's change does
    /// (a form somebody submitted, an email).
    pub fn workflow_runs(&self) -> Arc<PgRunQueue> {
        Arc::clone(&self.workflow_runs)
    }

    /// The admission every ingest path holds a project to (`ProjectAdmission`): a project a
    /// master admin blocked is refused, then pay-as-you-go billing is asked where billing is on.
    pub fn project_admission(
        &self,
        pool: sqlx::PgPool,
    ) -> ou_telemetry::ingestion_keys::ProjectAdmission {
        match &self.payg_admission {
            Some(admission) => Arc::clone(admission).into_project_admission(),
            None => ou_telemetry::ingestion_keys::ProjectAdmission::new(
                pool,
                Arc::new(ou_telemetry::ingestion_keys::BillingDisabled),
                Arc::new(SystemClock) as Arc<dyn CacheClock>,
            ),
        }
    }

    /// How a project's way to pay is read where billing is on (`PayAsYouGoBillingService
    /// .canUsePayAsYouGo`): `None` on a server without billing.
    pub fn payg_admission(&self) -> Option<Arc<PgBillingProjectAdmission>> {
        self.payg_admission.clone()
    }

    /// Whether a project may run what is billed as it is used, as a monitor's create asks
    /// (`PayAsYouGoBillingService`): on OneUptime Cloud only; none on a self-hosted server.
    pub fn pay_as_you_go(&self) -> Option<Arc<dyn ou_telemetry::ingestion_keys::PayAsYouGo>> {
        self.payg_admission.as_ref().map(|admission| {
            Arc::clone(admission) as Arc<dyn ou_telemetry::ingestion_keys::PayAsYouGo>
        })
    }

    /// What a trial without a card is held back from (`ou_db_pg::trial_features`):
    /// on OneUptime Cloud, the features that connect out or run code until the
    /// project pays; nothing on a self-hosted server.
    pub fn trial_gate(&self) -> Arc<dyn TrialFeatureGate> {
        Arc::clone(&self.trial_gate)
    }

    /// The config the app's `PgService` is built from.
    pub fn config(&self) -> PgServiceConfig {
        self.config.clone()
    }

    /// The `PgService` the API and the app's stores share, on the app's PostgreSQL pool.
    pub fn service(&self) -> Arc<PgService> {
        Arc::clone(&self.service)
    }

    /// What the app's writes tell beyond their own table - the audit log
    /// (Enterprise Edition), the workflows listening for them, the pages
    /// open on the record - for a store that writes without the shared
    /// service and must tell the same.
    pub fn emitters(&self) -> ModelEventEmitters {
        self.emitters.clone()
    }

    /// The bus the model events go out on, and the `/realtime` socket
    /// listens to: through Valkey, so every replica hears every other.
    /// `None` without a Valkey.
    pub fn realtime_bus(&self) -> Option<RealtimeBus> {
        self.realtime_bus.clone()
    }

    /// The shared realtime model-event emitter on [`Self::realtime_bus`], also used for
    /// ClickHouse analytics model creates (`ExceptionItemV3`, #14120).
    pub fn realtime_model_emitter(&self) -> Option<Arc<RealtimeModelEventEmitter>> {
        self.realtime_model_emitter.clone()
    }

    /// The relay the model hooks announce the access changes they make
    /// through (Node's `RealtimeAccessChanges`): the composition fills it
    /// with its session checks' resolver once that is built, which tells this
    /// server and the others; an announcement before that is said in the log.
    pub fn access_changes(&self) -> AccessChangeRelay {
        self.access_changes.clone()
    }

    /// The relay the model hooks refresh and invalidate cached user/project
    /// permission snapshots through: filled by the composition once the shared
    /// `PgAuthResolver` is built.
    pub fn permissions(&self) -> PermissionRefreshRelay {
        self.permissions.clone()
    }

    /// Installs the server's shared [`EnterpriseLicensing`] provider into the
    /// live edition write gate (`AppEditionWriteGate`) used by `RbacEngine`.
    pub fn set_licensing(&self, licensing: Arc<dyn EnterpriseLicensing>) {
        self.licensing.set(licensing);
    }

    /// The relay the server's license is read through once the Enterprise
    /// module has booted: what the edition write gate reads, and what tells
    /// Community code whether an Enterprise feature works now
    /// ([`crate::licensing::LicensedFeatures`]).
    pub fn licensing(&self) -> LicensingRelay {
        self.licensing.clone()
    }

    /// Which Enterprise Edition features are currently active on this server
    /// (`CommunityEditionFeatures` on Community Edition, [`crate::licensing::LicensedFeatures`]
    /// reading the live license relay on Enterprise Edition, `#14825`).
    pub fn enterprise_features(
        &self,
    ) -> Arc<dyn ou_db_pg::enterprise_features::EnterpriseFeatures> {
        Arc::clone(&self.enterprise_features)
    }

    /// Installs the server's shared [`BillingProvider`] into the live billing
    /// relay used by `ProjectHooks` and pay-as-you-go CRUD gates.
    pub fn set_billing_provider(&self, provider: Arc<dyn BillingProvider>) {
        self.billing_provider.set(provider);
    }

    /// Returns the live [`BillingProvider`] once installed during Enterprise boot, if any.
    pub fn billing_provider(&self) -> Option<Arc<dyn BillingProvider>> {
        self.billing_provider.inner.read().clone()
    }

    /// Where the project's hooks and the core routes find what recharges a balance for whoever
    /// asked, for [`crate::balance_recharges`] to fill.
    pub(crate) fn balance_recharges(&self) -> BalanceRechargesRelay {
        self.balance_recharges.clone()
    }

    /// Hands the project's AI service to the model hooks: a new incident's or alert's
    /// automatic investigation asks it whether today's AI budget still lets one be queued.
    pub fn set_project_llm(&self, llm: Arc<dyn ProjectLlm>) {
        self.relays.project_llm.set(llm);
    }

    /// What says whether OneUptime AI may respond to a new incident or alert before its on-call
    /// policies page, for the job that goes on with a creation its server did not finish.
    pub(crate) fn first_responder(&self) -> FirstResponder {
        self.relays.first_responder.clone()
    }

    /// Hands what tells a change of who is on call to the model hooks: a user override's write
    /// tells through it at once whoever it puts on call.
    pub fn set_schedule_change_teller(&self, teller: Arc<ScheduleChangeTeller>) {
        self.relays.schedule_change_teller.fill(teller);
    }

    /// Where the hooks of a schedule's layers, and of somebody who leaves a project, find what
    /// works out who is on call again and tells them, for the incidents domain to fill.
    pub(crate) fn schedule_rosters(&self) -> ScheduleRosterRefresherRelay {
        self.relays.schedule_rosters.clone()
    }

    /// Where `GlobalConfig` hooks clear cached on-call readiness answers when server-wide
    /// notification settings change (#13518, #21210), for the incidents domain to fill.
    pub(crate) fn readiness_cache(&self) -> ReadinessCacheInvalidatorRelay {
        self.relays.readiness_cache.clone()
    }

    /// Where the hooks of a project's teams find what asks the approvers of the public notes
    /// waiting for approval again, for the incidents domain to fill.
    pub(crate) fn public_note_approvers(&self) -> PublicNoteApproverReconcilerRelay {
        self.relays.public_note_approvers.clone()
    }

    /// What answers a key pressed on the call of an on-call page that another provider than
    /// Twilio placed: the notification stores hold it, and the incidents domain fills it once it
    /// is built, so the key is answered as one pressed on Twilio's call is.
    pub fn keypad_answers(&self) -> ou_notifications::on_call_answers::OnCallKeypadAnswersRelay {
        self.relays.keypad_answers.clone()
    }

    /// What works out who is on call in a schedule for the notification routes: an incoming
    /// call rings that person. The incidents domain fills it once it is built.
    pub fn on_call_duty(&self) -> ou_notifications::on_call_duty::OnCallDutyRelay {
        self.relays.on_call_duty.clone()
    }

    /// What pages people for somebody who asks for it in a chat. The incidents domain fills it
    /// once it is built.
    pub fn on_call_pages(&self) -> ou_notifications::on_call_pages::OnCallPagesRelay {
        self.relays.on_call_pages.clone()
    }

    /// What tells a record's feed about an on-call run from crates outside `ou-domain-incidents`
    /// (`ou-notifications`, `ou-monitor`, `ou-ai`, and worker follow-ups), and starts a run they
    /// wrote or let go of: filled with the incidents domain's
    /// [`RunTeller`](ou_domain_incidents::policy_runs::run_starter::RunTeller).
    pub fn on_call_run_feed(&self) -> OnCallRunFeedRelay {
        self.relays.on_call_run_feed.clone()
    }

    /// Hands what moves an on-call run on from a level whose every page was reported
    /// undelivered to the model hooks, which ask it as a page's notification fails.
    pub fn set_undelivered_levels(&self, levels: Arc<UndeliveredLevels>) {
        self.relays.undelivered_levels.fill(levels);
    }

    /// Hands what pages an on-call run's first level to the model hooks, which start through it
    /// the runs a record's changes write.
    pub fn set_run_starter(&self, starter: Arc<RunStarter>) {
        self.relays.run_starter.fill(starter);
    }

    /// What pages an on-call run's first level, for the job that starts what a record's change
    /// did not: filled as the model hooks' is.
    pub(crate) fn run_starter(&self) -> RunStarterRelay {
        self.relays.run_starter.clone()
    }

    /// Hands the work on incidents' call transcripts to the model hooks: an incident's call that
    /// is deleted takes back through it what OneUptime AI read in its transcript, wherever it was
    /// posted. The first one handed over stays.
    pub fn set_call_transcripts(&self, transcripts: CallTranscripts) {
        self.relays.call_transcripts.fill(transcripts);
    }

    /// Signs a playbook step's approval buttons, in the messages the workspace engine posts, under
    /// the installation's token signing key (`TokenSigningKey.get`), now that it is loaded.
    pub fn set_approval_signing_key(&self, token_signing_key: &str) {
        self.approval_signing_key.set(token_signing_key);
    }

    /// The shared [`WorkspaceMessagingRelay`] filled with [`LiveWorkspaceMessaging`]
    /// backed by PostgreSQL and the shared [`PgService`] (`#14450`).
    pub fn workspace_messaging(&self) -> WorkspaceMessagingRelay {
        self.workspace_messaging.clone()
    }

    /// Where the private users' hooks find what counts and sends their invitations, for the
    /// identity routes to fill.
    pub fn private_user_invitations(&self) -> PrivateUserInvitationsRelay {
        self.private_user_invitations.clone()
    }

    /// Where the status page subscribers' hooks find what sends a new subscriber its
    /// confirmation or welcome, for the status page domain to fill.
    pub fn status_page_subscriber_messages(&self) -> StatusPageSubscriberMessagesRelay {
        self.status_page_subscriber_messages.clone()
    }

    /// What writes the metrics of incidents, alerts and scheduled maintenance behind the requests
    /// that change them, so that the server finishes it before it stops.
    pub fn metrics_behind(&self) -> Option<MetricsBehind> {
        self.relays.metrics_behind.clone()
    }

    /// Where incident, alert, and scheduled-maintenance state-timeline hooks find what notifies
    /// followers of public form requests on a state move, for the platform domain to fill
    /// (`A4-T3-02`).
    pub fn form_follow_up_state_changes(&self) -> FormFollowUpStateChangeRelay {
        self.relays.form_follow_up_state_changes.clone()
    }

    /// Which of the parts the models' hooks reach through a relay are in place, for the report
    /// of what the server is wired with.
    pub(crate) fn filled_relays(&self) -> WiredParts {
        vec![
            (
                "asks_project_ai_from_hooks",
                self.relays.project_llm.get().is_some(),
            ),
            (
                "tells_schedule_changes",
                self.relays.schedule_change_teller.get().is_some(),
            ),
            (
                "works_out_schedule_rosters",
                self.relays.schedule_rosters.get().is_some(),
            ),
            (
                "tells_on_call_runs",
                self.relays.on_call_run_feed.get().is_some(),
            ),
            ("starts_on_call_runs", self.relays.run_starter.is_filled()),
            (
                "answers_keypads",
                self.relays.keypad_answers.get().is_some(),
            ),
            (
                "knows_who_is_on_call",
                self.relays.on_call_duty.get().is_some(),
            ),
            (
                "pages_from_chats",
                self.relays.on_call_pages.get().is_some(),
            ),
            (
                "takes_back_call_transcripts",
                self.relays.call_transcripts.get().is_some(),
            ),
            (
                "invites_private_users",
                self.private_user_invitations.get().is_some(),
            ),
            (
                "messages_new_subscribers",
                self.status_page_subscriber_messages.get().is_some(),
            ),
        ]
    }
}

#[cfg(test)]
mod postmortem_reader_tests {
    use super::*;
    use ou_db_pg::testing::fresh_pool;
    use ou_db_pg::{find_table, InteractionProps};
    use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
    use ou_realtime::{apply_markdown_to_ydoc, encode_ydoc_state, PostmortemDocumentStore};
    use serde_json::{json, Map, Value};
    use std::time::Duration;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    #[tokio::test]
    async fn postmortem_version_create_reads_live_yjs_edits_instead_of_stale_written_markdown(
    ) -> TestResult {
        let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let state_id = Uuid::new_v4();
        let severity_id = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        let no_doc_incident_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'PM Yjs Test', $2, 1, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("pm-yjs-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Investigating', $3, '#ef4444', 1, TRUE, 1, NOW(), NOW())"#,
        )
        .bind(state_id)
        .bind(project_id)
        .bind(format!("is-{}", state_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'SEV1', $3, '#dc2626', 1, 1, NOW(), NOW())"#,
        )
        .bind(severity_id)
        .bind(project_id)
        .bind(format!("sev-{}", severity_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "postmortemNote", "currentIncidentStateId", "incidentSeverityId", "version", "createdAt", "updatedAt")
               VALUES
               ($1, $3, 'Live Yjs Incident', $4, 'Stale postmortem note', $6, $7, 1, NOW(), NOW()),
               ($2, $3, 'Fallback Note Incident', $5, 'Fallback note text', $6, $7, 1, NOW(), NOW())"#,
        )
        .bind(incident_id)
        .bind(no_doc_incident_id)
        .bind(project_id)
        .bind(format!("inc-{}", incident_id.simple()))
        .bind(format!("inc-{}", no_doc_incident_id.simple()))
        .bind(state_id)
        .bind(severity_id)
        .execute(&pool)
        .await?;

        // Open the collaborative document (base state = "Stale postmortem note"), then apply an
        // un-settled edit to IncidentPostmortemDocumentEdit WITHOUT running write_back so
        // writtenMarkdown and Incident.postmortemNote stay stale!
        let pm_store = PgPostmortemDocumentStore::new(pool.clone());
        let project_str = project_id.to_string();
        let incident_str = incident_id.to_string();
        let _opening = pm_store
            .open_document(&project_str, &incident_str, &[])
            .await
            .map_err(|e| format!("open_document failed: {e}"))?;

        let base_state = pm_store
            .read_document_state(incident_id)
            .await
            .map_err(|e| format!("read_document_state failed: {e}"))?
            .ok_or("expected open_document to persist IncidentPostmortemDocument state")?;
        let updated_doc = create_ydoc_from_state(&base_state)
            .map_err(|e| format!("create_ydoc_from_state failed: {e}"))?;
        apply_markdown_to_ydoc(
            &updated_doc,
            "# Live Yjs Root Cause\n\nUnsettled collaborative edit.",
        );
        let update_bytes = encode_ydoc_state(&updated_doc);
        let accepted = pm_store
            .apply_update(&project_str, &incident_str, &update_bytes, None)
            .await
            .map_err(|e| format!("apply_update failed: {e}"))?;
        assert!(accepted);

        // Register full app hooks via register_model_hooks (wires live_postmortem_markdown_reader).
        let mut registry = PgHookRegistry::new();
        let hook_deps = ModelHookDeps::default().with_postgres(pool.clone());
        let wf_deps = workflow_hook_deps(&EnvSource::default(), &pool);
        register_model_hooks(&mut registry, &hook_deps, &wf_deps)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks: registry,
                ..PgServiceConfig::default()
            },
        );
        let version_table =
            find_table("IncidentPostmortemVersion").ok_or("IncidentPostmortemVersion table")?;

        // Both Saved and BeforeReplace snapshots must read live Yjs state + pending edits!
        for kind in ["Saved", "BeforeReplace"] {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(project_str));
            data.insert("incidentId".to_string(), json!(incident_str));
            data.insert("kind".to_string(), json!(kind));
            data.insert("label".to_string(), json!(format!("{kind} snapshot")));
            let created = service
                .create(version_table, data, &InteractionProps::root(), Vec::new())
                .await?;
            let saved_md = created
                .record
                .get("markdown")
                .and_then(Value::as_str)
                .unwrap_or("");
            assert!(
                saved_md.contains("Live Yjs Root Cause")
                    && saved_md.contains("Unsettled collaborative edit."),
                "expected {kind} snapshot to contain live Yjs edit, got: {saved_md:?}"
            );
            assert!(
                !saved_md.contains("Stale postmortem note"),
                "{kind} snapshot must not fall back to stale writtenMarkdown: {saved_md:?}"
            );
        }

        // Incident with no IncidentPostmortemDocument falls back cleanly to Incident.postmortemNote.
        let mut fallback_data = Map::new();
        fallback_data.insert("projectId".to_string(), json!(project_str));
        fallback_data.insert(
            "incidentId".to_string(),
            json!(no_doc_incident_id.to_string()),
        );
        fallback_data.insert("kind".to_string(), json!("Saved"));
        let fallback_created = service
            .create(
                version_table,
                fallback_data,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        assert_eq!(
            fallback_created
                .record
                .get("markdown")
                .and_then(Value::as_str),
            Some("Fallback note text")
        );

        Ok(())
    }

    /// Regression test for `#16632` (`R3-T9-06`):
    /// `AppDatabase::new` / `AppDatabase::with_enterprise_env` installs the server's shared
    /// `PgService` via `install_new_resource_rules`, so `apply_rules_to_discovered_resource`
    /// writes labels and owners through `AppDatabase::service()` and emits real workflow triggers
    /// (`WorkflowLog`) and model hooks instead of falling back to a bare `PgServiceConfig::default()`.
    #[tokio::test]
    async fn app_database_installs_new_resource_rules_on_startup_pg() -> TestResult {
        let (pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let parsed = url::Url::parse(pg.url())?;
        let port = parsed.port().unwrap_or(5432).to_string();
        let db_name = parsed.path().trim_start_matches('/');
        let env = EnvSource::from_pairs([
            ("DATABASE_HOST", parsed.host_str().unwrap_or("127.0.0.1")),
            ("DATABASE_PORT", port.as_str()),
            ("DATABASE_USERNAME", parsed.username()),
            ("DATABASE_PASSWORD", parsed.password().unwrap_or_default()),
            ("DATABASE_NAME", db_name),
            ("CLICKHOUSE_HOST", "127.0.0.1"),
            ("CLICKHOUSE_PORT", "58123"),
            ("CLICKHOUSE_USER", "default"),
            ("CLICKHOUSE_PASSWORD", "password"),
            ("BLOB_STORE_BACKEND", "memory"),
        ]);
        let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
        // Constructing AppDatabase must install the server's shared PgService for discovered
        // resource rules (`install_new_resource_rules`).
        let _app_db = AppDatabase::new(&env, &datastores)?;

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let label_id = Uuid::new_v4();
        let label_rule_id = Uuid::new_v4();
        let owner_rule_id = Uuid::new_v4();
        let workflow_id = Uuid::new_v4();
        let service_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'Discovery Rules Test', $2, 1, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("disc-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'Service Owner', $2, $3, 1, NOW(), NOW())"#,
        )
        .bind(user_id)
        .bind(format!("svc-owner-{}@example.com", user_id.simple()))
        .bind(format!("svc-owner-{}", user_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Platform', $3, 1, NOW(), NOW())"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("team-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, TRUE, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Backend', $3, '#2563eb', 1, NOW(), NOW())"#,
        )
        .bind(label_id)
        .bind(project_id)
        .bind(format!("lbl-{}", label_id.simple()))
        .execute(&pool)
        .await?;

        // Seed matching ServiceLabelRule and ServiceOwnerRule.
        sqlx::query(
            r#"INSERT INTO "ServiceLabelRule" ("_id", "projectId", "name", "isEnabled", "serviceNamePattern", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Tag Payments', TRUE, '^payments-', 1, NOW(), NOW())"#,
        )
        .bind(label_rule_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLabelRuleLabelToAdd" ("serviceLabelRuleId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(label_rule_id)
        .bind(label_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceOwnerRule" ("_id", "projectId", "name", "isEnabled", "notifyOwners", "serviceNamePattern", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Own Payments', TRUE, FALSE, '^payments-', 1, NOW(), NOW())"#,
        )
        .bind(owner_rule_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceOwnerRuleOwnerUser" ("serviceOwnerRuleId", "userId") VALUES ($1, $2)"#,
        )
        .bind(owner_rule_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        // Seed an enabled Workflow listening on `service-owner-user-on-create`. The bare fallback
        // `NewResourceRules::over` has `workflow_emitter: None`, so a `WorkflowLog` is ONLY
        // created when `apply_rules_to_discovered_resource` runs through `AppDatabase::service()`!
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "isEnabled", "isArchived", "triggerId", "graph", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'On Service Owner Added', $3, TRUE, FALSE, 'service-owner-user-on-create', '{"nodes":[],"edges":[]}'::jsonb, 1, NOW(), NOW())"#,
        )
        .bind(workflow_id)
        .bind(project_id)
        .bind(format!("wf-svc-{}", workflow_id.simple()))
        .execute(&pool)
        .await?;

        // Insert a raw discovered Service (bypassing PgService, simulating ingest discovery).
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'payments-api', $3, 1, NOW(), NOW())"#,
        )
        .bind(service_id)
        .bind(project_id)
        .bind(format!("svc-{}", service_id.simple()))
        .execute(&pool)
        .await?;

        apply_rules_to_discovered_resource(
            &pool,
            "Service",
            &project_id.to_string(),
            &service_id.to_string(),
        )
        .await;

        // 1. Both ServiceLabel and ServiceOwnerUser rows were applied.
        let label_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ServiceLabel" WHERE "serviceId" = $1 AND "labelId" = $2"#,
        )
        .bind(service_id)
        .bind(label_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(label_count, 1, "ServiceLabelRule must attach Backend label");

        let owner_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ServiceOwnerUser"
               WHERE "serviceId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(service_id)
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            owner_count, 1,
            "ServiceOwnerRule must attach ServiceOwnerUser"
        );

        // 2. AppDatabase's PgWorkflowTriggerEmitter queued a WorkflowLog for `service-on-update`!
        let wf_log_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "WorkflowLog" WHERE "workflowId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(workflow_id)
        .fetch_one(&pool)
        .await?;
        assert!(
            wf_log_count >= 1,
            "apply_rules_to_discovered_resource must route through AppDatabase::service() and emit workflow triggers (expected >=1 WorkflowLog, got {wf_log_count})"
        );

        Ok(())
    }

    /// Regression test for `A4-T8-01`: `AppDatabase` wires `ServerProducts` onto both
    /// `config().rbac` (inherited by `BaseApiRouter`) and `service()`, refusing non-root
    /// writes to switched-off product tables.
    #[tokio::test]
    async fn app_database_wires_server_products_on_service_and_rbac_pg() -> TestResult {
        let (pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let parsed = url::Url::parse(pg.url())?;
        let port = parsed.port().unwrap_or(5432).to_string();
        let db_name = parsed.path().trim_start_matches('/');
        let env = EnvSource::from_pairs([
            ("DATABASE_HOST", parsed.host_str().unwrap_or("127.0.0.1")),
            ("DATABASE_PORT", port.as_str()),
            ("DATABASE_USERNAME", parsed.username()),
            ("DATABASE_PASSWORD", parsed.password().unwrap_or_default()),
            ("DATABASE_NAME", db_name),
            ("CLICKHOUSE_HOST", "127.0.0.1"),
            ("CLICKHOUSE_PORT", "58123"),
            ("CLICKHOUSE_USER", "default"),
            ("CLICKHOUSE_PASSWORD", "password"),
            ("BLOB_STORE_BACKEND", "memory"),
            ("SERVER_PRODUCTS", "monitors"),
        ]);
        let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
        let app_db = AppDatabase::new(&env, &datastores)?;

        assert!(
            app_db.config().rbac.server_products().is_some(),
            "AppDatabase config().rbac must carry ServerProducts"
        );
        assert!(
            app_db.service().server_products().is_some(),
            "AppDatabase service() must carry ServerProducts"
        );

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'AppDb ProdGate', $2, 1, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("appdb-pg-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let state_table = ou_db_pg::find_table("IncidentState").ok_or("IncidentState")?;
        let master = ou_db_pg::InteractionProps {
            is_master_admin: true,
            tenant_id: Some(project_id.to_string()),
            ..ou_db_pg::InteractionProps::default()
        };
        let refused = app_db
            .service()
            .create(
                state_table,
                serde_json::json!({
                    "projectId": project_id,
                    "name": "Investigating",
                    "color": "#ff0000",
                    "order": 1
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                &master,
                Vec::new(),
            )
            .await
            .err()
            .ok_or("expected ProductWriteRefusal on switched-off Incidents product")?;
        assert!(matches!(refused, DbError::Forbidden(_)), "{refused:?}");
        assert!(refused.to_string().contains("Incidents"), "{refused}");
        Ok(())
    }
}
