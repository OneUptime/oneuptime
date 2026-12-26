//! The core domain routes (`ou_domain_core`): projects, teams, users, global
//! configuration, files, custom domains, monitors, probes, network inventory,
//! and `/ip-whitelist`, backed by `PgCoreStore` on PostgreSQL, `AppCache`
//! (Valkey in HA mode, [`ou_cache::LocalCacheBackend`] in single-node mode) for
//! `CacheReauthenticationStore`, `CacheChallengeStore`, `CacheRateLimitStore`,
//! `DistributedLock`, and atomic GitHub connect states, and the real
//! `NotificationAccountMailer`.

use std::sync::Arc;

use axum::Router;
use ou_admin::certificates::EncryptionSecrets;
use ou_ai::{AiService, ClosedLoopEventPublisher};
use ou_auth::HttpProtocol;
use ou_base_api::AuthResolver;
use ou_billing::BillingProvider;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock};
use ou_config::{AppConfig, ConfigWarning, EnvSource};
use ou_domain_core::server_config::CoreLimits;
use ou_domain_core::state::{CoreDomainConfig, CoreDomainState};
use ou_domain_core::{build_router_without_webauthn, PgCoreStore, ServerSettings};
use ou_domain_incidents::readiness::DomainPagingMethods;
use ou_domain_incidents::setup_health::DomainSetupFindings;
use ou_domain_incidents::state::IncidentsDomainState;
use ou_frontend_host::acme::{AcmeOrderExecutor, PgAcmeStorage};
use ou_frontend_host::dns01;
use ou_frontend_host::tls::{AcmeChallengeStore, AcmeConfig, TlsError, DEFAULT_ACME_DIRECTORY_URL};
use ou_notifications::paging_methods::PagingMethods;
use ou_notifications::setup_findings::SetupFindings;
use sqlx::PgPool;

use crate::custom_domain_certificates::CertificateParts;
use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise;
use crate::features::{Context, WiredParts};
use crate::import_query::LiveImportQueryConverter;
use crate::keys;

/// Builds [`CoreDomainConfig`] from `config` and `env` as Node's core APIs
/// read their environment ([`CoreDomainConfig::for_server`]), with the
/// host, protocol and version this server runs as. What is wrong with the
/// settings only these routes read is said once, as the server starts
/// ([`setting_warnings`]): this runs for each part of the server that serves
/// them.
pub fn config(app: &AppConfig, env: &EnvSource) -> CoreDomainConfig {
    let server = ServerSettings {
        encryption_secret: keys::encryption_secret(env),
    };
    let config = CoreDomainConfig::for_server(server, env, &mut Vec::new());
    CoreDomainConfig {
        host: app.host.clone(),
        http_protocol: if app.http_protocol == "https" {
            HttpProtocol::Https
        } else {
            HttpProtocol::Http
        },
        server_version: env.app_version(),
        ..config
    }
}

/// What is wrong with the settings only the core routes read
/// (`NOTIFICATION_VERIFICATION_*`, `ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`),
/// in Node's words. The rest of [`config`]'s settings are said where the
/// server reads them first.
pub fn setting_warnings(env: &EnvSource) -> Vec<ConfigWarning> {
    let mut warnings = Vec::new();
    CoreLimits::from_env(env, &mut warnings);
    warnings
}

/// Builds the shared [`CoreDomainState`] on PostgreSQL (`PgCoreStore`) and
/// `cache` (`CacheReauthenticationStore`, `CacheChallengeStore`,
/// `CacheRateLimitStore`, `DistributedLock`, and atomic GitHub connect states),
/// wired with the real `NotificationAccountMailer`.
pub fn state<C>(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
) -> Arc<CoreDomainState>
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    state_with_providers(
        app, env, datastores, database, edition, auth, cache, None, None, None, None,
    )
}

/// Builds [`CoreDomainState`] wired with optional live Enterprise [`BillingProvider`]
/// (`#13892`) and [`AiService`]-backed [`LiveImportQueryConverter`] (`#14036`). `events` is
/// told of each failing CI of OneUptime AI's pull requests. For the state the routes are
/// mounted on, `token_signing_key` is the installation's token signing key: what the Custom
/// Domains routes check, order and reissue certificates with
/// ([`crate::custom_domain_certificates`]) signs its own requests with it.
#[allow(clippy::too_many_arguments)]
pub fn state_with_providers<C>(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    ai_service: Option<Arc<AiService>>,
    events: Option<Arc<dyn ClosedLoopEventPublisher>>,
    token_signing_key: Option<&str>,
) -> Arc<CoreDomainState>
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    Arc::new(core_state(CoreStateInputs {
        app,
        env,
        datastores,
        database,
        edition,
        auth,
        cache,
        billing_provider,
        ai_service,
        events,
        token_signing_key,
    }))
}

struct CoreStateInputs<'a, C> {
    app: &'a AppConfig,
    env: &'a EnvSource,
    datastores: &'a Datastores,
    database: &'a AppDatabase,
    edition: &'a Edition,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    ai_service: Option<Arc<AiService>>,
    events: Option<Arc<dyn ClosedLoopEventPublisher>>,
    token_signing_key: Option<&'a str>,
}

/// [`state_with_providers`]'s state before it is shared, for a caller that wires one more
/// part into it first.
fn core_state<C>(inputs: CoreStateInputs<'_, C>) -> CoreDomainState
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    let CoreStateInputs {
        app,
        env,
        datastores,
        database,
        edition,
        auth,
        cache,
        billing_provider,
        ai_service,
        events,
        token_signing_key,
    } = inputs;
    let encryption_secret = keys::encryption_secret(env);
    let previous = env.previous_encryption_secret();
    let mut store = PgCoreStore::new(datastores.postgres.clone())
        .with_encryption_secret(&encryption_secret)
        .with_previous_encryption_secret(previous.as_deref())
        .with_env(env)
        .with_rehash_on_use(database.rehash_on_use())
        .with_access_changes(Arc::new(database.access_changes()))
        .with_records(database.service())
        .with_atomic_cache(Arc::clone(&cache));
    if let Some(audit) = enterprise::audit_log_recorder(edition.module(), datastores) {
        store = store.with_audit_emitter(audit);
    }
    let mut core = CoreDomainState::with_refusing_providers(
        config(app, env),
        auth,
        Arc::new(store),
        Arc::clone(&cache),
        env,
    );
    core.records = Some(database.service());
    core.monitor_locks = datastores.lock_while_away_too();
    core.custom_domains = token_signing_key.map(|key| {
        CertificateParts {
            env,
            pool: datastores.postgres.clone(),
            service: database.service(),
            cache: Arc::clone(&cache) as Arc<dyn CacheBackend>,
            counters: Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
        }
        .services(key)
    });
    let ci_repairs = crate::code_webhooks::ci_repairs(
        env,
        datastores,
        database,
        Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
        ai_service.clone(),
        events,
    );
    let cache_backend: Arc<dyn CacheBackend> = cache;
    core.code_webhooks = Some(crate::code_webhooks::live(
        app,
        env,
        datastores,
        database,
        edition,
        Arc::clone(&cache_backend),
        ci_repairs,
    ));
    let mail = Arc::new(crate::mail::mail_service(
        app,
        env,
        database,
        Some(Arc::clone(&cache_backend)),
    ));
    core.savings_mail = Some(Arc::clone(&mail));
    core.mail = Some(mail);
    // Which Enterprise features work now (Node's `isFeatureActive`): by the
    // license once the Enterprise module hands it over; none without one.
    core.enterprise_features = crate::licensing::server_features(
        edition.is_enterprise(),
        crate::billing_enabled(env),
        database.licensing(),
    );
    // Enterprise seat limits apply to every new user created via core routes (#16133).
    core = core.with_seat_limit_checker(Arc::new(crate::identity::LicensingRelaySeatLimitChecker(
        database.licensing(),
    )));
    core.account_mailer =
        crate::mail::account_mailer(app, env, database, Some(Arc::clone(&cache_backend)));
    core.server_alert_tests =
        server_alert_tests(app, env, datastores, database, edition, cache_backend);
    core.billing_provider = billing_provider;
    core.balance_recharges = database.balance_recharges();
    core.saas_analytics = database.saas_analytics();
    // A marketplace-billed project's plan change is told to the Enterprise Edition's
    // marketplace billing, as Node's `ProjectService` told `getProjectBillingHooks`.
    core.project_billing_hooks = enterprise::project_billing_hooks(edition.module());
    // The routes that end a membership build the person's permissions again through the
    // relay the membership's own hooks use, filled with the server's resolver.
    core.permissions = database.permissions();
    if let Some(ai) = ai_service {
        core.ai_converter = Arc::new(LiveImportQueryConverter::new(ai));
    }
    core
}

/// The server setup checklist as OneUptime Health reads it (`server-setup`):
/// through the core routes' own store on PostgreSQL, settings, Enterprise
/// features and the Outage Notifications card's reader, as
/// `GET /global-config/setup-checklist` answers it.
pub(crate) fn server_setup_source(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    cache: Arc<dyn CacheBackend>,
) -> Arc<dyn ou_admin::server_setup::ServerSetupSource> {
    let encryption_secret = keys::encryption_secret(env);
    let previous = env.previous_encryption_secret();
    let store = PgCoreStore::new(datastores.postgres.clone())
        .with_encryption_secret(&encryption_secret)
        .with_previous_encryption_secret(previous.as_deref())
        .with_env(env)
        .with_rehash_on_use(database.rehash_on_use());
    Arc::new(ou_domain_core::setup_checklist::HealthServerSetup::new(
        Arc::new(store),
        config(app, env),
        crate::licensing::server_features(
            edition.is_enterprise(),
            crate::billing_enabled(env),
            database.licensing(),
        ),
        server_alert_tests(app, env, datastores, database, edition, cache),
        &env.get_non_empty("SERVER_PRODUCTS").unwrap_or_default(),
    ))
}

/// The Outage Notifications card's tests, sent as the Workers' outage
/// notifications are: through the server's own push, SMS and email, and to
/// the alert destinations.
fn server_alert_tests(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    cache: Arc<dyn CacheBackend>,
) -> Arc<dyn ou_workers::executors::server_alert_test::ServerAlertTests> {
    let mail_service = Arc::new(crate::mail::mail_service(
        app,
        env,
        database,
        Some(Arc::clone(&cache)),
    ));
    let deps =
        ou_workers::ExecutorDeps::new(datastores.postgres.clone(), database.service(), cache)
            .with_env(env.clone())
            .with_billing_enabled(crate::billing_enabled(env))
            .with_enterprise_edition(edition.is_enterprise())
            .with_enterprise_features(crate::licensing::server_features(
                edition.is_enterprise(),
                crate::billing_enabled(env),
                database.licensing(),
            ))
            .with_mail_service(mail_service)
            .with_trial_gate(database.trial_gate());
    Arc::new(ou_workers::executors::server_alert_test::LiveServerAlertTests::new(deps))
}

/// Builds `ou-domain-core`'s Axum router for the composed app, leaving
/// `/api/user-webauthn/*` to `ou-auth`'s real passkey registration routes.
pub fn router<C>(context: &Context<'_>, auth: Arc<dyn AuthResolver>, cache: Arc<C>) -> Router
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    router_with_providers(context, auth, cache, None, None, None, None).0
}

/// Builds `ou-domain-core`'s Axum router wired with optional live
/// [`BillingProvider`] (`#13892`), [`AiService`] (`#14036`), Code's tasks, which a
/// saving's pull request starts (#14929), and the incidents domain, whose On-Call Readiness
/// says whether somebody can be paged and whose Setup Health says why a step of Home's
/// checklist is still open, and says what its state was built with
/// ([`CoreDomainState::wiring`]).
pub fn router_with_providers<C>(
    context: &Context<'_>,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    ai_service: Option<Arc<AiService>>,
    code_tasks: Option<Arc<ou_ai::code_task::CodeTaskApiState>>,
    incidents: Option<&Arc<IncidentsDomainState>>,
) -> (Router, WiredParts)
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    let mut state = core_state(CoreStateInputs {
        app: context.config,
        env: context.env,
        datastores: context.datastores,
        database: context.database,
        edition: context.edition,
        auth,
        cache,
        billing_provider,
        ai_service,
        events: context
            .mcp_broadcaster
            .map(|broadcaster| crate::ai_events::publisher(Arc::clone(broadcaster))),
        token_signing_key: Some(context.signing_key.active_key()),
    });
    state.cloud_savings_code_tasks = code_tasks.map(|code| {
        Arc::new(crate::savings_code_tasks::SavingsCode(code))
            as Arc<dyn ou_domain_core::cloud_savings::code_fix::SavingsCodeTasks>
    });
    state.paging_methods = incidents.map(|incidents| {
        let store = Arc::clone(&incidents.oncall_store);
        Arc::new(DomainPagingMethods::new(store)) as Arc<dyn PagingMethods>
    });
    state.setup_findings = incidents.map(|incidents| {
        Arc::new(DomainSetupFindings::new(Arc::clone(incidents))) as Arc<dyn SetupFindings>
    });
    let state = Arc::new(state);
    let wiring = state.wiring();
    (build_router_without_webauthn(state), wiring)
}

/// Where Let's Encrypt writes about a certificate: `LETS_ENCRYPT_NOTIFICATION_EMAIL`, or
/// `ACME_EMAIL`. An address at a domain that exists for examples only, such as the
/// `notifications@example.com` the Settings Reference used to give as the default, is left out:
/// Let's Encrypt refuses an account with it, and takes one without any.
fn certificate_contact_email(env: &EnvSource) -> Option<String> {
    let email = env
        .get_non_empty("LETS_ENCRYPT_NOTIFICATION_EMAIL")
        .or_else(|| env.get_non_empty("ACME_EMAIL"))?;
    let domain = email.rsplit('@').next().unwrap_or_default().to_lowercase();
    let is_example = ["example.com", "example.net", "example.org"]
        .iter()
        .any(|example| domain == *example || domain.ends_with(&format!(".{example}")));
    (!is_example).then_some(email)
}

/// Builds [`AcmeConfig`] from the installation's environment (`ACME_DIRECTORY_URL`,
/// `LETS_ENCRYPT_NOTIFICATION_EMAIL` / `ACME_EMAIL`, `ACME_EAB_KID`, `ACME_EAB_HMAC_KEY`).
pub(crate) fn acme_config_from_env(env: &EnvSource) -> AcmeConfig {
    AcmeConfig {
        directory_url: env
            .get_non_empty("ACME_DIRECTORY_URL")
            .unwrap_or_else(|| DEFAULT_ACME_DIRECTORY_URL.to_string()),
        contact_email: certificate_contact_email(env),
        eab_kid: env.get_non_empty("ACME_EAB_KID"),
        eab_hmac_key: env.get_non_empty("ACME_EAB_HMAC_KEY"),
    }
}

/// What Node answered when it would order no free certificate: no account key
/// set, and nothing set that has OneUptime make one
/// (`getOrCreateAcmeAccountKeyInBase64`).
pub(crate) const FREE_CERTIFICATES_REFUSAL: &str = "No Let's Encrypt account key found in environment variables. Set CUSTOM_DOMAIN_CERTIFICATES=letsencrypt (letsEncrypt.enabled: true in the Helm chart) to have OneUptime create one, or set LETS_ENCRYPT_ACCOUNT_KEY.";

/// `CUSTOM_DOMAIN_CERTIFICATES`' value that turns free certificates on
/// (`LETS_ENCRYPT_CUSTOM_DOMAIN_CERTIFICATES`).
const LETS_ENCRYPT_CUSTOM_DOMAIN_CERTIFICATES: &str = "letsencrypt";

/// Why this server orders no certificate from Let's Encrypt, as Node refused
/// to (`getOrCreateAcmeAccountKeyInBase64`): no `LETS_ENCRYPT_ACCOUNT_KEY`,
/// `PROVISION_SSL` not exactly `true` (`ProvisionSsl`), and
/// `CUSTOM_DOMAIN_CERTIFICATES` not `letsencrypt`, trimmed and in any case
/// (`CustomDomainCertificatesFromLetsEncrypt`). `None` when it orders them.
pub(crate) fn free_certificates_refusal(env: &EnvSource) -> Option<String> {
    let mut warnings = Vec::new();
    let has_account_key = env.get_non_empty("LETS_ENCRYPT_ACCOUNT_KEY").is_some();
    let provisions_ssl = env.parse_switch("PROVISION_SSL", false, true, &mut warnings);
    let from_lets_encrypt = env.parse_enum(
        "CUSTOM_DOMAIN_CERTIFICATES",
        &[LETS_ENCRYPT_CUSTOM_DOMAIN_CERTIFICATES],
        "",
        &mut warnings,
    ) == LETS_ENCRYPT_CUSTOM_DOMAIN_CERTIFICATES;
    (!has_account_key && !provisions_ssl && !from_lets_encrypt)
        .then(|| FREE_CERTIFICATES_REFUSAL.to_string())
}

/// The store of the Let's Encrypt certificates and of the account key,
/// `"AcmeCertificate"`, its private keys kept encrypted with
/// `ENCRYPTION_SECRET` as Node kept them (`ENCRYPTION_SECRET_PREVIOUS` read
/// too during a rotation).
pub(crate) fn acme_storage(pool: PgPool, env: &EnvSource) -> PgAcmeStorage {
    PgAcmeStorage::new(
        pool,
        EncryptionSecrets::new(
            keys::encryption_secret(env),
            env.previous_encryption_secret(),
        ),
    )
}

/// Builds an [`AcmeOrderExecutor`] configured from `env`, or says why no
/// order may be placed: [`free_certificates_refusal`], or a setting the
/// order cannot be made with. Nothing reaches the CA then.
///
/// Orders are signed with `LETS_ENCRYPT_ACCOUNT_KEY`'s key when it is set,
/// read as Node read it: a private key's PEM encoded in base64, or the PEM
/// itself. Else with the key [`acme_storage`] keeps, made the first time.
///
/// When `allow_dns01` is `true` (used only for the primary `HOST` certificate),
/// honors `ACME_DNS_PROVIDER`; custom-domain orders always pass `false` and
/// verify via HTTP-01 stored in PostgreSQL `"AcmeChallenge"`.
pub(crate) fn build_acme_executor(
    env: &EnvSource,
    allow_dns01: bool,
) -> Result<AcmeOrderExecutor, String> {
    if let Some(refusal) = free_certificates_refusal(env) {
        return Err(refusal);
    }
    let config = acme_config_from_env(env);
    let dns_provider = if allow_dns01 {
        dns01::read_provider(env)?
    } else {
        None
    };

    let account_key = env.get_non_empty("LETS_ENCRYPT_ACCOUNT_KEY");
    AcmeOrderExecutor::new(config, AcmeChallengeStore::new(), dns_provider)
        .and_then(|executor| executor.with_account_key_setting(account_key.as_deref()))
        .map_err(|err| match err {
            // A setting's own sentence, which says what to change.
            TlsError::Acme(sentence) => sentence,
            other => other.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_frontend_host::acme::{
        generate_p256_key_pair_pem, ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE,
    };
    use ou_frontend_host::testing::lets_encrypt_account_key_setting;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    /// The core routes' config of a server whose environment is `pairs`.
    fn core_config(pairs: &[(&str, &str)]) -> Result<CoreDomainConfig, ou_config::ConfigError> {
        let env = env(pairs);
        let app = AppConfig::from_env(&env, None, None)?;
        Ok(config(&app, &env))
    }

    #[test]
    fn the_verification_codes_and_the_free_plan_follow_their_settings(
    ) -> Result<(), ou_config::ConfigError> {
        // As Node shipped them when nothing is set.
        let unset = core_config(&[])?;
        assert_eq!(
            (
                unset.verification_code_expiry_minutes,
                unset.verification_max_attempts,
                unset.verification_resend_cooldown_seconds,
                unset.free_plan_active_monitor_limit,
            ),
            (15, 5, 60, 10)
        );
        assert!(setting_warnings(&env(&[])).is_empty());

        // As set, as the routes that verify a person's methods and count a
        // project's monitors read them (#14955).
        let set = [
            ("NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES", "30"),
            ("NOTIFICATION_VERIFICATION_MAX_ATTEMPTS", "3"),
            ("NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS", "120"),
            ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", " 2 "),
        ];
        let configured = core_config(&set)?;
        assert_eq!(
            (
                configured.verification_code_expiry_minutes,
                configured.verification_max_attempts,
                configured.verification_resend_cooldown_seconds,
                configured.free_plan_active_monitor_limit,
            ),
            (30, 3, 120, 2)
        );
        // The platform's routes hold a project to the same count.
        assert_eq!(
            ou_domain_platform::state::free_plan_active_monitor_limit_from_env(&env(&set)),
            2
        );

        // A value Node would not take is the default, said once at start in Node's words.
        let wrong = [
            ("NOTIFICATION_VERIFICATION_MAX_ATTEMPTS", "0"),
            ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "ten"),
        ];
        let defaulted = core_config(&wrong)?;
        assert_eq!(
            (
                defaulted.verification_max_attempts,
                defaulted.free_plan_active_monitor_limit
            ),
            (5, 10)
        );
        assert_eq!(
            ou_domain_platform::state::free_plan_active_monitor_limit_from_env(&env(&wrong)),
            10
        );
        let said: Vec<(String, String)> = setting_warnings(&env(&wrong))
            .into_iter()
            .map(|warning| (warning.key, warning.message))
            .collect();
        assert_eq!(
            said,
            [
                (
                    "NOTIFICATION_VERIFICATION_MAX_ATTEMPTS".to_string(),
                    "Invalid environment variable NOTIFICATION_VERIFICATION_MAX_ATTEMPTS=\"0\" (must be at least 1). Falling back to default 5.".to_string()
                ),
                (
                    "ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN".to_string(),
                    "Invalid environment variable ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN=\"ten\" (expected an integer >= 0). Falling back to default 10.".to_string()
                ),
            ]
        );
        Ok(())
    }

    #[test]
    fn the_core_routes_run_as_the_server_runs() -> Result<(), ou_config::ConfigError> {
        let served = core_config(&[
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("APP_VERSION", "18.8.1"),
            ("STATUS_PAGE_CNAME_RECORD", "oneuptime.yourcompany.com"),
            ("BILLING_ENABLED", "true"),
            ("DISABLE_UPDATE_CHECK", "true"),
            ("IP_WHITELIST", "10.0.0.0/8"),
        ])?;
        assert_eq!(served.host, "oneuptime.example.com");
        assert_eq!(served.http_protocol, HttpProtocol::Https);
        assert_eq!(served.server_version, "18.8.1");
        // The placeholder the examples ship is HOST's name.
        assert_eq!(served.status_page_cname_record, "oneuptime.example.com");
        assert_eq!(served.form_cname_record, "oneuptime.example.com");
        assert!(served.billing_enabled);
        assert!(served.update_check_disabled);
        assert_eq!(served.ip_whitelist_csv, "10.0.0.0/8");
        // Without APP_VERSION, the version this server was built as.
        assert_eq!(
            core_config(&[])?.server_version,
            EnvSource::new().app_version()
        );
        Ok(())
    }

    #[test]
    fn free_certificates_are_refused_as_node_refused_them() {
        let refusal = |pairs: &[(&str, &str)]| free_certificates_refusal(&env(pairs));
        assert_eq!(
            refusal(&[]).as_deref(),
            Some(
                "No Let's Encrypt account key found in environment variables. Set CUSTOM_DOMAIN_CERTIFICATES=letsencrypt (letsEncrypt.enabled: true in the Helm chart) to have OneUptime create one, or set LETS_ENCRYPT_ACCOUNT_KEY."
            )
        );
        // A key of the installation's own, PROVISION_SSL exactly true, or
        // CUSTOM_DOMAIN_CERTIFICATES letsencrypt, trimmed and in any case.
        for ordering in [
            &[("LETS_ENCRYPT_ACCOUNT_KEY", "LS0tLS1CRUdJTg==")][..],
            &[("PROVISION_SSL", "true")],
            &[("CUSTOM_DOMAIN_CERTIFICATES", "letsencrypt")],
            &[("CUSTOM_DOMAIN_CERTIFICATES", " LetsEncrypt ")],
            &[
                ("PROVISION_SSL", "false"),
                ("CUSTOM_DOMAIN_CERTIFICATES", "LETSENCRYPT"),
            ],
        ] {
            assert_eq!(refusal(ordering), None, "{ordering:?}");
        }
        // A blank key, PROVISION_SSL in any other spelling, any other value.
        for refused in [
            &[("LETS_ENCRYPT_ACCOUNT_KEY", "  \n ")][..],
            &[("PROVISION_SSL", "TRUE")],
            &[("PROVISION_SSL", " true")],
            &[("PROVISION_SSL", "1")],
            &[("PROVISION_SSL", "false")],
            &[("CUSTOM_DOMAIN_CERTIFICATES", "")],
            &[("CUSTOM_DOMAIN_CERTIFICATES", "uploaded")],
            &[("CUSTOM_DOMAIN_CERTIFICATES", "lets encrypt")],
        ] {
            assert_eq!(
                refusal(refused).as_deref(),
                Some(FREE_CERTIFICATES_REFUSAL),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_refused_server_builds_no_order() {
        for allow_dns01 in [false, true] {
            assert_eq!(
                build_acme_executor(&env(&[]), allow_dns01).err().as_deref(),
                Some(FREE_CERTIFICATES_REFUSAL)
            );
            assert_eq!(
                build_acme_executor(&env(&[("PROVISION_SSL", "TRUE")]), allow_dns01)
                    .err()
                    .as_deref(),
                Some(FREE_CERTIFICATES_REFUSAL)
            );
        }
        // OneUptime makes the account key itself, and keeps it.
        assert!(build_acme_executor(&env(&[("PROVISION_SSL", "true")]), true).is_ok());
        assert!(build_acme_executor(
            &env(&[("CUSTOM_DOMAIN_CERTIFICATES", "letsencrypt")]),
            false
        )
        .is_ok());
    }

    /// Let's Encrypt refuses an account that names an address at example.com.
    #[test]
    fn an_example_address_is_not_given_to_lets_encrypt() {
        let given = |pairs: &[(&str, &str)]| acme_config_from_env(&env(pairs)).contact_email;
        assert_eq!(given(&[]), None);
        for example in [
            "notifications@example.com",
            "Ops@Example.org",
            "ops@mail.example.net",
        ] {
            let set = [("LETS_ENCRYPT_NOTIFICATION_EMAIL", example)];
            assert_eq!(given(&set), None, "{example}");
        }
        for own in ["ops@acme.test", "ops@myexample.com"] {
            let set = [("LETS_ENCRYPT_NOTIFICATION_EMAIL", own)];
            assert_eq!(given(&set).as_deref(), Some(own));
            assert_eq!(given(&[("ACME_EMAIL", own)]).as_deref(), Some(own));
        }
    }

    #[test]
    fn lets_encrypt_account_key_is_read_as_node_read_it() -> Result<(), String> {
        let (_, pem) = generate_p256_key_pair_pem().map_err(|err| err.to_string())?;
        let documented = lets_encrypt_account_key_setting(&pem);
        assert!(documented.starts_with("LS0tLS"));
        // As `base64` wraps it, and a PEM whose line breaks are written `\n`.
        let wrapped = documented
            .as_bytes()
            .chunks(76)
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join("\n");
        let escaped = pem.trim_end().replace('\n', "\\n");
        for value in [
            documented.clone(),
            wrapped,
            lets_encrypt_account_key_setting(&escaped),
            pem.clone(),
            escaped,
        ] {
            let executor =
                build_acme_executor(&env(&[("LETS_ENCRYPT_ACCOUNT_KEY", value.as_str())]), false)?;
            let shown = format!("{executor:?}");
            assert!(
                shown.contains("account_key: Some(\"[REDACTED]\")"),
                "{shown}"
            );
            assert!(!shown.contains("PRIVATE KEY"));
        }
        // Without one, the key OneUptime keeps signs.
        let executor = build_acme_executor(&env(&[("PROVISION_SSL", "true")]), false)?;
        assert!(format!("{executor:?}").contains("account_key: None"));

        // No key in it: refused before any order is placed, the value never quoted.
        for not_a_key in [
            "bm90IGEga2V5",
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----",
        ] {
            let refusal =
                build_acme_executor(&env(&[("LETS_ENCRYPT_ACCOUNT_KEY", not_a_key)]), false)
                    .err()
                    .unwrap_or_default();
            assert!(
                refusal.ends_with(ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE),
                "{refusal}"
            );
            assert!(!refusal.contains(not_a_key));
        }
        Ok(())
    }
}
