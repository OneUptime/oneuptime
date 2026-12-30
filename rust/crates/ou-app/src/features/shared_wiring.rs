//! What every process of the server is wired with, whatever its role.
//!
//! In Node every process loads every service, so what a model's hook, a background job or
//! OneUptime AI calls is there in each of them. Here a role mounts its own feature sets alone,
//! so what those calls reach is made in this one place ([`SharedWiring::build`]): once for a
//! process, in every role, and before its background jobs start. An incident a worker makes then
//! tells people what one made over the API tells them, and an investigation a worker runs has
//! every tool the chat has.
//!
//! A feature set takes what it serves from here and installs nothing for the process itself: a
//! part added here is there in every role, and cannot be forgotten in one.

use std::fmt;
use std::sync::Arc;

use ou_ai::code_fix::live::CodeTaskLive;
use ou_ai::code_host_commits::CodeHostCommits;
use ou_ai::code_task::readiness::CodeFixReadiness;
use ou_ai::code_task::telemetry::TelemetryReads;
use ou_ai::code_task::{CodeTaskApiState, RepositoryReaders};
use ou_ai::code_webhooks::ProductNameSource;
use ou_ai::ProjectLlm;
use ou_analytics_api::in_process::AnalyticsReads;
use ou_analytics_api::AnalyticsApiState;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_billing::BillingProvider;
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::server_products::ServerProducts;
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use ou_domain_incidents::call_keypad::DomainKeypadAnswers;
use ou_domain_incidents::on_call_duty::DomainOnCallDuty;
use ou_domain_incidents::policy_runs::run_starter::RunTeller;
use ou_domain_incidents::responders::Responders;
use ou_domain_incidents::state::IncidentsDomainState;
use ou_domain_platform::ai_answers::DashboardAnswers;
use ou_domain_platform::data_security::actions::ask_ai::AskAiButtons;
use ou_domain_platform::data_security::ask_ai_reads::DataSecurityReads;
use ou_domain_platform::state::PlatformDomainState;
use ou_domain_platform::status_page_subscribers::NewSubscriberMessages;
use ou_frontend_host::spa::issues_free_custom_domain_certificates;
use ou_mcp::{SharedToolReads, StatusPageAddresses};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::{DashboardUrl, ReadinessCacheInvalidator, ScheduleRosterRefresher};
use ou_notifications::on_call_pages::OnCallPages;
use ou_notifications::workflow_approval::WorkflowApprovalPresses;
use ou_notifications::InstallationBrand;
use ou_runtime::StartupGate;
use ou_telemetry::inventory;
use ou_workflow::WorkflowEngine;

use super::ai_and_analytics::{
    analytics_state, build_ai_core, code_fix_readiness, code_host_commits, code_task_api_state,
    repository_readers, telemetry_reads, AiCore,
};
use super::{code_hosts_block_private_addresses, Composition, Context, WiredParts};
use crate::approval_inbox::WorkflowApprovals;
use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise::{EnterpriseBranding, EnterpriseContext};
use crate::incidents::{IncidentsParts, PublicNoteApprovers};
use crate::investigation_facts::{cloud_changes, ServerInvestigationFacts};
use crate::platform::PlatformFormFollowUpStateChangeNotifier;
use crate::AppFiles;

/// The shared parts' name in the report of what a process is wired with.
pub(super) const SHARED_WIRING: &str = "ou_app::features::shared_wiring (what the models' hooks, the background jobs and OneUptime AI reach, the same in every role)";

/// What the shared parts are made of: a composition's, or those of a [`Context`] its caller
/// made itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WiringParts<'a> {
    /// The role and its settings.
    pub(crate) config: &'a AppConfig,
    /// The environment.
    pub(crate) env: &'a EnvSource,
    /// The names in the environment.
    pub(crate) env_names: &'a [String],
    /// Where the image keeps the files the app serves.
    pub(crate) files: &'a AppFiles,
    /// The datastores.
    pub(crate) datastores: &'a Datastores,
    /// The database layer, whose relays the parts are handed to.
    pub(crate) database: &'a AppDatabase,
    /// The edition the server runs.
    pub(crate) edition: &'a Edition,
    /// The key the installation signs its tokens with.
    pub(crate) signing_key: &'a TokenSigningKey,
    /// Who a request is.
    pub(crate) auth: &'a Arc<PgAuthResolver>,
    /// The server's gate, which says when it stops.
    pub(crate) gate: &'a StartupGate,
}

impl<'a> WiringParts<'a> {
    /// `context`'s parts.
    pub(crate) fn of(context: &Context<'a>) -> Self {
        Self {
            config: context.config,
            env: context.env,
            env_names: context.env_names,
            files: context.files,
            datastores: context.datastores,
            database: context.database,
            edition: context.edition,
            signing_key: context.signing_key,
            auth: context.auth,
            gate: context.gate,
        }
    }

    /// `composition`'s parts, once its signing key is loaded and its resolver made.
    pub(crate) fn of_composition(
        composition: &'a Composition,
        signing_key: &'a TokenSigningKey,
        auth: &'a Arc<PgAuthResolver>,
    ) -> Self {
        Self {
            config: &composition.config,
            env: &composition.env,
            env_names: &composition.env_names,
            files: &composition.files,
            datastores: &composition.datastores,
            database: &composition.database,
            edition: &composition.edition,
            signing_key,
            auth,
            gate: &composition.gate,
        }
    }

    /// Who a request is, as the domains ask it.
    pub(crate) fn resolver(&self) -> Arc<dyn AuthResolver> {
        Arc::clone(self.auth) as Arc<dyn AuthResolver>
    }

    /// What the Enterprise module builds its parts on.
    pub(crate) fn enterprise(&self) -> EnterpriseContext<'a> {
        EnterpriseContext {
            config: self.config,
            env: self.env,
            datastores: self.datastores,
            signing_key: self.signing_key,
            database: self.database,
            auth: Some(self.auth),
            identity: None,
        }
    }

    /// The payment provider the projects are charged through, where the server has one.
    pub(crate) fn billing_provider(&self) -> Option<Arc<dyn BillingProvider>> {
        self.edition
            .module()
            .and_then(|module| module.billing_provider(&self.enterprise()))
            .or_else(|| self.database.billing_provider())
    }

    /// Where the dashboard is, for links.
    pub(crate) fn dashboard_url(&self) -> String {
        format!("{}/dashboard", self.config.base_url())
    }

    /// The name the installation goes by, when an Enterprise module can give it another.
    pub(crate) fn product_name(&self) -> Option<Arc<dyn ProductNameSource>> {
        self.edition.module().map(|module| {
            Arc::new(EnterpriseBranding(Arc::clone(module))) as Arc<dyn ProductNameSource>
        })
    }

    /// Whether the servers this one reaches for a project are reached with private addresses
    /// kept out ([`code_hosts_block_private_addresses`]).
    pub(crate) fn blocks_private_addresses(&self) -> bool {
        code_hosts_block_private_addresses(self.env, &mut Vec::new())
    }
}

/// What every role shares, made once for a process.
pub(crate) struct SharedWiring {
    /// The project's AI: its store, what its use is counted and billed with, and the service
    /// every model call goes through.
    pub(crate) ai: AiCore,
    /// Whether OneUptime AI can fix code in a project.
    pub(crate) code_fix_readiness: Arc<CodeFixReadiness>,
    /// What tells a code-fix run's open pages what it does.
    pub(crate) live: CodeTaskLive,
    /// The traces, logs and profiles OneUptime AI reads as the person it answers, or as
    /// OneUptime itself in a job.
    pub(crate) telemetry_reads: Arc<dyn TelemetryReads>,
    /// Code's tasks: what its routes serve, and what the jobs and OneUptime AI start one with.
    pub(crate) code_tasks: Arc<CodeTaskApiState>,
    /// What a repository's commits and pull requests are read with.
    pub(crate) code_commits: Arc<CodeHostCommits>,
    /// What repositories' files are read with.
    pub(crate) repository_readers: RepositoryReaders,
    /// The incidents domain's state, and what of it the rest of the server uses.
    pub(crate) incidents: IncidentsParts,
    /// The workflows' engine: what the jobs run them with, and what keeps and decides their
    /// requests for approval.
    pub(crate) workflow_engine: Arc<WorkflowEngine>,
    /// What decides a press of Approve or Dismiss on a workflow's request in a chat, as the
    /// approval inbox does.
    pub(crate) workflow_approvals: Arc<dyn WorkflowApprovalPresses>,
    /// The platform domain's state, and what it was built with.
    pub(crate) platform: Arc<PlatformDomainState>,
    /// What [`Self::platform`] was built with.
    pub(crate) platform_wiring: WiredParts,
    /// What was put in place, for the start-up log.
    pub(crate) report: WiredParts,
}

impl fmt::Debug for SharedWiring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedWiring")
            .field("report", &self.report)
            .finish_non_exhaustive()
    }
}

impl SharedWiring {
    /// Makes the parts and puts them where they are asked for: in the relays the models' hooks
    /// reach them through, and in the process-wide places OneUptime AI's tools, the emails and
    /// the inventories read. Nothing here waits for a datastore.
    pub(crate) fn build(parts: WiringParts<'_>) -> Self {
        set_own_branding_gate(parts.edition);
        set_installation_brand(parts.edition);
        configure_inventories(parts.env, parts.datastores);

        let ai = build_ai_core(parts);
        let project_llm = Arc::clone(&ai.ai_service) as Arc<dyn ProjectLlm>;
        let repository_readers = repository_readers(parts);
        let code_fix_readiness = code_fix_readiness(parts, &ai, repository_readers.clone());
        let live = CodeTaskLive::new(
            parts.datastores.postgres.clone(),
            parts.database.emitters().realtime,
        );
        let analytics = analytics_state(parts, parts.resolver());
        let telemetry_reads = telemetry_reads(Arc::clone(&analytics));
        let code_tasks = code_task_api_state(
            parts,
            &ai,
            &code_fix_readiness,
            &live,
            Arc::clone(&telemetry_reads),
        );
        let incidents = crate::incidents::build_state(
            parts,
            Arc::clone(&ai.ai_service),
            Arc::clone(&code_tasks),
        );
        let workflow_engine = crate::workflow::engine(parts, Arc::clone(&ai.ai_service));
        let workflow_approvals: Arc<dyn WorkflowApprovalPresses> = Arc::new(
            WorkflowApprovals::new(parts.database.service(), Arc::clone(&workflow_engine))
                .with_server_products(ou_db_pg::server_products::ServerProducts::from_env(
                    parts.database.service(),
                    parts.env,
                    &mut Vec::new(),
                )),
        );
        let (platform, platform_wiring) = crate::platform::build_state(
            parts,
            project_llm,
            Arc::clone(&code_tasks),
            incidents.public_note_approvals(),
            Arc::clone(&workflow_approvals),
            Arc::clone(&incidents.state) as Arc<dyn Responders>,
        );
        let mut wiring = Self {
            ai,
            code_fix_readiness,
            live,
            telemetry_reads,
            code_tasks,
            code_commits: Arc::new(code_host_commits(parts)),
            repository_readers,
            incidents,
            workflow_engine,
            workflow_approvals,
            platform,
            platform_wiring,
            report: Vec::new(),
        };
        wiring.report = wiring.hand_to_model_hooks(parts);
        wiring
            .report
            .extend(wiring.hand_to_ai_tools(parts, &analytics));
        wiring
    }

    /// Fills the relays through which the models' hooks, and the crates a domain cannot depend
    /// on, reach what is built after them. A relay keeps the first part it is given.
    fn hand_to_model_hooks(&self, parts: WiringParts<'_>) -> WiredParts {
        let database = parts.database;
        // A new incident's or alert's automatic investigation asks the project's AI service
        // whether today's AI budget still lets one be queued (`InvestigationQueue.enqueue`).
        database.set_project_llm(Arc::clone(&self.ai.ai_service) as Arc<dyn ProjectLlm>);
        // A balance somebody recharges by hand, or by saving Auto Recharge, is recharged by what
        // the messages and OneUptime AI ask when it is low.
        crate::balance_recharges::install(parts, &self.ai.billing);
        // Who a saved schedule or user override puts on call is told at once.
        database.set_schedule_change_teller(Arc::clone(&self.incidents.schedule_change_teller));
        // So is who a change of one layer, or somebody who leaves the project, puts on call.
        database
            .schedule_rosters()
            .fill(Arc::clone(&self.incidents.schedule_rosters) as Arc<dyn ScheduleRosterRefresher>);
        // Server-wide phone/push policy switches clear cached on-call readiness answers at once
        // (#13518, #21210).
        database
            .readiness_cache()
            .fill(Arc::new(IncidentsReadinessCacheClearer(Arc::clone(
                &self.incidents.state,
            ))));
        // A public note waiting for a team's approval asks the people the team has now.
        database
            .public_note_approvers()
            .fill(Arc::new(PublicNoteApprovers(Arc::clone(
                &self.incidents.schedule_change_teller,
            ))));
        // Every page's start, wait and end is told on its record's feed, whoever wrote it: a key
        // pressed on a phone, a monitor's take-over, OneUptime AI. A run that is due pages its
        // first level at once, on whichever server it was written.
        database.on_call_run_feed().fill(Arc::new(RunTeller::new(
            self.incidents.paging_feed.clone(),
            Arc::clone(&self.incidents.run_starter),
        )));
        database.set_run_starter(Arc::clone(&self.incidents.run_starter));
        // A provider's report of a page it could not deliver may leave an on-call level nobody
        // can be reached at: its run moves on at once.
        database.set_undelivered_levels(Arc::clone(&self.incidents.undelivered_levels));
        // A key pressed on another provider's call is answered as one pressed on Twilio's.
        database
            .keypad_answers()
            .fill(Arc::new(DomainKeypadAnswers::new(Arc::clone(
                &self.incidents.state,
            ))));
        // An incoming call to an on-call schedule rings whom a page to it reaches.
        database.on_call_duty().fill(Arc::new(DomainOnCallDuty::new(
            Arc::clone(&self.incidents.state.oncall_store),
            Arc::clone(&self.incidents.state.clock),
        )));
        // Somebody who pages people from a chat pages them as any other page does.
        database
            .on_call_pages()
            .fill(Arc::clone(&self.incidents.on_call_pages) as Arc<dyn OnCallPages>);
        // A deleted call takes back through it what was posted of its transcript.
        database.set_call_transcripts(self.incidents.call_transcripts.clone());
        // A status page subscriber the team creates is sent its confirmation or welcome, as a
        // visitor's sign-up is (`onCreateSuccess`).
        database
            .status_page_subscriber_messages()
            .fill(Arc::new(NewSubscriberMessages::new(Arc::clone(
                &self.platform,
            ))));
        // Whoever follows a form's request is told of its record's new state.
        database.form_follow_up_state_changes().fill(Arc::new(
            PlatformFormFollowUpStateChangeNotifier(Arc::clone(&self.platform)),
        ));
        // A new private user's invitation is sent and counted as the identity routes send a
        // private user's links.
        database
            .private_user_invitations()
            .fill(crate::identity::private_user_invitations(parts));
        database.filled_relays()
    }

    /// Installs what OneUptime AI's tools reach outside `ou-ai`, in the chat, over MCP and in
    /// the investigations and runbook steps the background jobs run. The telemetry they share
    /// with the MCP server is read with `analytics`.
    fn hand_to_ai_tools(
        &self,
        parts: WiringParts<'_>,
        analytics: &AnalyticsApiState,
    ) -> WiredParts {
        crate::cloud_live_reads::install_from_env(parts.env, parts.datastores);
        // How long an incident waited for its analysis is written with its other metrics.
        if let Some(metrics) = parts.database.metrics_behind() {
            ou_ai::analysis_metrics::install_analysis_metrics(Arc::new(metrics));
        }
        ou_ai::change_code::install_code_host_commits(Arc::clone(&self.code_commits));
        ou_ai::code_reads::install_repository_readers(Arc::new(self.repository_readers.clone()));
        ou_ai::investigation_facts::install_investigation_facts(Arc::new(
            ServerInvestigationFacts {
                service: parts.database.service(),
                pool: parts.datastores.postgres.clone(),
                clickhouse: parts.datastores.clickhouse.clone(),
                clouds: cloud_changes(parts.env, parts.datastores),
            },
        ));
        ou_ai::remediation::install_record_feeds(RecordFeeds::new(
            DashboardUrl::from_env(parts.env),
            Arc::new(parts.database.workspace_messaging()),
        ));
        ou_ai::incidents_tool_reads::install_incidents_tool_reader(Arc::new(
            IncidentsAiToolReader::new(Arc::clone(&self.incidents.state)),
        ));
        ou_ai::data_security_actions::install_data_security_buttons(Arc::new(AskAiButtons::new(
            Arc::clone(&self.platform),
        )));
        // What is wrong with the setting is said where the server's own switch reads it.
        let products =
            ServerProducts::from_env(parts.database.service(), parts.env, &mut Vec::new());
        let telemetry = AnalyticsReads::of(analytics, &parts.datastores.postgres);
        let status_pages = StatusPageAddresses::new(
            &parts.config.base_url(),
            issues_free_custom_domain_certificates(parts.env),
        );
        ou_ai::shared_tool_reads::install_shared_tool_reader(Arc::new(
            SharedToolReads::of(products.clone())
                .with_telemetry(telemetry)
                .with_status_pages(status_pages)
                .with_reads_of(Arc::new(DataSecurityReads::of(products)))
                .with_platform(Arc::new(DashboardAnswers)),
        ));
        crate::mcp_docs::install_for_ask_ai(&parts.files.app());
        ou_ai::code_changes::install_code_changes(&self.code_tasks);
        vec![
            (
                "reads_clouds_live",
                ou_ai::cloud_live_read::installed_cloud_live_reader().is_some(),
            ),
            (
                "reads_code_host_commits",
                ou_ai::change_code::installed_code_host_commits().is_some(),
            ),
            (
                "reads_repositories",
                ou_ai::code_reads::installed_repository_readers().is_some(),
            ),
            (
                "tells_investigations",
                ou_ai::investigation_facts::installed_investigation_facts().is_some(),
            ),
            (
                "tells_record_feeds",
                ou_ai::remediation::is_record_feeds_installed(),
            ),
            (
                "reads_setup_health",
                ou_ai::incidents_tool_reads::installed_incidents_tool_reader().is_some(),
            ),
            (
                "reads_docs",
                ou_ai::docs_tool_reads::installed_docs_tool_reader().is_some(),
            ),
            (
                "writes_code",
                ou_ai::code_changes::is_code_changes_installed(),
            ),
            (
                "presses_data_security_buttons",
                ou_ai::data_security_actions::data_security_buttons().is_some(),
            ),
            (
                "shares_mcp_reads",
                ou_ai::shared_tool_reads::installed_shared_tool_reader().is_some(),
            ),
        ]
    }
}

/// Lets an email show the installation's own name and logo only while its license allows it.
/// The Enterprise module is asked for every email, so a license that ends, or is renewed, counts
/// at once; the Community Edition has none, and its emails keep OneUptime's.
fn set_own_branding_gate(edition: &Edition) {
    let module = edition.module().map(Arc::clone);
    ou_notifications::set_own_branding_gate(Arc::new(move || {
        module
            .as_ref()
            .is_some_and(|module| module.may_show_own_branding())
    }));
}

/// Has the text messages, calls and push messages, the chat apps and the pages a message links to
/// name the installation as its license allows it to. The Enterprise module is asked each time;
/// the Community Edition has none, and goes by OneUptime's name.
fn set_installation_brand(edition: &Edition) {
    let module = edition.module().map(Arc::clone);
    ou_notifications::set_installation_brand(Arc::new(move || {
        let branding = module
            .as_ref()
            .and_then(|module| module.held_product_branding())
            .unwrap_or_default()
            .sanitized();
        InstallationBrand {
            product_name: branding.product_name,
            logo_url: branding.logo_url,
            icon_url: branding.favicon_url,
        }
    }));
}

/// Clears `IncidentsDomainState::readiness_cache` when server-wide notification settings change
/// in `GlobalConfig` (`#13518`, `#21210`).
#[derive(Debug)]
struct IncidentsReadinessCacheClearer(Arc<IncidentsDomainState>);

impl ReadinessCacheInvalidator for IncidentsReadinessCacheClearer {
    fn clear_readiness_cache(&self, project_id: Option<&str>) {
        self.0.clear_readiness_cache(project_id);
    }
}

/// The inventories' settings and the server's cache, which a worker reads too: its reads of a
/// connected cloud account stop adding resources at `CLOUD_RESOURCE_AUTO_CREATE_BUDGET`, and
/// write what a resource says of itself when it changed since any process wrote it last.
fn configure_inventories(env: &EnvSource, datastores: &Datastores) {
    inventory::settings::configure(inventory::settings::InventorySettings::from_env(env));
    ou_telemetry::server_cache::configure(datastores.server_cache());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::TestServer;
    use inventory::heartbeat::{write_extras, HOST};
    use ou_cache::CacheBackend;

    /// That a host was written a moment ago is kept in the server's cache: in its own process,
    /// and not nowhere, on a server without `VALKEY_HOST` (#17502).
    #[tokio::test]
    async fn a_server_without_valkey_hands_its_own_cache_to_the_inventories(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some(server) = TestServer::start(&[]).await? else {
            return Ok(());
        };
        let parts = server.parts();
        assert!(parts.datastores.cache.is_none());
        let _wiring = SharedWiring::build(parts);

        // Only of a host that has a row is it kept that it was written.
        let host: uuid::Uuid = sqlx::query_scalar(
            r#"WITH "acme" AS (
                   INSERT INTO "Project" (version, name, slug)
                   VALUES (1, 'Acme', 'acme') RETURNING "_id"
               )
               INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
               SELECT 1, "_id", 'web-01', 'web-01', 'web-01' FROM "acme"
               RETURNING "_id""#,
        )
        .fetch_one(&server.pool)
        .await?;
        let is_written = write_extras(&server.pool, &HOST, &host.to_string(), &Vec::new()).await;
        assert!(is_written);
        let kept = parts
            .datastores
            .local_cache
            .get(&format!("{}-{host}", HOST.cache_namespace))
            .await?;
        assert!(kept.is_some());
        Ok(())
    }
}
