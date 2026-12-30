//! The environment the frontends' pages are given, and the stylesheet their build compiled.

use ou_config::EnvSource;
use std::collections::BTreeMap;
use std::path::Path;

// ============================================================================
// The frontends' environment (Common/Server/Utils/FrontendEnvironment.ts)
// ============================================================================

/// What a page or `env.js` that carries the environment may be kept as
/// (`FRONTEND_ENVIRONMENT_CACHE_CONTROL`).
pub const FRONTEND_ENVIRONMENT_CACHE_CONTROL: &str = "private, no-store, no-cache, must-revalidate";

/// Copied as they are (`FRONTEND_ENV_ALLOW_LIST`).
pub const FRONTEND_ENV_ALLOW_LIST: &[&str] = &[
    "NODE_ENV",
    "HTTP_PROTOCOL",
    "HOST",
    "BILLING_ENABLED",
    "BILLING_PUBLIC_KEY",
    "IS_ENTERPRISE_EDITION",
    "STRIPE_PUBLIC_KEY",
    "VAPID_PUBLIC_KEY",
    "VAPID_SUBJECT",
    "VERSION",
    "STATUS_PAGE_CNAME_RECORD",
    "DASHBOARD_CNAME_RECORD",
    "FORM_CNAME_RECORD",
    "ANALYTICS_KEY",
    "ANALYTICS_HOST",
    "GIT_SHA",
    "APP_VERSION",
    "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
    "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP_BROWSER_INGESTION_KEY",
    "DISABLE_TELEMETRY",
    "SLACK_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_CLOUD",
    "ZOOM_APP_CLIENT_ID",
    "GOOGLE_MEET_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID",
    "GITHUB_APP_CLIENT_ID",
    "GITHUB_APP_NAME",
    "MICROSOFT_SIGN_IN_CLIENT_ID",
    "GOOGLE_SIGN_IN_CLIENT_ID",
    "CAPTCHA_ENABLED",
    "CAPTCHA_SITE_KEY",
    "INBOUND_EMAIL_DOMAIN",
    "DISABLE_INSTANCE_CHECK_IN",
    "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
];

/// Never copied, whatever their names (`FRONTEND_ENV_DENY_LIST`).
pub const FRONTEND_ENV_DENY_LIST: &[&str] = &[
    "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
    "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
];

/// Copied by the start of their names (`FRONTEND_ENV_ALLOW_PREFIXES`).
pub const FRONTEND_ENV_ALLOW_PREFIXES: &[&str] = &["SUBSCRIPTION_PLAN_", "PUBLIC_"];

/// Copied as `"true"` or `"false"` (`FRONTEND_SWITCHES`).
pub const FRONTEND_SWITCHES: &[&str] = &[
    "CAPTCHA_ENABLED",
    "DISABLE_INSTANCE_CHECK_IN",
    "DISABLE_TELEMETRY",
    "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
];

/// The browser-push public key's name, set only with its private key.
pub const VAPID_PUBLIC_KEY_SETTING: &str = "VAPID_PUBLIC_KEY";

/// Whether `name` is an OTLP exporter's headers variable, which carries a credential
/// (`FRONTEND_OTLP_HEADERS_PATTERN`,
/// `/^PUBLIC_(?:OTEL|OPENTELEMETRY)_EXPORTER_OTLP(?:_[A-Z0-9]+)*_HEADERS$/i`).
pub fn is_otlp_headers_variable(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let Some(rest) = [
        "PUBLIC_OTEL_EXPORTER_OTLP",
        "PUBLIC_OPENTELEMETRY_EXPORTER_OTLP",
    ]
    .iter()
    .find_map(|prefix| upper.strip_prefix(prefix)) else {
        return false;
    };
    let Some(middle) = rest.strip_suffix("_HEADERS") else {
        return false;
    };
    middle.is_empty()
        || middle.strip_prefix('_').is_some_and(|words| {
            words
                .split('_')
                .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric()))
        })
}

/// Whether the frontends may read the variable `name` (`getFrontendEnvVars`).
pub fn is_frontend_variable(name: &str) -> bool {
    if FRONTEND_ENV_DENY_LIST.contains(&name) || is_otlp_headers_variable(name) {
        return false;
    }
    FRONTEND_ENV_ALLOW_LIST.contains(&name)
        || FRONTEND_ENV_ALLOW_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The frontends' environment (`getFrontendEnvironmentVariables`) from `env`, whose names are
/// `names`: the allowed variables, every `PUBLIC_*` and `SUBSCRIPTION_PLAN_*` but the OTLP
/// headers, the switches as `"true"`/`"false"`, whether custom domains' certificates are free,
/// the edition (the Rust server loads no Enterprise Edition), the browser-push public key when
/// the environment sets the pair, and the install kind on a server without billing. A key kept
/// in the database (`InstanceVapidKey`) is the caller's to add.
pub fn frontend_environment(env: &EnvSource, names: &[String]) -> BTreeMap<String, String> {
    let mut variables = BTreeMap::new();
    for name in FRONTEND_ENV_ALLOW_LIST
        .iter()
        .map(|name| (*name).to_string())
        .chain(names.iter().cloned())
    {
        if let Some(value) = env.get(&name).filter(|_| is_frontend_variable(&name)) {
            variables.insert(name, value.to_string());
        }
    }
    variables.insert(
        "CUSTOM_DOMAIN_FREE_CERTIFICATES".to_string(),
        issues_free_custom_domain_certificates(env).to_string(),
    );
    for name in FRONTEND_SWITCHES {
        if variables.contains_key(*name) {
            variables.insert((*name).to_string(), env.is_switch_on(name).to_string());
        }
    }
    variables.insert("IS_ENTERPRISE_EDITION".to_string(), "false".to_string());
    variables.insert(
        "ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED".to_string(),
        is_enterprise_edition_requested(env).to_string(),
    );
    variables.remove(VAPID_PUBLIC_KEY_SETTING);
    let set = |name: &str| {
        env.get(name)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    if let (Some(key), Some(_)) = (set(VAPID_PUBLIC_KEY_SETTING), set("VAPID_PRIVATE_KEY")) {
        variables.insert(VAPID_PUBLIC_KEY_SETTING.to_string(), key.to_string());
    }
    if variables.get("BILLING_ENABLED").map(String::as_str) != Some("true") {
        variables.insert(
            "SERVER_INSTALL_KIND".to_string(),
            server_install_kind(env).to_string(),
        );
    }
    variables
}

/// `window.process.env` set to `environment_json`, in `toFrontendEnvironmentScript`'s words, as
/// `env.js` and a page's inline script set it.
pub fn frontend_environment_script(environment_json: &str) -> String {
    format!(
        "\nif(!window.process){{\n  window.process = {{}}\n}}\n\nif(!window.process.env){{\n  window.process.env = {{}}\n}}\nwindow.process.env = {environment_json};\n"
    )
}

/// Whether this server orders custom domains' certificates itself
/// (`issuesFreeCustomDomainCertificates`).
pub fn issues_free_custom_domain_certificates(env: &EnvSource) -> bool {
    env.issues_free_custom_domain_certificates()
}

/// Whether the Enterprise Edition was asked for (`isEnterpriseEditionRequested`).
pub fn is_enterprise_edition_requested(env: &EnvSource) -> bool {
    env.is_switch_on("IS_ENTERPRISE_EDITION")
        && !env
            .get("ONEUPTIME_EDITION")
            .is_some_and(|edition| edition.trim().eq_ignore_ascii_case("community"))
}

/// How the server was installed (`getServerInstallKind`).
pub fn server_install_kind(env: &EnvSource) -> &'static str {
    let set = |name: &str| env.get(name).is_some_and(|value| !value.trim().is_empty());
    let is_kubernetes = set("POD_NAME") || set("KUBERNETES_SERVICE_HOST");
    let installed_with = env
        .get("INSTALLED_WITH")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match (is_kubernetes, installed_with.as_str()) {
        (true, "docker-compose" | "docker-compose-quickstart") => "unknown",
        (true, _) => "kubernetes",
        (false, "docker-compose") => "docker-compose",
        (false, "docker-compose-quickstart") => "docker-compose-quickstart",
        (false, _) => "unknown",
    }
}

// ============================================================================
// The pages' stylesheet (FrontendTailwindStylesheet.ts)
// ============================================================================

/// Whether `name` is a compiled Tailwind stylesheet's (`TAILWIND_STYLESHEET_FILE_PATTERN`,
/// `/^tailwind-[0-9A-F]{12}\.css$/`).
pub fn is_tailwind_stylesheet_file_name(name: &str) -> bool {
    name.strip_prefix("tailwind-")
        .and_then(|rest| rest.strip_suffix(".css"))
        .is_some_and(|hash| {
            hash.len() == 12
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        })
}

/// The stylesheet a page of the app at `prefix` links (`findFrontendTailwindStylesheet`): the
/// one its build compiled into `dist`; none where it compiled none, or more than one.
pub fn tailwind_stylesheet_href(dist: &Path, prefix: &str) -> Option<String> {
    let names: Vec<String> = std::fs::read_dir(dist)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_tailwind_stylesheet_file_name(name))
        .collect();
    match names.as_slice() {
        [only] => Some(format!("{prefix}/dist/{only}")),
        _ => None,
    }
}
