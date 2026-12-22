//! Frontend environment script generation, Vite entry script/stylesheet discovery,
//! and in-memory frontend resolver for standalone/test setups.

use super::*;
use crate::tls::normalize_hostname;
use async_trait::async_trait;
use ou_config::EnvSource;
use std::collections::{BTreeMap, HashMap};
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

/// The names in this process's environment, which an [`EnvSource`] cannot list.
pub fn process_environment_names() -> Vec<String> {
    std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect()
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
    let mut warnings = Vec::new();
    for name in FRONTEND_SWITCHES {
        if variables.contains_key(*name) {
            let on = env.parse_switch(name, false, false, &mut warnings);
            variables.insert((*name).to_string(), on.to_string());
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
    env.get("LETS_ENCRYPT_ACCOUNT_KEY")
        .is_some_and(|key| !key.trim().is_empty())
        || env.get("PROVISION_SSL") == Some("true")
        || env
            .get("CUSTOM_DOMAIN_CERTIFICATES")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("letsencrypt"))
}

/// Whether the Enterprise Edition was asked for (`isEnterpriseEditionRequested`).
pub fn is_enterprise_edition_requested(env: &EnvSource) -> bool {
    env.get("IS_ENTERPRISE_EDITION") == Some("true")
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
// The pages' entry script and stylesheet (FrontendEntryScript.ts,
// FrontendTailwindStylesheet.ts) and the image's layout
// ============================================================================

/// The entry script's name before builds were hashed (`UNHASHED_ENTRY_SCRIPT_FILE_NAME`).
pub const UNHASHED_ENTRY_SCRIPT_FILE_NAME: &str = "Index.js";

/// The build's manifest in `dist/`, naming the entry script (`BUILD_MANIFEST_FILE_NAME`).
pub const BUILD_MANIFEST_FILE_NAME: &str = "build.json";

/// The Tailwind runtime a page loads where its build compiled no stylesheet.
pub const TAILWIND_RUNTIME_FILE: &str = "tailwind-3.4.5.js";

/// Where the image keeps the App's files when `ONEUPTIME_FILES_ROOT` does not say (the Node
/// image's `/usr/src`).
pub const DEFAULT_IMAGE_FILES_ROOT: &str = "/usr/src";

/// Whether `name` is an entry script's (`ENTRY_SCRIPT_FILE_PATTERN`,
/// `/^Index(?:-[A-Z0-9]{8,})?\.js$/`).
pub fn is_entry_script_file_name(name: &str) -> bool {
    let Some(rest) = name
        .strip_suffix(".js")
        .and_then(|stem| stem.strip_prefix("Index"))
    else {
        return false;
    };
    rest.is_empty()
        || rest.strip_prefix('-').is_some_and(|hash| {
            hash.len() >= 8
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
}

/// The entry script a page of the app at `prefix` loads (`createFrontendEntryScriptLocator`):
/// the one its build's `dist/build.json` names, else `Index.js`.
pub fn entry_script_src(dist: Option<&Path>, prefix: &str) -> String {
    let named = dist
        .and_then(|dist| std::fs::read_to_string(dist.join(BUILD_MANIFEST_FILE_NAME)).ok())
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|manifest| manifest.get("entry")?.as_str().map(str::to_string))
        .filter(|entry| is_entry_script_file_name(entry));
    format!(
        "{prefix}/dist/{}",
        named.as_deref().unwrap_or(UNHASHED_ENTRY_SCRIPT_FILE_NAME)
    )
}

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

/// Where the image keeps the App's files: `ONEUPTIME_FILES_ROOT`, else `/usr/src`.
pub fn image_files_root() -> PathBuf {
    files_root_from(std::env::var("ONEUPTIME_FILES_ROOT").ok())
}

/// The files root a `ONEUPTIME_FILES_ROOT` value names: `/usr/src` when it is
/// unset or blank.
pub fn files_root_from(value: Option<String>) -> PathBuf {
    PathBuf::from(
        value
            .filter(|root| !root.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_IMAGE_FILES_ROOT.to_string()),
    )
}

/// Each SPA's `public/` directory under `root`, where the Node image keeps it
/// (`<root>/app/FeatureSet/<folder>/public`).
pub fn image_app_public_dirs(root: &Path) -> HashMap<SpaApp, PathBuf> {
    SpaApp::ALL
        .iter()
        .map(|&app| {
            (
                app,
                root.join("app")
                    .join("FeatureSet")
                    .join(app.folder())
                    .join("public"),
            )
        })
        .collect()
}

pub(super) fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Default in-memory domain resolver for standalone / test setups.
#[derive(Debug, Default)]
pub struct InMemoryFrontendResolver {
    /// Custom domain map (`lowercase host -> CustomDomainKind`).
    pub custom_domains: HashMap<String, CustomDomainKind>,
    /// Status page records (`id or host -> StatusPageDocumentMeta`).
    pub status_pages: HashMap<String, StatusPageDocumentMeta>,
    /// Public dashboard records (`id or host -> PublicDashboardDocumentMeta`).
    pub public_dashboards: HashMap<String, PublicDashboardDocumentMeta>,
    /// Whether first-account setup redirect is active.
    pub first_account_setup: bool,
    /// Live sessions by access token; any other token is invalid.
    pub sessions: HashMap<String, RequestSession>,
    /// Why sessions cannot be read just now, if they cannot.
    pub session_read_error: Option<SessionReadError>,
    /// The names of the forms whose domains these are (`lowercase host -> name`), shown to
    /// every visitor.
    pub form_names: HashMap<String, String>,
    /// The status pages whose own code is served on these hosts (`lowercase host -> id`).
    pub customization_hosts: HashMap<String, String>,
    /// Optional explicit RSS feed datasets (`id or host -> StatusPageRssFeedData`).
    pub rss_feeds: HashMap<String, StatusPageRssFeedData>,
    /// Optional explicit maintenance calendar datasets (`id or host -> StatusPageMaintenanceFeedData`).
    pub maintenance_calendars: HashMap<String, StatusPageMaintenanceFeedData>,
}

#[async_trait]
impl FrontendDomainResolver for InMemoryFrontendResolver {
    async fn resolve_custom_domain(&self, raw_host: &str) -> Option<CustomDomainKind> {
        let host = normalize_hostname(raw_host);
        self.custom_domains.get(&host).cloned()
    }

    /// A page it knows, by its id or a host; none for an empty name; and for any other
    /// name, that no page answers.
    async fn resolve_status_page(
        &self,
        id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta> {
        let key = normalize_hostname(id_or_host);
        let known = self.status_pages.get(&key);
        let known = known.or_else(|| self.status_pages.get(id_or_host)).cloned();
        (!key.is_empty()).then(|| known.unwrap_or_else(StatusPageDocumentMeta::not_found))
    }

    /// A dashboard it knows, answered as [`Self::resolve_status_page`] answers a page.
    async fn resolve_public_dashboard(
        &self,
        id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta> {
        let key = normalize_hostname(id_or_host);
        let known = self.public_dashboards.get(&key);
        let known = known
            .or_else(|| self.public_dashboards.get(id_or_host))
            .cloned();
        (!key.is_empty()).then(|| known.unwrap_or_else(PublicDashboardDocumentMeta::not_found))
    }

    async fn form_name_on_custom_domain(
        &self,
        hostname: &str,
        _client_ip: Option<&str>,
    ) -> Option<String> {
        self.form_names.get(&normalize_hostname(hostname)).cloned()
    }

    async fn can_serve_status_page_customizations(
        &self,
        raw_host: &str,
        status_page_id: &str,
    ) -> bool {
        self.customization_hosts
            .get(&normalize_hostname(raw_host))
            .is_some_and(|id| id.eq_ignore_ascii_case(status_page_id))
    }

    async fn needs_first_account_setup(&self) -> bool {
        self.first_account_setup
    }

    async fn read_session(&self, headers: &HeaderMap) -> Result<RequestSession, SessionReadError> {
        let Some(token) = request_access_token(headers) else {
            return Ok(RequestSession::None);
        };
        if let Some(error) = &self.session_read_error {
            return Err(error.clone());
        }
        Ok(self
            .sessions
            .get(token)
            .copied()
            .unwrap_or(RequestSession::Invalid))
    }

    async fn load_status_page_rss_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageRssFeedData> {
        let key = normalize_hostname(id_or_host);
        if key.is_empty() {
            return None;
        }
        let meta = self
            .status_pages
            .get(&key)
            .or_else(|| self.status_pages.get(id_or_host));
        if meta.is_some_and(|m| m.is_archived_or_missing) {
            return None;
        }
        let direct = self
            .rss_feeds
            .get(&key)
            .or_else(|| self.rss_feeds.get(id_or_host))
            .or_else(|| {
                meta.and_then(|m| {
                    let norm_id = normalize_hostname(&m.id);
                    self.rss_feeds
                        .get(&norm_id)
                        .or_else(|| self.rss_feeds.get(&m.id))
                })
            })
            .cloned();
        if let Some(mut data) = direct {
            if is_preview {
                data.is_search_engine_indexing_enabled = false;
            }
            if !data.can_read() {
                data.incidents.clear();
                data.episodes.clear();
                data.announcements.clear();
                data.scheduled_maintenances.clear();
            }
            return Some(data);
        }
        let meta = meta?;
        Some(StatusPageRssFeedData {
            status_page_id: if is_preview {
                id_or_host.to_string()
            } else {
                meta.id.clone()
            },
            title: meta.title.clone(),
            description: meta.description.clone(),
            is_search_engine_indexing_enabled: !is_preview && meta.allow_search_engine_indexing,
            is_open_to_everyone: meta.is_open_to_everyone,
            ..StatusPageRssFeedData::default()
        })
    }

    async fn load_status_page_maintenance_calendar_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        event_id: Option<&str>,
        _headers: &HeaderMap,
        _client_ip: Option<IpAddr>,
    ) -> Option<StatusPageMaintenanceFeedData> {
        let key = normalize_hostname(id_or_host);
        if key.is_empty() {
            return None;
        }
        let meta = self
            .status_pages
            .get(&key)
            .or_else(|| self.status_pages.get(id_or_host));
        if meta.is_some_and(|m| m.is_archived_or_missing) {
            return None;
        }
        let direct = self
            .maintenance_calendars
            .get(&key)
            .or_else(|| self.maintenance_calendars.get(id_or_host))
            .or_else(|| {
                meta.and_then(|m| {
                    let norm_id = normalize_hostname(&m.id);
                    self.maintenance_calendars
                        .get(&norm_id)
                        .or_else(|| self.maintenance_calendars.get(&m.id))
                })
            })
            .cloned();
        if let Some(mut data) = direct {
            if !data.can_read() || !data.shows_maintenance {
                data.events.clear();
            } else if let Some(eid) = event_id {
                let wanted = eid.trim().to_ascii_lowercase();
                data.events
                    .retain(|ev| ev.id.trim().to_ascii_lowercase() == wanted);
            }
            return Some(data);
        }
        let meta = meta?;
        Some(StatusPageMaintenanceFeedData {
            status_page_id: if is_preview {
                id_or_host.to_string()
            } else {
                meta.id.clone()
            },
            page_title: meta.title.clone(),
            is_open_to_everyone: meta.is_open_to_everyone,
            shows_maintenance: true,
            ..StatusPageMaintenanceFeedData::default()
        })
    }
}
