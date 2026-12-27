//! `GET /api/admin/configuration`: Admin Dashboard > Settings > Configuration
//! (#12880, #15575), worked out as Node's `getConfigurationAnswer` did it
//! (`App/API/AdminConfiguration.ts`, `Common/Server/Config/ConfigurationPage.ts`):
//! every setting of OneUptime's own of the list (`ou_config::settings_list`,
//! which `npm run generate-settings` writes from
//! `Scripts/Settings/Config/Settings.ts`) with the value it runs with, where
//! that comes from, whether OneUptime could read it, what a change needs, the
//! exact line that changes it on this server, and its value in each role where
//! OneUptime's processes do not all run with the same one (as each says in its
//! view of the process registry, `config.settings`).
//!
//! CRITICAL SECURITY INVARIANT: no secret's value is in any part of the answer
//! (passwords, keys, tokens, an address's credentials): a secret is only
//! `set`, a `placeholder` or `unset`, with `value: null`, and is in neither
//! copy.

use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_config::settings_list::{
    effective_settings, setting_definition, setting_groups, EffectiveSetting, SecretState,
    SettingDefinition, SettingOwner, SettingSource, SettingType, SettingValueState,
};
use ou_config::setup::InstallKind;
use ou_config::{js, EnvSource};
use serde::Serialize;
use url::Url;

use crate::AdminState;

/// What a value is written as when a change's line cannot say it: a secret's,
/// or a setting with none.
const NEW_VALUE: &str = "<new value>";

/// The value one role's processes run a setting with, where they do not all
/// agree (`ConfigurationRoleValue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationRoleValue {
    /// `APP_ROLE`: all, ingest, telemetry-writer, status-page or worker.
    pub role: String,
    /// Its value there; `None` for unset.
    pub value: Option<String>,
    /// The pods (Kubernetes) or containers (Docker Compose) that run with it.
    pub hosts: Vec<String>,
}

/// One setting of the answer (`ConfigurationRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationRow {
    /// Its environment variable.
    pub name: String,
    /// The id of its group in `groups`.
    pub group: String,
    /// What it is for, in one line, where the list says.
    pub description: Option<String>,
    /// What it takes, in words: "true or false", "a whole number, 1 or more".
    pub takes: String,
    /// A secret: its value is never said.
    pub is_secret: bool,
    /// Not a secret: the value it runs with; `None` for none. A secret: always `None`.
    pub value: Option<String>,
    /// A secret: `set`, `placeholder` or `unset`. Not a secret: `None`.
    pub secret_state: Option<&'static str>,
    /// Its default, not a secret's; `None` for none.
    pub default_value: Option<String>,
    /// `default` or `environment`.
    pub source: &'static str,
    /// The older name or `NAME_FILE` the value was read from, when not its own.
    pub read_from: Option<String>,
    /// A value OneUptime cannot read, so it runs with its default, or a secret
    /// still at its placeholder: why.
    pub warning: Option<String>,
    /// `live`, `process` or `recreate`.
    pub restart: &'static str,
    /// The guide a change to it needs, when a restart is not enough.
    pub guide: Option<String>,
    /// The Admin Dashboard page that holds its value, or that it overrides.
    pub page: Option<String>,
    /// Only a new server reads it, once: `page` holds the value from then on.
    pub is_read_once: bool,
    /// The exact line that changes it on this server: in `config.env`, or in
    /// `values.yaml`.
    pub change: String,
    /// Its value in each role, when OneUptime's processes do not all run with
    /// the same one.
    pub roles: Vec<ConfigurationRoleValue>,
}

/// A group of the answer (`ConfigurationGroup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigurationGroup {
    /// Its anchor: `datastores`.
    pub id: String,
    /// Its heading.
    pub title: String,
}

/// What `GET /api/admin/configuration` answers (`ConfigurationAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationAnswer {
    /// `docker-compose`, `docker-compose-quickstart`, `kubernetes` or `unknown`.
    pub install_kind: String,
    /// The groups its settings are in, in the list's order.
    pub groups: Vec<ConfigurationGroup>,
    /// Every setting of OneUptime's own, in the list's order.
    pub settings: Vec<ConfigurationRow>,
    /// The settings set to another value than their default, secrets left
    /// out, as lines of `config.env`.
    pub copy_as_config_env: String,
    /// The same, as the Helm chart's `values.yaml`.
    pub copy_as_values_yaml: String,
    /// Whether OneUptime's processes said what they run with.
    pub has_roles: bool,
}

/// What one process runs with, as its view in the process registry says it
/// (`ProcessSettingsView`): `settings` is `None` from a process that does not
/// say them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSettingsView {
    /// Its `APP_ROLE`.
    pub role: String,
    /// Its pod or container.
    pub hostname: String,
    /// The settings it runs with at another value than their default.
    pub settings: Option<BTreeMap<String, String>>,
}

/// The settings this process runs with, worked out once as it starts (its
/// environment does not change while it runs): the answer but for each
/// setting's value in each role, which the processes' views give at each ask.
#[derive(Debug, Clone)]
pub struct AdminConfigSnapshot {
    /// How the server was installed, as the answer names it.
    pub install_kind: String,
    /// The rows, `roles` empty.
    pub rows: Vec<ConfigurationRow>,
    /// What the support bundle says of the same settings: `config`,
    /// `configWarnings` and `settings`.
    pub bundle: crate::support_bundle::BundleSettings,
}

impl AdminConfigSnapshot {
    /// The settings `env` gives this process, on the install `env` says.
    pub fn from_env(env: &EnvSource) -> Self {
        let install_kind =
            crate::health_catalogue::install_kind_name(InstallKind::from_env(env)).to_string();
        let rows = effective_settings(env)
            .iter()
            .filter_map(|setting| {
                let definition = setting_definition(&setting.name)?;
                // The system's own names, and those OneUptime sets for each
                // container, are no one's to change.
                (definition.owner == SettingOwner::OneUptime && !definition.group.is_empty())
                    .then(|| row_of(definition, setting, env, &install_kind))
            })
            .collect();
        Self {
            install_kind,
            rows,
            bundle: crate::support_bundle::BundleSettings::from_env(env),
        }
    }

    /// The answer, with each setting's value in each role as `views` say it.
    pub fn answer(&self, views: &[ProcessSettingsView]) -> ConfigurationAnswer {
        let settings: Vec<ConfigurationRow> = self
            .rows
            .iter()
            .map(|row| {
                let mut row = row.clone();
                if !row.is_secret {
                    row.roles = roles_of(&row, views);
                }
                row
            })
            .collect();
        let groups = setting_groups()
            .iter()
            .filter(|group| settings.iter().any(|row| row.group == group.id))
            .map(|group| ConfigurationGroup {
                id: group.id.clone(),
                title: group.title.clone(),
            })
            .collect();
        let changed: Vec<&ConfigurationRow> =
            settings.iter().filter(|row| is_changed(row)).collect();
        ConfigurationAnswer {
            install_kind: self.install_kind.clone(),
            groups,
            copy_as_config_env: changed
                .iter()
                .map(|row| format!("{}={}\n", row.name, row.value.as_deref().unwrap_or("")))
                .collect(),
            copy_as_values_yaml: values_yaml_of(&changed),
            settings,
            has_roles: views.iter().any(|view| view.settings.is_some()),
        }
    }
}

/// A setting's row, as this process runs with it.
fn row_of(
    definition: &SettingDefinition,
    setting: &EffectiveSetting,
    env: &EnvSource,
    install_kind: &str,
) -> ConfigurationRow {
    let default_value = definition
        .default_value
        .clone()
        .filter(|value| !setting.is_secret && !value.is_empty());
    let value = if setting.is_secret {
        None
    } else {
        setting.value.clone()
    };
    let change = change_of(definition, value.as_deref(), install_kind);
    ConfigurationRow {
        name: setting.name.clone(),
        group: definition.group.clone(),
        description: definition
            .description
            .clone()
            .filter(|description| !description.is_empty()),
        takes: definition.takes.clone(),
        is_secret: setting.is_secret,
        value,
        secret_state: setting
            .secret_state
            .filter(|_| setting.is_secret)
            .map(secret_state_name),
        default_value,
        source: match setting.source {
            SettingSource::Default => "default",
            SettingSource::Environment => "environment",
        },
        read_from: setting.read_from.clone(),
        warning: warning_of(definition, setting, env),
        restart: definition.restart.as_str(),
        guide: definition.guide.clone(),
        page: definition
            .starting_value_of
            .clone()
            .or_else(|| definition.overrides_page.clone()),
        is_read_once: definition.is_read_once,
        change,
        roles: Vec::new(),
    }
}

pub(crate) const fn secret_state_name(state: SecretState) -> &'static str {
    match state {
        SecretState::Set => "set",
        SecretState::Placeholder => "placeholder",
        SecretState::Unset => "unset",
    }
}

/// Why a value is worth a look (`warningOf`): one OneUptime cannot read, or a
/// secret still at its placeholder.
fn warning_of(
    definition: &SettingDefinition,
    setting: &EffectiveSetting,
    env: &EnvSource,
) -> Option<String> {
    if setting.state == SettingValueState::Invalid {
        let read_from = setting.read_from.as_deref().unwrap_or(&definition.name);
        let raw = js::trim(env.get(read_from).unwrap_or_default());
        let shown = if setting.is_secret {
            definition.name.clone()
        } else {
            format!("{}={raw}", definition.name)
        };
        let runs_with = if definition.starting_value_of.is_some() {
            "a new server starts with"
        } else {
            "it runs with"
        };
        return Some(format!(
            "{shown} is not a value OneUptime reads ({}), so {runs_with} {} instead.",
            setting.reason.as_deref().unwrap_or_default(),
            setting.value.as_deref().unwrap_or("none"),
        ));
    }
    (setting.is_secret && setting.secret_state == Some(SecretState::Placeholder)).then(|| {
        format!(
            "{} is still the placeholder config.example.env ships, which everybody knows.",
            definition.name
        )
    })
}

/// Whether YAML reads `value` as itself (`yamlValueOf`): a switch or a number.
fn yaml_value_of(definition: &SettingDefinition, value: &str) -> String {
    let is_plain_number = || {
        let digits = value.strip_prefix('-').unwrap_or(value);
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "1"));
        !whole.is_empty()
            && !fraction.is_empty()
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && fraction.bytes().all(|byte| byte.is_ascii_digit())
    };
    let is_plain = match definition.kind {
        SettingType::Boolean => value == "true" || value == "false",
        SettingType::Integer | SettingType::Number | SettingType::Duration => is_plain_number(),
        _ => false,
    };
    if is_plain {
        value.to_string()
    } else {
        json_string(value)
    }
}

/// `JSON.stringify` of a string.
fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

/// The exact line that changes it on this server (`changeOf`).
fn change_of(definition: &SettingDefinition, value: Option<&str>, install_kind: &str) -> String {
    if let Some(page) = &definition.starting_value_of {
        return format!(
            "On its page, {page}: {} in config.env or the Helm chart is only the value a new server starts with.",
            definition.name
        );
    }
    let shown = match value {
        Some(value) if !definition.is_secret => value,
        _ => NEW_VALUE,
    };
    if install_kind == "kubernetes" {
        return match &definition.helm_value {
            Some(helm_value) => format!(
                "{helm_value}: {} in values.yaml, then helm upgrade",
                if shown == NEW_VALUE {
                    shown.to_string()
                } else {
                    yaml_value_of(definition, shown)
                }
            ),
            None => format!(
                "extraEnv: [{{ name: {}, value: {} }}] in values.yaml, then helm upgrade",
                definition.name,
                json_string(shown)
            ),
        };
    }
    format!("{}={shown} in config.env, then npm start", definition.name)
}

/// Its value in each role, where OneUptime's processes do not all run with
/// the same one (`rolesOf`): empty while they agree, or did not say. A process
/// says only the settings it runs with at another value than their default.
fn roles_of(row: &ConfigurationRow, views: &[ProcessSettingsView]) -> Vec<ConfigurationRoleValue> {
    let default_value = setting_definition(&row.name)
        .and_then(|definition| definition.default_value.clone())
        .filter(|value| !value.is_empty());
    let mut by_role_and_value: Vec<ConfigurationRoleValue> = Vec::new();
    let mut values: Vec<Option<String>> = Vec::new();
    for view in views {
        let Some(settings) = &view.settings else {
            continue;
        };
        let value = settings
            .get(&row.name)
            .cloned()
            .or_else(|| default_value.clone());
        // Unset and empty are one value, as Node's key made them.
        let key = value.clone().filter(|value| !value.is_empty());
        if !values.contains(&key) {
            values.push(key.clone());
        }
        match by_role_and_value.iter_mut().find(|known| {
            known.role == view.role && known.value.clone().filter(|value| !value.is_empty()) == key
        }) {
            Some(known) => known.hosts.push(view.hostname.clone()),
            None => by_role_and_value.push(ConfigurationRoleValue {
                role: view.role.clone(),
                value,
                hosts: vec![view.hostname.clone()],
            }),
        }
    }
    if values.len() < 2 {
        return Vec::new();
    }
    // By role, keeping the order they were met in within a role, as a stable sort does.
    by_role_and_value.sort_by(|a, b| a.role.cmp(&b.role));
    by_role_and_value
}

/// Whether a copy holds it (`isChanged`): a setting of OneUptime's own set to
/// another value than its default, never a secret.
fn is_changed(row: &ConfigurationRow) -> bool {
    !row.is_secret
        && row.source == "environment"
        && row
            .value
            .as_deref()
            .is_some_and(|value| value != row.default_value.as_deref().unwrap_or(""))
}

/// A node of the values a copy writes: a value, or the values under a key.
enum YamlNode {
    Value(String),
    Map(Vec<(String, YamlNode)>),
}

/// `values.yaml` for the changed settings (`valuesYamlOf`): each at its chart
/// value, the rest as `extraEnv`.
fn values_yaml_of(rows: &[&ConfigurationRow]) -> String {
    let mut tree: Vec<(String, YamlNode)> = Vec::new();
    let mut extra_env: Vec<String> = Vec::new();
    for row in rows {
        let definition = setting_definition(&row.name);
        let value = row.value.as_deref().unwrap_or("");
        let Some((definition, helm_value)) =
            definition.and_then(|definition| Some((definition, definition.helm_value.as_ref()?)))
        else {
            extra_env.push(format!(
                "  - name: {}\n    value: {}",
                row.name,
                json_string(value)
            ));
            continue;
        };
        let keys: Vec<&str> = helm_value.split('.').collect();
        let Some((last, parents)) = keys.split_last() else {
            continue;
        };
        let mut at = &mut tree;
        for key in parents {
            let index = match at.iter().position(|(known, _)| known == key) {
                Some(index) => {
                    // A value where a map goes is replaced by one, as JavaScript's object is.
                    if !matches!(at[index].1, YamlNode::Map(_)) {
                        at[index].1 = YamlNode::Map(Vec::new());
                    }
                    index
                }
                None => {
                    at.push(((*key).to_string(), YamlNode::Map(Vec::new())));
                    at.len() - 1
                }
            };
            at = match &mut at[index].1 {
                YamlNode::Map(children) => children,
                YamlNode::Value(_) => return String::new(),
            };
        }
        let leaf = YamlNode::Value(yaml_value_of(definition, value));
        match at.iter().position(|(known, _)| known == last) {
            Some(index) => at[index].1 = leaf,
            None => at.push(((*last).to_string(), leaf)),
        }
    }
    let mut lines: Vec<String> = Vec::new();
    write_yaml(&tree, "", &mut lines);
    if !extra_env.is_empty() {
        lines.push("extraEnv:".to_string());
        lines.extend(extra_env);
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

fn write_yaml(nodes: &[(String, YamlNode)], indent: &str, lines: &mut Vec<String>) {
    for (key, node) in nodes {
        match node {
            YamlNode::Map(children) => {
                lines.push(format!("{indent}{key}:"));
                write_yaml(children, &format!("{indent}  "), lines);
            }
            YamlNode::Value(value) => lines.push(format!("{indent}{key}: {value}")),
        }
    }
}

/// Strips embedded password credentials from URL values (e.g. `postgres://u:pw@h/db` -> `postgres://u:***@h/db`).
pub fn redact_url_credentials(raw: &str) -> String {
    if let Ok(mut parsed) = Url::parse(raw) {
        if parsed.password().is_some() {
            let _ = parsed.set_password(Some("***"));
            return parsed.to_string();
        }
    }
    raw.to_string()
}

/// What each server process says it runs with, from the process registry:
/// none while Valkey cannot be read.
async fn process_settings_views(state: &AdminState) -> Vec<ProcessSettingsView> {
    crate::admin_health_routes::read_process_fleet(state)
        .await
        .map(|fleet| {
            fleet
                .running
                .into_iter()
                .map(|running| ProcessSettingsView {
                    role: running.view.role,
                    hostname: running.view.hostname,
                    settings: running.view.config.and_then(|config| config.settings),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `GET /api/admin/configuration`.
pub(crate) async fn handle_get(State(state): State<AdminState>) -> Response {
    let views = process_settings_views(&state).await;
    let answer = state.config_snapshot().answer(&views);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(&answer).unwrap_or_else(|_| "{}".to_string());
    (StatusCode::OK, headers, body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), String>;

    fn snapshot(pairs: &[(&str, &str)]) -> AdminConfigSnapshot {
        AdminConfigSnapshot::from_env(&EnvSource::from_pairs(pairs.iter().copied()))
    }

    fn row<'a>(
        answer: &'a ConfigurationAnswer,
        name: &str,
    ) -> Result<&'a ConfigurationRow, String> {
        answer
            .settings
            .iter()
            .find(|row| row.name == name)
            .ok_or_else(|| format!("no row {name}"))
    }

    fn view(role: &str, host: &str, settings: &[(&str, &str)]) -> ProcessSettingsView {
        ProcessSettingsView {
            role: role.to_string(),
            hostname: host.to_string(),
            settings: Some(
                settings
                    .iter()
                    .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                    .collect(),
            ),
        }
    }

    /// Every setting of OneUptime's own of the list is answered, in its group,
    /// and no other: the system's names and the ones OneUptime sets for each
    /// container are no one's to change.
    #[test]
    fn every_setting_of_oneuptimes_own_is_answered_in_its_group() {
        let answer = snapshot(&[]).answer(&[]);
        assert!(answer.settings.len() > 500, "{}", answer.settings.len());
        assert!(answer.settings.iter().any(|row| row.name == "HOST"));
        assert!(!answer.settings.iter().any(|row| row.name == "PATH"));
        assert!(!answer.settings.iter().any(|row| row.name == "APP_ROLE"));
        for row in &answer.settings {
            assert!(
                answer.groups.iter().any(|group| group.id == row.group),
                "{}",
                row.name
            );
        }
        assert_eq!(answer.groups[0].id, "host");
        assert!(!answer.has_roles);
        assert_eq!(answer.copy_as_config_env, "");
        assert_eq!(answer.copy_as_values_yaml, "");
    }

    /// A value set is said with where it comes from, the line that changes it
    /// on each install, and it is in both copies; one OneUptime cannot read is
    /// worth a look; a secret's value is never said, nor copied.
    #[test]
    fn a_value_set_is_said_with_its_change_and_copied_and_a_secret_never() -> TestResult {
        let pairs = [
            ("LOG_LEVEL", "DEBUG"),
            ("TRUSTED_PROXY_HOPS", "two"),
            ("ENCRYPTION_SECRET", "please-change-this-to-random-value"),
            ("ONEUPTIME_SECRET", "a-cluster-key-of-its-own"),
            ("DATABASE_MAX_OPEN_CONNECTIONS", "80"),
        ];
        let compose = snapshot(&pairs).answer(&[]);
        let log_level = row(&compose, "LOG_LEVEL")?;
        assert_eq!(
            (
                log_level.value.as_deref(),
                log_level.source,
                log_level.default_value.as_deref()
            ),
            (Some("DEBUG"), "environment", Some("INFO"))
        );
        assert_eq!(
            log_level.change,
            "LOG_LEVEL=DEBUG in config.env, then npm start"
        );
        assert_eq!(log_level.restart, "process");
        assert_eq!(log_level.takes, "DEBUG, INFO, WARN, ERROR or OFF");
        let hops = row(&compose, "TRUSTED_PROXY_HOPS")?;
        assert_eq!(hops.source, "default");
        assert!(
            hops.warning.as_deref().is_some_and(|warning| warning
                .starts_with("TRUSTED_PROXY_HOPS=two is not a value OneUptime reads (")
                && warning.ends_with("so it runs with 1 instead.")),
            "{:?}",
            hops.warning
        );
        let secret = row(&compose, "ENCRYPTION_SECRET")?;
        assert_eq!(
            (
                secret.is_secret,
                secret.value.as_deref(),
                secret.secret_state
            ),
            (true, None, Some("placeholder"))
        );
        assert_eq!(secret.default_value, None);
        assert_eq!(
            secret.warning.as_deref(),
            Some("ENCRYPTION_SECRET is still the placeholder config.example.env ships, which everybody knows.")
        );
        assert_eq!(
            secret.change,
            "ENCRYPTION_SECRET=<new value> in config.env, then npm start"
        );
        assert_eq!(row(&compose, "ONEUPTIME_SECRET")?.secret_state, Some("set"));
        // The settings set to a value of their own, no secret and none OneUptime cannot read.
        let mut copied: Vec<&str> = compose.copy_as_config_env.lines().collect();
        copied.sort_unstable();
        assert_eq!(
            copied,
            vec!["DATABASE_MAX_OPEN_CONNECTIONS=80", "LOG_LEVEL=DEBUG"]
        );
        let text = serde_json::to_string(&compose).map_err(|error| error.to_string())?;
        assert!(!text.contains("please-change-this"));
        assert!(!text.contains("a-cluster-key-of-its-own"));

        let kubernetes = AdminConfigSnapshot::from_env(&EnvSource::from_pairs(
            pairs
                .iter()
                .copied()
                .chain([("KUBERNETES_SERVICE_HOST", "10.0.0.1")]),
        ))
        .answer(&[]);
        assert_eq!(kubernetes.install_kind, "kubernetes");
        assert_eq!(
            row(&kubernetes, "LOG_LEVEL")?.change,
            "logLevel: \"DEBUG\" in values.yaml, then helm upgrade"
        );
        assert!(kubernetes
            .copy_as_values_yaml
            .contains("logLevel: \"DEBUG\"\n"));
        assert!(kubernetes
            .copy_as_values_yaml
            .contains("extraEnv:\n  - name: DATABASE_MAX_OPEN_CONNECTIONS\n    value: \"80\""));
        Ok(())
    }

    /// A starting value a page holds is changed there, on every install: no
    /// restart is said to change it.
    #[test]
    fn a_starting_value_is_changed_on_its_page() -> TestResult {
        let compose = [("SERVER_PRODUCTS", "monitors"), ("DISABLE_SIGNUP", "yes")];
        let mut kubernetes = compose.to_vec();
        kubernetes.push(("KUBERNETES_SERVICE_HOST", "10.0.0.1"));
        for pairs in [compose.to_vec(), kubernetes] {
            let answer = snapshot(&pairs).answer(&[]);
            for (name, page, is_read_once) in [
                ("SERVER_PRODUCTS", "/admin/settings/products", false),
                ("DISABLE_SIGNUP", "/admin/settings/authentication", true),
                ("SMTP_HOST", "/admin/settings/smtp", true),
                ("TWILIO_AUTH_TOKEN", "/admin/settings/call-and-sms", true),
            ] {
                let setting = row(&answer, name)?;
                assert_eq!(setting.restart, "live");
                assert_eq!(setting.page.as_deref(), Some(page));
                assert_eq!(setting.is_read_once, is_read_once);
                assert_eq!(
                    setting.change,
                    format!("On its page, {page}: {name} in config.env or the Helm chart is only the value a new server starts with.")
                );
            }
            assert_eq!(
                row(&answer, "DISABLE_SIGNUP")?.warning.as_deref(),
                Some("DISABLE_SIGNUP=yes is not a value OneUptime reads (expected true or false), so a new server starts with false instead.")
            );
        }
        Ok(())
    }

    /// Its value in each role, where the processes do not all run with the
    /// same one: the role's hosts; none while they agree; a process that says
    /// nothing counts for nothing.
    #[test]
    fn a_setting_whose_roles_differ_says_each_roles_value() -> TestResult {
        let views = [
            view("app", "app-1", &[("LOG_LEVEL", "DEBUG")]),
            view("worker", "worker-1", &[]),
            view("app", "app-2", &[("LOG_LEVEL", "DEBUG")]),
            ProcessSettingsView {
                role: "ingest".to_string(),
                hostname: "ingest-1".to_string(),
                settings: None,
            },
        ];
        let answer = snapshot(&[]).answer(&views);
        assert!(answer.has_roles);
        assert_eq!(
            row(&answer, "LOG_LEVEL")?.roles,
            vec![
                ConfigurationRoleValue {
                    role: "app".to_string(),
                    value: Some("DEBUG".to_string()),
                    hosts: vec!["app-1".to_string(), "app-2".to_string()],
                },
                ConfigurationRoleValue {
                    role: "worker".to_string(),
                    value: Some("INFO".to_string()),
                    hosts: vec!["worker-1".to_string()],
                },
            ]
        );
        assert!(row(&answer, "HOST")?.roles.is_empty());
        assert!(row(&answer, "ENCRYPTION_SECRET")?.roles.is_empty());
        Ok(())
    }

    #[test]
    fn a_value_yaml_reads_as_itself_is_written_plain() -> TestResult {
        let (Some(integer), Some(switch), Some(text)) = (
            setting_definition("DATABASE_MAX_OPEN_CONNECTIONS"),
            setting_definition("PROVISION_SSL"),
            setting_definition("HOST"),
        ) else {
            return Err("the list holds these settings".to_string());
        };
        assert_eq!(yaml_value_of(integer, "80"), "80");
        assert_eq!(yaml_value_of(integer, "1e3"), "\"1e3\"");
        assert_eq!(yaml_value_of(integer, "-1.5"), "-1.5");
        assert_eq!(yaml_value_of(switch, "true"), "true");
        assert_eq!(yaml_value_of(switch, "TRUE"), "\"TRUE\"");
        assert_eq!(yaml_value_of(text, "80"), "\"80\"");
        Ok(())
    }
}
