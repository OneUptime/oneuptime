//! Shared AI startup backends and `AppDatabase` model-hook relay wiring for role-split pods
//! (`A5-T8-01`).
//!
//! Role-split worker deployments (`AppRole::Worker` = `[Workers, Workflow, Runbook]`,
//! `AppRole::CriticalWorker` = `[Workers]`) do not mount `BaseApi` or `Identity`. Installing
//! the 9 process-wide `OnceLock` AI startup backends and populating the 6 `AppDatabase`
//! model-hook relays here during [`Composition::mount`] — before background workers start —
//! ensures AI Investigations, Runbook/Workflow AI steps, remediation feeds, and worker-triggered
//! model hooks behave identically to all-in-one deployments.

use std::collections::BTreeSet;
use std::sync::Arc;

use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_host_commits::CodeHostCommits;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_config::FeatureSet;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::DashboardUrl;

use crate::incidents::IncidentsStateParts;
use crate::platform::PlatformStateParts;

use super::{code_hosts_block_private_addresses, code_tasks_for_jobs, github_app, Composition};

/// Returns `true` whenever the active role enables a feature set that runs AI pipelines,
/// background workers, workflows, runbooks, or domain model hooks.
pub(super) fn needs_shared_wiring(enabled_features: &BTreeSet<FeatureSet>) -> bool {
    enabled_features.iter().any(|feature| {
        matches!(
            feature,
            FeatureSet::Workers
                | FeatureSet::Workflow
                | FeatureSet::Runbook
                | FeatureSet::BaseApi
                | FeatureSet::Identity
        )
    })
}

/// Installs all 9 process-wide `ou-ai` `OnceLock` startup backends and fills all 6 `AppDatabase`
/// model-hook relays before background jobs start.
pub(super) fn install(
    composition: &Composition,
    signing_key: &TokenSigningKey,
    auth: &Arc<PgAuthResolver>,
    ai_service: &Arc<ou_ai::AiService>,
) -> Result<(), String> {
    let resolver: Arc<dyn AuthResolver> = Arc::clone(auth) as Arc<dyn AuthResolver>;
    let mut warnings = Vec::new();
    let block_private = code_hosts_block_private_addresses(&composition.env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let gh_app = github_app(&composition.env).map(Arc::new);

    // 1. Cloud live reads (`ou_ai::cloud_live_read::install_cloud_live_reader`).
    crate::cloud_live_reads::install_from_env(&composition.env, &composition.datastores);

    // 2. Code-host commit reader (`ou_ai::change_code::install_code_host_commits`).
    let mut code_commits = CodeHostCommits::new(composition.database.service()).with_code_hosts(
        CodeHosts::guarded(composition.database.service(), block_private),
    );
    if let Some(app) = &gh_app {
        code_commits = code_commits.with_github_app(Arc::clone(app));
    }
    ou_ai::change_code::install_code_host_commits(Arc::new(code_commits));

    // 3. Repository file readers (`ou_ai::code_reads::install_repository_readers`).
    let mut repo_readers =
        ou_ai::code_task::RepositoryReaders::new(composition.database.service()).with_code_hosts(
            CodeHosts::guarded(composition.database.service(), block_private),
        );
    if let Some(app) = &gh_app {
        repo_readers = repo_readers.with_github_app(Arc::clone(app));
    }
    ou_ai::code_reads::install_repository_readers(Arc::new(repo_readers));

    // 4. Remediation & covered-alert RecordFeeds (`ou_ai::remediation::install_record_feeds`).
    ou_ai::remediation::install_record_feeds(RecordFeeds::new(
        DashboardUrl::from_env(&composition.env),
        Arc::new(composition.database.workspace_messaging()),
    ));

    // 5-8. Docs reader, chat code writes, Data Security cloud responder & proposal executor.
    let telemetry = crate::workers::insight_scan_telemetry(composition, Arc::clone(&resolver));
    let code_tasks = code_tasks_for_jobs(
        composition,
        Arc::clone(&resolver),
        signing_key,
        telemetry,
        Arc::clone(ai_service) as Arc<dyn ou_ai::ProjectLlm>,
    );
    crate::ai_startup_backends::install_ai_toolbox_backends_with_data_security(
        &composition.files.app(),
        composition.datastores.postgres.clone(),
        composition.database.service(),
        Some(composition.datastores.clickhouse.clone()),
        Some(Arc::clone(&code_tasks)),
        &composition.env,
        block_private,
        gh_app,
    );

    // 9. Incidents domain state: installs `ou_ai::incidents_tool_reads` and fills
    //    `schedule_change_teller`, `keypad_answers`, `call_transcripts`, `on_call_run_feed`,
    //    and `undelivered_levels` relays on `AppDatabase`.
    let _incidents_state = crate::incidents::build_state_from_parts(IncidentsStateParts {
        config: &composition.config,
        env: &composition.env,
        env_names: &composition.env_names,
        datastores: &composition.datastores,
        database: &composition.database,
        edition: &composition.edition,
        signing_key,
        auth: Arc::clone(&resolver),
        ai_service: Arc::clone(ai_service),
    })
    .map_err(|err| format!("failed to wire shared incidents backends and relays: {err}"))?;

    // 10. Platform domain state: fills `status_page_subscriber_messages` and
    //     `form_follow_up_state_changes` relays on `AppDatabase`.
    let _platform_state = crate::platform::build_state_from_parts(PlatformStateParts {
        config: &composition.config,
        env: &composition.env,
        datastores: &composition.datastores,
        database: &composition.database,
        edition: &composition.edition,
        signing_key,
        auth: resolver,
        cache: composition.datastores.app_cache(),
        project_llm: Some(Arc::clone(ai_service) as Arc<dyn ou_ai::ProjectLlm>),
        code_tasks: Some(code_tasks),
    });

    // 11. Identity private user invitations relay (`private_user_invitations`).
    crate::identity::fill_private_user_invitations(
        &composition.config,
        &composition.env,
        &composition.datastores,
        &composition.database,
        &composition.edition,
        signing_key,
        auth,
    );

    Ok(())
}
