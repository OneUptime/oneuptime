//! The environment the frontends' pages are given, as
//! `Common/Server/Utils/FrontendEnvironment.ts` writes it, and the Tailwind
//! stylesheet each app's build wrote, as Node's `views/index.ejs` finds it.

use ou_config::EnvSource;
use ou_frontend_host::spa::{
    frontend_environment, frontend_environment_script, is_enterprise_edition_requested,
    is_frontend_variable, is_otlp_headers_variable, is_tailwind_stylesheet_file_name,
    issues_free_custom_domain_certificates, server_install_kind, tailwind_stylesheet_href,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn names(env: &[(&str, &str)]) -> Vec<String> {
    env.iter().map(|(name, _)| (*name).to_string()).collect()
}

fn environment(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    frontend_environment(&EnvSource::from_pairs(pairs.iter().copied()), &names(pairs))
}

/// The variables Node copies, and only those: the allow list, `PUBLIC_*` and
/// `SUBSCRIPTION_PLAN_*`, never the OTLP endpoint or any OTLP headers.
#[test]
fn the_environment_holds_what_node_copies() {
    let pairs = [
        ("HOST", "oneuptime.test"),
        ("HTTP_PROTOCOL", "https"),
        ("BILLING_ENABLED", "true"),
        ("PUBLIC_THING", "shown"),
        ("SUBSCRIPTION_PLAN_BASIC", "plan"),
        ("PUBLIC_OTEL_EXPORTER_OTLP_HEADERS", "kept back"),
        (
            "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_TRACES_HEADERS",
            "kept back",
        ),
        ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", "kept back"),
        ("DATABASE_PASSWORD", "kept back"),
        ("IS_ENTERPRISE_EDITION", "true"),
    ];
    let variables = environment(&pairs);
    assert_eq!(
        variables.get("HOST").map(String::as_str),
        Some("oneuptime.test")
    );
    assert_eq!(
        variables.get("PUBLIC_THING").map(String::as_str),
        Some("shown")
    );
    assert_eq!(
        variables.get("SUBSCRIPTION_PLAN_BASIC").map(String::as_str),
        Some("plan")
    );
    assert!(!variables.values().any(|value| value == "kept back"));
    // The Rust server loads no Enterprise Edition, so one asked for is said to be missing.
    assert_eq!(
        variables.get("IS_ENTERPRISE_EDITION").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        variables
            .get("ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED")
            .map(String::as_str),
        Some("true")
    );
    assert_eq!(
        variables
            .get("CUSTOM_DOMAIN_FREE_CERTIFICATES")
            .map(String::as_str),
        Some("false")
    );
    // A server with billing says nothing of how it was installed.
    assert!(!variables.contains_key("SERVER_INSTALL_KIND"));
}

#[test]
fn otlp_headers_variables_are_told_apart_as_nodes_pattern_tells_them() {
    for name in [
        "PUBLIC_OTEL_EXPORTER_OTLP_HEADERS",
        "public_opentelemetry_exporter_otlp_headers",
        "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_LOGS_HEADERS",
        "PUBLIC_OTEL_EXPORTER_OTLP_A1_B2_HEADERS",
    ] {
        assert!(is_otlp_headers_variable(name), "{name}");
        assert!(!is_frontend_variable(name), "{name}");
    }
    for name in [
        "PUBLIC_OTEL_EXPORTER_OTLP_ENDPOINT",
        "PUBLIC_OTEL_EXPORTER_OTLP__HEADERS",
        "PUBLIC_OTEL_EXPORTER_OTLP_X-Y_HEADERS",
        "PUBLIC_OTEL_EXPORTER_OTLPHEADERS",
        "PUBLIC_SOMETHING",
    ] {
        assert!(!is_otlp_headers_variable(name), "{name}");
    }
    assert!(is_frontend_variable("PUBLIC_OTEL_EXPORTER_OTLP_ENDPOINT"));
    assert!(!is_frontend_variable("OPENTELEMETRY_EXPORTER_OTLP_HEADERS"));
    assert!(!is_frontend_variable("SECRET"));
}

/// The switches as "true" or "false" where they are set, and not at all where not.
#[test]
fn the_switches_are_written_as_true_or_false() {
    let variables = environment(&[
        ("CAPTCHA_ENABLED", "TRUE"),
        ("DISABLE_TELEMETRY", "no"),
        ("DISABLE_INSTANCE_CHECK_IN", "1"),
    ]);
    assert_eq!(
        variables.get("CAPTCHA_ENABLED").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        variables.get("DISABLE_TELEMETRY").map(String::as_str),
        Some("false")
    );
    assert!(variables.contains_key("DISABLE_INSTANCE_CHECK_IN"));
    assert!(!variables.contains_key("GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY"));
}

/// The browser-push public key only with its private key; the install kind without billing.
#[test]
fn the_push_key_needs_its_pair_and_the_install_kind_needs_no_billing() {
    let private = concat!("private", "-", "value");
    let paired = environment(&[
        ("VAPID_PUBLIC_KEY", " public-key "),
        ("VAPID_PRIVATE_KEY", private),
        ("INSTALLED_WITH", "docker-compose"),
    ]);
    assert_eq!(
        paired.get("VAPID_PUBLIC_KEY").map(String::as_str),
        Some("public-key")
    );
    assert_eq!(
        paired.get("SERVER_INSTALL_KIND").map(String::as_str),
        Some("docker-compose")
    );
    let alone = environment(&[("VAPID_PUBLIC_KEY", "public-key")]);
    assert!(!alone.contains_key("VAPID_PUBLIC_KEY"));
    let blank_private = environment(&[
        ("VAPID_PUBLIC_KEY", "public-key"),
        ("VAPID_PRIVATE_KEY", " "),
    ]);
    assert!(!blank_private.contains_key("VAPID_PUBLIC_KEY"));
}

#[test]
fn install_kinds_edition_and_certificates_read_as_node_reads_them() {
    let kind =
        |pairs: &[(&str, &str)]| server_install_kind(&EnvSource::from_pairs(pairs.iter().copied()));
    assert_eq!(kind(&[("POD_NAME", "app-0")]), "kubernetes");
    assert_eq!(
        kind(&[("KUBERNETES_SERVICE_HOST", "10.0.0.1")]),
        "kubernetes"
    );
    assert_eq!(
        kind(&[("POD_NAME", "app-0"), ("INSTALLED_WITH", "docker-compose")]),
        "unknown"
    );
    assert_eq!(
        kind(&[("INSTALLED_WITH", " Docker-Compose-Quickstart ")]),
        "docker-compose-quickstart"
    );
    assert_eq!(
        kind(&[("INSTALLED_WITH", "docker-compose")]),
        "docker-compose"
    );
    assert_eq!(kind(&[("POD_NAME", " ")]), "unknown");

    let requested = |pairs: &[(&str, &str)]| {
        is_enterprise_edition_requested(&EnvSource::from_pairs(pairs.iter().copied()))
    };
    assert!(requested(&[("IS_ENTERPRISE_EDITION", "true")]));
    assert!(!requested(&[
        ("IS_ENTERPRISE_EDITION", "true"),
        ("ONEUPTIME_EDITION", " Community ")
    ]));
    assert!(!requested(&[("IS_ENTERPRISE_EDITION", "TRUE")]));

    let free = |pairs: &[(&str, &str)]| {
        issues_free_custom_domain_certificates(&EnvSource::from_pairs(pairs.iter().copied()))
    };
    assert!(free(&[("LETS_ENCRYPT_ACCOUNT_KEY", "key")]));
    assert!(!free(&[("LETS_ENCRYPT_ACCOUNT_KEY", "  ")]));
    assert!(free(&[("PROVISION_SSL", "true")]));
    assert!(!free(&[("PROVISION_SSL", "TRUE")]));
    assert!(free(&[("CUSTOM_DOMAIN_CERTIFICATES", " LetsEncrypt ")]));
    assert!(!free(&[]));
}

/// env.js and a page's inline script set the environment in Node's words.
#[test]
fn the_environments_script_is_nodes() {
    assert_eq!(
        frontend_environment_script("{}"),
        "\nif(!window.process){\n  window.process = {}\n}\n\nif(!window.process.env){\n  window.process.env = {}\n}\nwindow.process.env = {};\n"
    );
}

#[test]
fn stylesheets_are_named_and_found_as_node_names_and_finds_them() -> TestResult {
    assert!(is_tailwind_stylesheet_file_name(
        "tailwind-0123456789AB.css"
    ));
    for name in [
        "tailwind-0123456789ab.css",
        "tailwind-0123.css",
        "tailwind.css",
        "x-0123456789AB.css",
    ] {
        assert!(!is_tailwind_stylesheet_file_name(name), "{name}");
    }

    let dist = tempfile::tempdir()?;
    // One stylesheet: linked. None, or two: none.
    assert_eq!(tailwind_stylesheet_href(dist.path(), "/admin"), None);
    std::fs::write(dist.path().join("tailwind-0123456789AB.css"), "")?;
    assert_eq!(
        tailwind_stylesheet_href(dist.path(), "/admin").as_deref(),
        Some("/admin/dist/tailwind-0123456789AB.css")
    );
    std::fs::write(dist.path().join("tailwind-BA9876543210.css"), "")?;
    assert_eq!(tailwind_stylesheet_href(dist.path(), "/admin"), None);
    assert_eq!(
        tailwind_stylesheet_href(&dist.path().join("missing"), "/admin"),
        None
    );
    Ok(())
}
