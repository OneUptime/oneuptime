//! The edition the server runs, decided as Node's `EnterpriseLoader` decides it.

use std::sync::Arc;
use std::time::Duration;

use ou_app::edition::{decide, EditionRefusal, EditionSetting, EnterpriseModule};
use ou_app::{billing_enabled, AppError, AppFiles, BootPolicy, ServerInputs};
use ou_config::EnvSource;
use ou_runtime::RuntimeState;

use crate::support::{config, logged, TestResult};

/// An Enterprise build's module, as far as the edition is concerned.
#[derive(Debug)]
struct Module;

impl EnterpriseModule for Module {
    fn name(&self) -> &str {
        "test-enterprise"
    }

    fn version(&self) -> &str {
        "0.0.0"
    }
}

fn module() -> Option<Arc<dyn EnterpriseModule>> {
    Some(Arc::new(Module))
}

fn env(pairs: &[(&str, &str)]) -> EnvSource {
    EnvSource::from_pairs(pairs.iter().copied())
}

/// The refusal `decide` gives for `pairs` without a module.
fn refusal(pairs: &[(&str, &str)]) -> TestResult<String> {
    match decide(&env(pairs), None) {
        Ok(edition) => Err(format!("{pairs:?} ran as {edition:?}").into()),
        Err(EditionRefusal(message)) => Ok(message),
    }
}

#[test]
fn oneuptime_edition_reads_as_node_reads_it() {
    assert_eq!(EditionSetting::parse(None), Some(EditionSetting::Auto));
    assert_eq!(
        EditionSetting::parse(Some("  ")),
        Some(EditionSetting::Auto)
    );
    assert_eq!(
        EditionSetting::parse(Some(" Enterprise ")),
        Some(EditionSetting::Enterprise)
    );
    assert_eq!(
        EditionSetting::parse(Some("COMMUNITY")),
        Some(EditionSetting::Community)
    );
    assert_eq!(
        EditionSetting::parse(Some("auto")),
        Some(EditionSetting::Auto)
    );
    assert_eq!(EditionSetting::parse(Some("pro")), None);
}

#[test]
fn the_module_the_build_has_decides_the_edition() -> TestResult {
    logged();
    let community = decide(&env(&[]), None)?;
    assert!(!community.is_enterprise());
    assert!(community.module().is_none());
    assert_eq!(community.setting(), EditionSetting::Auto);

    let enterprise = decide(&env(&[]), module())?;
    assert!(enterprise.is_enterprise());
    assert!(enterprise.module().is_some());

    let asked = decide(&env(&[("ONEUPTIME_EDITION", "enterprise")]), module())?;
    assert!(asked.is_enterprise());
    assert_eq!(asked.setting(), EditionSetting::Enterprise);

    // ONEUPTIME_EDITION=community keeps the module out.
    let chosen = decide(&env(&[("ONEUPTIME_EDITION", "community")]), module())?;
    assert!(!chosen.is_enterprise());
    assert_eq!(chosen.setting(), EditionSetting::Community);
    Ok(())
}

#[test]
fn the_server_refuses_to_start_where_node_s_does() -> TestResult {
    logged();
    assert_eq!(
        refusal(&[("ONEUPTIME_EDITION", "pro")])?,
        "ONEUPTIME_EDITION must be one of auto, community, enterprise (or unset for auto), but it is \"pro\"."
    );
    assert!(
        refusal(&[("ONEUPTIME_EDITION", "enterprise")])?.starts_with(
            "ONEUPTIME_EDITION=enterprise, but the OneUptime Enterprise module was not found"
        )
    );

    // Billing needs the module, unless the escape hatch is open, exactly.
    let billing = refusal(&[("BILLING_ENABLED", "true")])?;
    assert!(billing
        .starts_with("BILLING_ENABLED=true but the OneUptime Enterprise module is not loaded."));
    assert!(
        billing.ends_with("Set ALLOW_BILLING_WITHOUT_ENTERPRISE=true only for local development.")
    );
    let loose = [
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "TRUE"),
    ];
    assert!(refusal(&loose)?.starts_with("BILLING_ENABLED=true"));
    let allowed = [
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
    ];
    assert!(!decide(&env(&allowed), None)?.is_enterprise());
    assert!(decide(&env(&[("BILLING_ENABLED", "true")]), module())?.is_enterprise());

    // IS_ENTERPRISE_EDITION=true needs the module, unless the Community
    // Edition is chosen outright.
    let requested = refusal(&[("IS_ENTERPRISE_EDITION", "true")])?;
    assert!(requested.starts_with(
        "IS_ENTERPRISE_EDITION=true, but the OneUptime Enterprise module is not loaded"
    ));
    let chosen = [
        ("IS_ENTERPRISE_EDITION", "true"),
        ("ONEUPTIME_EDITION", "community"),
    ];
    assert!(!decide(&env(&chosen), None)?.is_enterprise());
    assert!(decide(&env(&[("IS_ENTERPRISE_EDITION", "True")]), None).is_ok());
    assert!(decide(&env(&[("IS_ENTERPRISE_EDITION", "true")]), module())?.is_enterprise());
    assert_eq!(EditionRefusal("why".into()).to_string(), "why");
    Ok(())
}

#[test]
fn billing_is_on_only_where_billing_enabled_is_exactly_true() -> TestResult {
    // As Node's BillingConfig reads it (#12876), and the frontends: any other
    // spelling keeps billing off, the edition's check included, with Node's
    // warning as the edition is decided.
    logged();
    assert!(billing_enabled(&env(&[("BILLING_ENABLED", "true")])));
    assert!(!billing_enabled(&EnvSource::new()));
    for spelling in ["TRUE", "True", " true", "true ", "1", "yes", "false"] {
        let env = env(&[("BILLING_ENABLED", spelling)]);
        assert!(!billing_enabled(&env), "{spelling:?}");
        assert!(!decide(&env, None)?.is_enterprise(), "{spelling:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_would_run_as_an_edition_node_refuses_is_not_composed() -> TestResult {
    logged();
    let env = env(&[("ONEUPTIME_EDITION", "enterprise")]);
    let config = config(&env)?;
    let inputs = ServerInputs {
        config: &config,
        env: &env,
        env_names: Vec::new(),
        runtime: RuntimeState::new("app", "OneUptime", "1.0.0", "abc"),
        files: AppFiles::from_env(&env),
        boot_steps: Vec::new(),
        boot_policy: BootPolicy::default(),
        datastore_wait: Duration::from_millis(10),
        clickhouse_tables: Default::default(),
        health_interval: Duration::from_secs(5),
        enterprise: None,
        migrations: None,
    };
    let refused = ou_app::compose(inputs).await;
    assert!(
        matches!(&refused, Err(AppError::Edition(EditionRefusal(message))) if message.starts_with("ONEUPTIME_EDITION=enterprise")),
        "{refused:?}"
    );
    Ok(())
}
