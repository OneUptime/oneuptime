//! The SPA host's pages load what Node's `views/index.ejs` loads - the
//! entry script and Tailwind stylesheet each app's build wrote - and carry
//! the environment `Common/Server/Utils/FrontendEnvironment.ts` writes, in
//! its words.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::Arc;

use axum::http::{header, HeaderMap, HeaderValue, Uri};
use http_body_util::BodyExt;
use ou_config::EnvSource;
use ou_frontend_host::ingress::EdgeRateLimiter;
use ou_frontend_host::spa::{
    entry_script_src, files_root_from, frontend_environment, frontend_environment_script,
    image_app_public_dirs, image_files_root, is_enterprise_edition_requested,
    is_entry_script_file_name, is_frontend_variable, is_otlp_headers_variable,
    is_tailwind_stylesheet_file_name, issues_free_custom_domain_certificates,
    process_environment_names, server_install_kind, tailwind_stylesheet_href,
    InMemoryFrontendResolver, SpaApp, SpaHostConfig, SpaHostState, StaticProductBrandingProvider,
    DEFAULT_IMAGE_FILES_ROOT, FRONTEND_ENVIRONMENT_CACHE_CONTROL,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn names(env: &[(&str, &str)]) -> Vec<String> {
    env.iter().map(|(name, _)| (*name).to_string()).collect()
}

fn environment(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    frontend_environment(&EnvSource::from_pairs(pairs.iter().copied()), &names(pairs))
}

fn host_with(config: SpaHostConfig) -> SpaHostState {
    SpaHostState {
        config: Arc::new(config),
        branding: Arc::new(StaticProductBrandingProvider(None)),
        resolver: Arc::new(InMemoryFrontendResolver::default()),
        rss_limiter: Arc::new(EdgeRateLimiter::default()),
        calendar_limits: ou_frontend_host::in_process_calendar_limits(),
    }
}

async fn page(
    host: &SpaHostState,
    path: &str,
) -> Result<(HeaderMap, String), Box<dyn std::error::Error>> {
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_static("oneuptime.test"));
    let response = host
        .handle_request(
            &headers,
            &path.parse::<Uri>()?,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .await;
    let headers = response.headers().clone();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((headers, String::from_utf8(body.to_vec())?))
}

fn write(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)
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

/// env.js is Node's script, sent as Node sends it.
#[tokio::test]
async fn env_js_is_nodes_script_kept_by_nobody() -> TestResult {
    let mut config = SpaHostConfig {
        primary_host: "oneuptime.test".to_string(),
        ..SpaHostConfig::default()
    };
    config.public_env = environment(&[("HOST", "oneuptime.test")]);
    let host = host_with(config);
    let (headers, body) = page(&host, "/dashboard/env.js").await?;
    let header = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    assert_eq!(
        header(header::CONTENT_TYPE).as_deref(),
        Some("text/javascript")
    );
    assert_eq!(
        header(header::CACHE_CONTROL).as_deref(),
        Some(FRONTEND_ENVIRONMENT_CACHE_CONTROL)
    );
    assert_eq!(header(header::PRAGMA).as_deref(), Some("no-cache"));
    assert_eq!(header(header::EXPIRES).as_deref(), Some("0"));
    assert!(body.starts_with("\nif(!window.process){\n  window.process = {}\n}\n\nif(!window.process.env){\n  window.process.env = {}\n}\nwindow.process.env = {"));
    assert!(body.contains(r#""HOST":"oneuptime.test""#));
    assert_eq!(
        frontend_environment_script("{}"),
        "\nif(!window.process){\n  window.process = {}\n}\n\nif(!window.process.env){\n  window.process.env = {}\n}\nwindow.process.env = {};\n"
    );
    Ok(())
}

/// A page loads the entry script its build named and links the one stylesheet it compiled;
/// without either, `Index.js` and Tailwind's runtime, as the views fall back.
#[tokio::test]
async fn pages_load_the_entry_script_and_stylesheet_the_build_wrote() -> TestResult {
    let root = tempfile::tempdir()?;
    let dirs = image_app_public_dirs(root.path());
    let dashboard = dirs
        .get(&SpaApp::Dashboard)
        .cloned()
        .ok_or("no dashboard")?;
    write(
        &dashboard.join("dist").join("build.json"),
        r#"{"entry":"Index-ABCD1234.js"}"#,
    )?;
    write(
        &dashboard.join("dist").join("tailwind-0123456789AB.css"),
        "",
    )?;
    let host = host_with(SpaHostConfig {
        primary_host: "oneuptime.test".to_string(),
        app_public_dirs: dirs,
        ..SpaHostConfig::default()
    });

    let (_, dashboard_page) = page(&host, "/dashboard/projects").await?;
    assert!(
        dashboard_page
            .contains(r#"<script type="module" src="/dashboard/dist/Index-ABCD1234.js"></script>"#),
        "{dashboard_page}"
    );
    assert!(dashboard_page.contains(r#"<link rel="stylesheet" href="/dashboard/dist/tailwind-0123456789AB.css" data-oneuptime-tailwind>"#));
    assert!(dashboard_page.contains("window.process.env = {"));

    let (_, accounts_page) = page(&host, "/accounts/login").await?;
    assert!(
        accounts_page.contains(r#"<script type="module" src="/accounts/dist/Index.js"></script>"#),
        "{accounts_page}"
    );
    assert!(
        accounts_page.contains(r#"<script src="/accounts/assets/js/tailwind-3.4.5.js"></script>"#)
    );
    Ok(())
}

#[test]
fn entry_scripts_and_stylesheets_are_named_as_node_names_them() -> TestResult {
    for name in ["Index.js", "Index-ABCDEFGH.js", "Index-0123456789.js"] {
        assert!(is_entry_script_file_name(name), "{name}");
    }
    for name in [
        "Index-ABC.js",
        "Index-abcdefgh.js",
        "Index.mjs",
        "Main.js",
        "Index-.js",
    ] {
        assert!(!is_entry_script_file_name(name), "{name}");
    }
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
    // No build.json, or one that names nothing usable: Index.js.
    assert_eq!(entry_script_src(None, "/admin"), "/admin/dist/Index.js");
    assert_eq!(
        entry_script_src(Some(dist.path()), "/admin"),
        "/admin/dist/Index.js"
    );
    write(&dist.path().join("build.json"), r#"{"entry":"../evil.js"}"#)?;
    assert_eq!(
        entry_script_src(Some(dist.path()), "/admin"),
        "/admin/dist/Index.js"
    );
    write(&dist.path().join("build.json"), "not json")?;
    assert_eq!(
        entry_script_src(Some(dist.path()), "/admin"),
        "/admin/dist/Index.js"
    );

    // One stylesheet: linked. None, or two: none.
    assert_eq!(tailwind_stylesheet_href(dist.path(), "/admin"), None);
    write(&dist.path().join("tailwind-0123456789AB.css"), "")?;
    assert_eq!(
        tailwind_stylesheet_href(dist.path(), "/admin").as_deref(),
        Some("/admin/dist/tailwind-0123456789AB.css")
    );
    write(&dist.path().join("tailwind-BA9876543210.css"), "")?;
    assert_eq!(tailwind_stylesheet_href(dist.path(), "/admin"), None);
    assert_eq!(
        tailwind_stylesheet_href(&dist.path().join("missing"), "/admin"),
        None
    );
    Ok(())
}

/// By default the host serves the image's files and this process's environment.
#[test]
fn by_default_the_host_serves_the_images_files_and_this_processs_environment() {
    let config = SpaHostConfig::default();
    let root = image_files_root();
    let expected: HashMap<SpaApp, std::path::PathBuf> = image_app_public_dirs(&root);
    assert_eq!(config.app_public_dirs, expected);
    assert_eq!(
        expected.get(&SpaApp::Admin),
        Some(&root.join("app/FeatureSet/AdminDashboard/public"))
    );
    assert_eq!(SpaApp::ALL.len(), 5);
    if std::env::var_os("ONEUPTIME_FILES_ROOT").is_none() {
        assert_eq!(root, Path::new(DEFAULT_IMAGE_FILES_ROOT));
    }
    assert!(config.public_env.contains_key("IS_ENTERPRISE_EDITION"));
    assert!(!process_environment_names().is_empty());
}

/// `ONEUPTIME_FILES_ROOT` names the files' root unless it is blank.
#[test]
fn the_files_root_is_the_one_named_unless_it_is_blank() {
    assert_eq!(
        files_root_from(Some("/srv/oneuptime".to_string())),
        Path::new("/srv/oneuptime")
    );
    assert_eq!(
        files_root_from(Some("  ".to_string())),
        Path::new(DEFAULT_IMAGE_FILES_ROOT)
    );
    assert_eq!(files_root_from(None), Path::new(DEFAULT_IMAGE_FILES_ROOT));
}

/// An app whose built files the host was not given answers its static
/// addresses as a missing file does: 404, never a page.
#[tokio::test]
async fn an_app_without_its_files_answers_404() -> TestResult {
    let host = host_with(SpaHostConfig {
        primary_host: "oneuptime.test".to_string(),
        app_public_dirs: HashMap::new(),
        ..SpaHostConfig::default()
    });
    let response = host.serve_spa_static_file(
        SpaApp::Accounts,
        "oneuptime.test",
        "/accounts/dist/Index.js",
        None,
    );
    assert_eq!(response.status(), 404);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL),
        Some(&HeaderValue::from_static("no-store"))
    );
    let body = response.into_body().collect().await?.to_bytes();
    assert_eq!(&body[..], b"Not Found");
    Ok(())
}
