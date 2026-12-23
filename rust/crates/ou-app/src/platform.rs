//! The platform's routes Node's BaseAPI adds beside the models' CRUD
//! (`ou_domain_platform`): status pages, dashboards, forms, workspaces, the
//! security and data routes and the rest, on PostgreSQL (`PgPlatformStore`),
//! telling callers apart with the shared resolver.
//!
//! The forms', calendar feeds' and public dashboards' rate limits are counted,
//! and the connect flows' single-use OAuth states kept, in Valkey in HA mode
//! (under Node's Redis keys) or in-process via [`ou_cache::LocalCacheBackend`]
//! in single-node mode, and what the workspace routes keep in Node's
//! `GlobalCache` is kept there too. A subscriber's write tells what the app's
//! other writes tell ([`crate::database::AppDatabase::emitters`]). Only its routes under
//! `/api` are mounted ([`build_api_router`]): the server answers its status
//! checks itself, and the frontends answer the status pages' and public
//! dashboards' feeds (`/rss`, `/maintenance.ics`, `/llms.txt` and theirs under
//! `/status-page` and `/public-dashboard`).

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::ProjectLlm;
use ou_base_api::AuthResolver;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock};
use ou_domain_incidents::hooks::FormFollowUpStateChangeNotifier;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState, ServerSettings};
use ou_domain_platform::status_page_subscribers::{LiveSubscriberNotifier, NewSubscriberMessages};
use ou_domain_platform::status_pages_forms::{
    notify_form_followers_of_state_change, FormFollowUpStateChangeInput,
};
use ou_domain_platform::{build_api_router, PlatformAuth};
use ou_frontend_host::spa::issues_free_custom_domain_certificates;
use ou_model_hooks::monitor_rules::slos::SloMonitors;
use ou_model_hooks::DashboardUrl;
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_security::CacheRateLimitStore;
use ou_workers::executors::workspace_summaries::workspace_bot_posts_with;
use ou_workers::executors::workspace_user_groups::workspace_user_groups_with;
use ou_workers::user_notifications::ChannelDispatcher;
use ou_workers::{BrandingSource, ExecutorDeps, OneUptimeBranding};

use crate::enterprise::EnterpriseBranding;
use crate::features::{Context, WiredParts};
use crate::import_query::LiveImportQueryConverter;
use crate::keys;
use crate::rule_runs::RecordRuleRuns;

/// What keeps the on-call user groups in step for the schedule page's card:
/// the records' service with every table's hooks, Slack, the server's
/// Microsoft Teams app, the groups' locks in Valkey, and the product's name.
pub(crate) fn workspace_user_groups(context: &Context<'_>) -> WorkspaceUserGroupSync {
    let branding: Arc<dyn BrandingSource> = match context.edition.module() {
        Some(module) => Arc::new(EnterpriseBranding(Arc::clone(module))),
        None => Arc::new(OneUptimeBranding),
    };
    workspace_user_groups_with(
        context.datastores.postgres.clone(),
        context.database.service(),
        context.env,
        context.datastores.cache.as_deref(),
        branding,
    )
}

/// The routes on `context`'s PostgreSQL, telling callers apart with `auth`,
/// with their rate limits counted and their connect flows' OAuth states kept
/// in `cache` (Valkey in HA mode, [`ou_cache::LocalCacheBackend`] in
/// single-node mode), imported queries converted - and what a person asks
/// OneUptime AI to write, written - through `project_llm`, and what the state
/// was built with ([`PlatformDomainState::wiring`]).
pub fn router<C>(
    context: &Context<'_>,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
    project_llm: Option<Arc<dyn ProjectLlm>>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
) -> (Router, WiredParts)
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + 'static,
{
    let env = context.env;
    let mut warnings = Vec::new();
    let mut config = PlatformConfig::for_server(
        ServerSettings {
            host: context.config.host.clone(),
            http_protocol: context.config.http_protocol.clone(),
            encryption_secret: keys::encryption_secret(env),
            token_signing_key: context.signing_key.active_key().to_string(),
            issues_free_custom_domain_certificates: issues_free_custom_domain_certificates(env),
        },
        env,
        &mut warnings,
    );
    config.is_enterprise_edition = context.edition.is_enterprise();
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    // A blocklist feed holds its entries to everything the project protects, OneUptime Cloud's
    // probes (`IP_WHITELIST`) among it.
    let store = PgPlatformStore::new(context.datastores.postgres.clone(), &config)
        .with_milestones(context.database.milestones())
        .with_protected_addresses(Arc::new(
            ou_domain_platform::security_protected_addresses::ProtectedAddresses::new(
                context.datastores.postgres.clone(),
                env.get_non_empty("IP_WHITELIST").unwrap_or_default(),
                ou_http_kit::ssrf::SsrfPolicy::default(),
            )
            .with_oneuptime_hosts(
                env.get_non_empty("HOST").unwrap_or_default(),
                env.get_non_empty("STATUS_PAGE_CNAME_RECORD")
                    .unwrap_or_default(),
            ),
        ));
    let workspace_cache = Arc::clone(&cache);
    // A connection's test asks its product, the worker queue and ClickHouse from here, and a run
    // it queues is one a worker carries out: both with what the workers' own runs have.
    let enterprise_features = crate::licensing::server_features(
        context.edition.is_enterprise(),
        crate::billing_enabled(env),
        context.database.licensing(),
    );
    let mut stores = ExecutorDeps::new(
        context.datastores.postgres.clone(),
        context.database.service(),
        cache.clone(),
    )
    .with_clickhouse(context.datastores.clickhouse.clone())
    .with_env(env.clone())
    .with_billing_enabled(crate::billing_enabled(env))
    .with_enterprise_features(Arc::clone(&enterprise_features))
    .with_trial_gate(context.database.trial_gate());
    if let Some(valkey) = &context.datastores.cache {
        stores = stores.with_valkey(Arc::clone(valkey));
    }
    // Wire the server's real MailService (real ENCRYPTION_SECRET, previous_encryption_secret,
    // EnterpriseFeatures, Valkey cache, egress policy, and {public_base_url}/admin) into
    // LiveSubscriberNotifier & PlatformDomainState (`#16627`).
    let server_mail = Arc::new(crate::mail::mail_service(
        context.config,
        env,
        context.database,
        Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
    ));
    let sms_dispatcher = ChannelDispatcher::new(
        context.datastores.postgres.clone(),
        Some(Arc::clone(&server_mail)),
        env,
        crate::billing_enabled(env),
        context.config.base_url(),
    );
    let live_notifier = Arc::new(
        LiveSubscriberNotifier::with_mail_service(server_mail).with_sms_dispatcher(sms_dispatcher),
    );
    // Records a route saves as its caller go through the tables' own checks
    // and hooks, as the CRUD routes' do.
    let state = PlatformDomainState::for_server(
        config,
        Arc::new(store),
        Arc::new(CacheRateLimitStore::new(Arc::clone(&cache))),
        cache,
        context.database.emitters(),
        env,
    )
    .with_enterprise_features(enterprise_features)
    .with_live_subscriber_notifier(live_notifier)
    .with_workspace_cache(workspace_cache)
    .with_hooked_service(context.database.service())
    .with_auth_resolver(Arc::clone(&auth))
    .with_trial_gate(context.database.trial_gate())
    .with_watched_table_billing(crate::data_observability_desk::watched_table_billing(
        env,
        context.database,
    ))
    .with_rule_runs(Arc::new(RecordRuleRuns::new(
        context.datastores.postgres.clone(),
        context.database.service(),
        SloMonitors::new(
            Some(context.datastores.postgres.clone()),
            DashboardUrl::from_env(env),
        ),
        DashboardUrl::from_env(env),
    )))
    .with_workspace_user_groups(Arc::new(workspace_user_groups(context)))
    .with_workspace_bot_posts(workspace_bot_posts_with(
        context.datastores.postgres.clone(),
        context.database.service(),
        env,
    ))
    .with_security_connections(SecurityConnections::new(stores))
    // One-step address & campaign blocks from a case start real playbook runs through the engine.
    .with_one_step_block_run_starter(Arc::new(
        ou_domain_security::playbook::run_hooks::EngineOneStepRunStarter::new(
            context.database.service(),
        ),
    ))
    // A decided playbook step's approval messages are drawn again in Slack and Microsoft Teams.
    .with_workspace_messaging(Arc::new(context.database.workspace_messaging()));
    // OneUptime AI converts an imported dashboard's query, writes a check from a sentence and
    // writes up a security case's exposure when a person asks, through the project's model.
    let state = match project_llm {
        Some(llm) => state
            .with_project_llm(Arc::clone(&llm))
            .with_import_query_converter(Arc::new(LiveImportQueryConverter::new(llm))),
        None => state,
    };
    let state = match code_tasks {
        Some(code_tasks) => state.with_code_tasks(code_tasks),
        None => state,
    };
    let wiring = state.wiring();
    let state = Arc::new(state);
    // A status page subscriber the team creates through the API is sent its confirmation or
    // welcome by this domain, as a visitor's sign-up is (`onCreateSuccess`).
    context
        .database
        .status_page_subscriber_messages()
        .fill(Arc::new(NewSubscriberMessages::new(Arc::clone(&state))));
    context
        .database
        .form_follow_up_state_changes()
        .fill(Arc::new(PlatformFormFollowUpStateChangeNotifier(
            Arc::clone(&state),
        )));
    (build_api_router(state, PlatformAuth::new(auth)), wiring)
}

#[derive(Debug)]
struct PlatformFormFollowUpStateChangeNotifier(Arc<PlatformDomainState>);

#[async_trait]
impl FormFollowUpStateChangeNotifier for PlatformFormFollowUpStateChangeNotifier {
    async fn notify_state_change(
        &self,
        project_id: &str,
        record_type: &str,
        record_id: &str,
        state_id: &str,
    ) {
        if let Err(err) = notify_form_followers_of_state_change(
            &self.0,
            FormFollowUpStateChangeInput {
                project_id: project_id.to_owned(),
                record_type: record_type.to_owned(),
                record_id: record_id.to_owned(),
                state_id: state_id.to_owned(),
            },
        )
        .await
        {
            tracing::warn!(
                project_id,
                record_type,
                record_id,
                state_id,
                error = %err,
                "Failed to notify public form followers of state change"
            );
        }
    }
}
