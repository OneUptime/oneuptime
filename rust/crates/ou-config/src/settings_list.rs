//! Every setting of the list, and the value this process runs each with
//! (#14998, #12879, #12880): the Node release's `Settings.ts`,
//! `SettingValues.ts` and `EffectiveSettings.ts`.
//!
//! `npm run generate-settings` writes the list from
//! `Scripts/Settings/Config/Settings.ts` into `settings_list.json`: each
//! setting's type, its default and the values it takes, whether it is a
//! secret, whose it is, and the setting that replaced it. A value is read as
//! OneUptime's parsers read it ([`read_setting_value`]), and only ever said of
//! a setting that is not a secret: of a secret, only whether it is set
//! ([`SecretState`]).
//!
//! Each server process tells the others the settings it runs with at another
//! value than their default ([`process_settings`]), in the view Health >
//! Processes reads (`ou_admin::process_registry`), so Admin Dashboard >
//! Settings > Configuration can show a setting whose value differs between
//! roles or pods.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::{js, record_invalid_setting, EnvSource};

/// The list, as `npm run generate-settings` writes it.
const SETTINGS_LIST: &str = include_str!("settings_list.json");

/// The most settings a process tells the others it runs with
/// (`PROCESS_SETTINGS_KEPT`).
pub const PROCESS_SETTINGS_KEPT: usize = 400;

/// The longest value a process tells of one, in UTF-16 code units
/// (`PROCESS_SETTING_VALUE_LENGTH`).
pub const PROCESS_SETTING_VALUE_LENGTH: usize = 300;

/// The mark of every placeholder `config.example.env` ships
/// (`SHIPPED_PLACEHOLDER_MARK`).
pub const SHIPPED_PLACEHOLDER_MARK: &str = "please-change-this";

/// What a setting holds (`SettingType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingType {
    /// Any text.
    String,
    /// A whole number, written as one: 30, never 30s or 1e3.
    Integer,
    /// A number: 1.5, 0.25, 1e3.
    Number,
    /// A length of time, a whole number in the unit its name ends with.
    Duration,
    /// true or false.
    Boolean,
    /// One of a few words.
    Enum,
    /// A web address.
    Url,
    /// A host name or address.
    Host,
    /// A password, key or token.
    Secret,
}

/// Whose a setting is (`SettingOwner`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingOwner {
    /// OneUptime's: set in `config.env`, the chart's values or its `extraEnv`.
    OneUptime,
    /// The system's: `PATH`, `NODE_OPTIONS`, `HTTPS_PROXY`.
    Platform,
    /// Set for each container by OneUptime's compose files and chart: `APP_ROLE`.
    Internal,
}

/// A setting of the list (`SettingDefinition`), with what reading its value
/// needs.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingDefinition {
    /// The environment variable: `LOG_LEVEL`.
    pub name: String,
    /// What it holds.
    #[serde(rename = "type")]
    pub kind: SettingType,
    /// Its default, as `config.env` would hold it; `None` for none.
    #[serde(default, rename = "default")]
    pub default_value: Option<String>,
    /// A number's lowest value.
    #[serde(default)]
    pub min: Option<f64>,
    /// A number's highest value.
    #[serde(default)]
    pub max: Option<f64>,
    /// `min` itself is too low.
    #[serde(default)]
    pub is_min_excluded: bool,
    /// A whole number may be written in any form `Number` reads: `1e3`.
    #[serde(default)]
    pub is_any_number_form: bool,
    /// The words an enum takes.
    #[serde(default)]
    pub values: Vec<String>,
    /// Other spellings the server reads, each with what it reads it as, in
    /// their order: `WARNING` for `WARN`.
    #[serde(default)]
    pub aliases: Vec<(String, String)>,
    /// Read only as written: no other case, no white space around it.
    #[serde(default)]
    pub is_exact: bool,
    /// A secret: its value is never said (`isSecretSetting`).
    #[serde(default, rename = "secret")]
    pub is_secret: bool,
    /// Whose it is (`getSettingOwner`).
    pub owner: SettingOwner,
    /// The setting that replaced it: `VALKEY_HOST` for `REDIS_HOST`.
    #[serde(default)]
    pub replaced_by: Option<String>,
    /// The id of its group: `datastores` (`getSettingGroup`).
    #[serde(default)]
    pub group: String,
    /// What it is for, in one line, where the list says.
    #[serde(default)]
    pub description: Option<String>,
    /// What it takes, in words: "true or false", "a whole number, 1 or more"
    /// (`describeSettingValues`).
    #[serde(default)]
    pub takes: String,
    /// What a change to it needs (`getSettingRestart`).
    #[serde(default)]
    pub restart: SettingRestart,
    /// The guide a change to it needs, where setting it is not enough.
    #[serde(default)]
    pub guide: Option<String>,
    /// Only a starting value: once the Admin Dashboard's page at this path is
    /// saved, the page holds it (`SERVER_PRODUCTS`).
    #[serde(default)]
    pub starting_value_of: Option<String>,
    /// A starting value only a new server reads, once: that page holds it from
    /// then on, saved or not (`DISABLE_SIGNUP`).
    #[serde(default)]
    pub is_read_once: bool,
    /// While it is set, it decides over what the Admin Dashboard's page at
    /// this path saved (`GLOBAL_EMAIL_*`).
    #[serde(default)]
    pub overrides_page: Option<String>,
    /// The Helm chart's value that sets it, where the chart has one of its
    /// own; `extraEnv` sets it otherwise (`getSettingHelmValues`).
    #[serde(default)]
    pub helm_value: Option<String>,
}

/// What a change to a setting needs (`SettingRestart`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingRestart {
    /// Applies while OneUptime runs: a starting value, changed on its page of
    /// the Admin Dashboard.
    Live,
    /// Applies when the processes that read it start again with it: `npm
    /// start`, or `helm upgrade`.
    #[default]
    Process,
    /// More than a restart: its guide says what.
    Recreate,
}

impl SettingRestart {
    /// As the Configuration page's answer says it (`ConfigurationRestart`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Process => "process",
            Self::Recreate => "recreate",
        }
    }
}

/// A group of the list (`SettingGroupDefinition`): its anchor on the
/// Configuration page and its heading.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SettingGroup {
    /// `datastores`.
    pub id: String,
    /// `Datastores`, as `config.example.env` heads it.
    pub title: String,
}

#[derive(Deserialize)]
struct SettingsListFile {
    #[serde(default)]
    groups: Vec<SettingGroup>,
    settings: Vec<SettingDefinition>,
}

/// The list, read once, with the older names each setting replaced.
#[derive(Debug, Default)]
struct SettingsList {
    groups: Vec<SettingGroup>,
    settings: Vec<SettingDefinition>,
    older_names: HashMap<String, Vec<String>>,
}

fn list() -> &'static SettingsList {
    static LIST: OnceLock<SettingsList> = OnceLock::new();
    LIST.get_or_init(|| {
        // Made by the generator and held to it by this crate's tests: a list
        // that does not read is an empty one.
        let (groups, settings) = serde_json::from_str::<SettingsListFile>(SETTINGS_LIST)
            .map(|file| (file.groups, file.settings))
            .unwrap_or_default();
        // The older names each setting replaced, by the setting that replaced
        // them, in the list's order (`OLDER_NAMES`).
        let mut older_names: HashMap<String, Vec<String>> = HashMap::new();
        for setting in &settings {
            if let Some(replaced_by) = &setting.replaced_by {
                older_names
                    .entry(replaced_by.clone())
                    .or_default()
                    .push(setting.name.clone());
            }
        }
        SettingsList {
            groups,
            settings,
            older_names,
        }
    })
}

/// Every setting of the list, in its order (`SETTINGS`).
pub fn settings_list() -> &'static [SettingDefinition] {
    &list().settings
}

/// The groups of the list, in their order (`SETTING_GROUPS`).
pub fn setting_groups() -> &'static [SettingGroup] {
    &list().groups
}

/// The setting of the list named `name` (`getSettingDefinition`).
pub fn setting_definition(name: &str) -> Option<&'static SettingDefinition> {
    settings_list().iter().find(|setting| setting.name == name)
}

/// How a value set for a setting was read (`SettingValueState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingValueState {
    /// Empty or not there: its default applies.
    Unset,
    /// Read as written.
    Valid,
    /// Read, but spelt another way than OneUptime spells it: debug is DEBUG.
    Respelled,
    /// Not read: its default applies instead.
    Invalid,
}

/// A value as OneUptime reads it for a setting (`SettingValueReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingValueReading {
    /// How it was read.
    pub state: SettingValueState,
    /// Valid and respelled: the value as OneUptime reads it.
    pub value: Option<String>,
    /// Invalid: why, in the words of the server's log.
    pub reason: Option<String>,
    /// Invalid: what it takes: `["true", "false"]`, or
    /// `["a whole number, 1 or more"]`.
    pub expected: Option<Vec<String>>,
}

impl SettingValueReading {
    fn unset() -> Self {
        Self {
            state: SettingValueState::Unset,
            value: None,
            reason: None,
            expected: None,
        }
    }

    fn read(raw: &str, value: String) -> Self {
        Self {
            state: if raw == value {
                SettingValueState::Valid
            } else {
                SettingValueState::Respelled
            },
            value: Some(value),
            reason: None,
            expected: None,
        }
    }

    fn invalid(reason: String, expected: Vec<String>) -> Self {
        Self {
            state: SettingValueState::Invalid,
            value: None,
            reason: Some(reason),
            expected: Some(expected),
        }
    }
}

/// Where the value a setting runs with comes from (`SettingSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingSource {
    /// Not set, or set to a value OneUptime cannot read: its default.
    Default,
    /// `config.env` on Docker Compose; the chart's value or `extraEnv` on
    /// Kubernetes.
    Environment,
}

/// All that is ever said of a secret's value (`SecretState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretState {
    /// Set to a value of the install's own.
    Set,
    /// One this repository ships, which everybody knows: `please-change-this-...`.
    Placeholder,
    /// Not set.
    Unset,
}

/// A setting of the list as this process runs with it (`EffectiveSetting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveSetting {
    /// Its name.
    pub name: String,
    /// A secret.
    pub is_secret: bool,
    /// Not a secret: the value it runs with, as `config.env` would hold it,
    /// without the credentials of an address; `None` for none. A secret:
    /// always `None`.
    pub value: Option<String>,
    /// A secret: whether it is set, a placeholder or unset.
    pub secret_state: Option<SecretState>,
    /// Where its value comes from.
    pub source: SettingSource,
    /// The name the value was read from when it is not the setting's own:
    /// the older name it replaced (`REDIS_HOST` for `VALKEY_HOST`), or
    /// `NAME_FILE` for a secret read from a file.
    pub read_from: Option<String>,
    /// How the value set was read: unset when none is.
    pub state: SettingValueState,
    /// Invalid: why.
    pub reason: Option<String>,
    /// Invalid: what it takes.
    pub expected: Option<Vec<String>>,
}

/// Whether `raw` sets nothing: absent, or only white space (`isUnsetValue`).
fn is_unset(raw: Option<&str>) -> bool {
    raw.is_none_or(|raw| js::trim(raw).is_empty())
}

/// "a", "a or b", "a, b or c" (`listedValues`).
pub fn listed_values(values: &[String]) -> String {
    match values {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// Digits alone, with a minus sign: what `parseInt` reads whole.
fn is_whole_digits(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// The words the server's parsers use for a number out of its range; `None`
/// when in it (`rangeProblemOf`).
fn range_problem_of(definition: &SettingDefinition, value: f64) -> Option<String> {
    if let Some(min) = definition.min {
        if definition.is_min_excluded && value <= min {
            return Some(format!("must be more than {}", js::number_to_string(min)));
        }
        if !definition.is_min_excluded && value < min {
            return Some(format!("must be at least {}", js::number_to_string(min)));
        }
    }
    match definition.max {
        Some(max) if value > max => Some(format!("must be at most {}", js::number_to_string(max))),
        _ => None,
    }
}

/// What a number setting takes, in words: "a whole number, 1 or more"
/// (`numberExpected`).
fn number_expected(definition: &SettingDefinition, noun: &str) -> String {
    match (definition.min, definition.max) {
        (Some(min), Some(max)) => format!(
            "{noun} from {} to {}",
            js::number_to_string(min),
            js::number_to_string(max)
        ),
        (Some(min), None) if definition.is_min_excluded => {
            format!("{noun} more than {}", js::number_to_string(min))
        }
        (Some(min), None) => format!("{noun}, {} or more", js::number_to_string(min)),
        (None, Some(max)) => format!("{noun}, at most {}", js::number_to_string(max)),
        (None, None) => noun.to_string(),
    }
}

/// How OneUptime reads `raw` for the setting (`readSettingValue`). A setting
/// of any type but true-or-false, a word of a few, or a number (text, an
/// address, a secret) is read as written.
pub fn read_setting_value(
    definition: &SettingDefinition,
    raw: Option<&str>,
) -> SettingValueReading {
    let raw = match raw {
        Some(raw) if !is_unset(Some(raw)) => raw,
        _ => return SettingValueReading::unset(),
    };
    let trimmed = js::trim(raw);
    match definition.kind {
        SettingType::Boolean => {
            let mut read = if definition.is_exact {
                raw.to_string()
            } else {
                trimmed.to_lowercase()
            };
            // Another spelling the server reads as true or false: 0.
            if !definition.is_exact {
                if let Some((_, value)) = definition
                    .aliases
                    .iter()
                    .find(|(spelling, _)| *spelling == read)
                {
                    read = value.clone();
                }
            }
            if read == "true" || read == "false" {
                return SettingValueReading::read(raw, read);
            }
            SettingValueReading::invalid(
                if definition.is_exact {
                    "expected true or false, exactly as written"
                } else {
                    "expected true or false"
                }
                .to_string(),
                vec!["true".to_string(), "false".to_string()],
            )
        }
        SettingType::Enum => {
            let found = if definition.is_exact {
                definition
                    .values
                    .iter()
                    .find(|value| *value == raw)
                    .cloned()
            } else {
                let spelt = trimmed.to_lowercase();
                definition
                    .values
                    .iter()
                    .find(|candidate| candidate.to_lowercase() == spelt)
                    .or_else(|| {
                        definition
                            .aliases
                            .iter()
                            .find(|(spelling, _)| spelling.to_lowercase() == spelt)
                            .map(|(_, value)| value)
                    })
                    .cloned()
            };
            match found {
                Some(found) => SettingValueReading::read(raw, found),
                None => SettingValueReading::invalid(
                    format!(
                        "expected {}{}",
                        listed_values(&definition.values),
                        if definition.is_exact {
                            ", exactly as written"
                        } else {
                            ""
                        }
                    ),
                    definition.values.clone(),
                ),
            }
        }
        SettingType::Integer | SettingType::Duration | SettingType::Number => {
            let is_whole = definition.kind != SettingType::Number;
            // Digits alone, as parseIntEnvVar reads them, unless it is read as any number (1e3).
            let is_digits_only = is_whole && !definition.is_any_number_form;
            let value = js::number(trimmed);
            let noun = if is_whole {
                "a whole number"
            } else {
                "a number"
            };
            if (is_digits_only && !is_whole_digits(trimmed))
                || !value.is_finite()
                || (is_whole && !js::is_safe_integer(value))
            {
                return SettingValueReading::invalid(
                    if is_whole {
                        "expected a whole number"
                    } else {
                        "expected a number"
                    }
                    .to_string(),
                    vec![number_expected(definition, noun)],
                );
            }
            if let Some(problem) = range_problem_of(definition, value) {
                return SettingValueReading::invalid(
                    problem,
                    vec![number_expected(definition, noun)],
                );
            }
            SettingValueReading {
                state: SettingValueState::Valid,
                value: Some(js::number_to_string(value)),
                reason: None,
                expected: None,
            }
        }
        SettingType::String | SettingType::Url | SettingType::Host | SettingType::Secret => {
            SettingValueReading {
                state: SettingValueState::Valid,
                value: Some(raw.to_string()),
                reason: None,
                expected: None,
            }
        }
    }
}

/// Whether the switch `name` of the list is on when it is set to `raw`, by
/// what the list says of it: its default, how it is spelt, and what else is
/// read as true or false. A name the list does not hold is off.
pub fn is_switch_on(name: &str, raw: Option<&str>) -> bool {
    let setting = setting_definition(name).filter(|setting| setting.kind == SettingType::Boolean);
    setting.is_some_and(|setting| {
        let reading = read_setting_value(setting, raw);
        if reading.state == SettingValueState::Invalid {
            record_invalid_setting(name);
        }
        let value = reading.value.as_deref();
        value.or(setting.default_value.as_deref()) == Some("true")
    })
}

/// Whether a secret's value is one everybody knows: unset, "secret", or a
/// placeholder `config.example.env` ships (`getSecretState`).
pub fn secret_state(raw: Option<&str>) -> SecretState {
    match raw.map(js::trim) {
        None | Some("") => SecretState::Unset,
        Some(trimmed) if trimmed == "secret" || trimmed.contains(SHIPPED_PLACEHOLDER_MARK) => {
            SecretState::Placeholder
        }
        Some(_) => SecretState::Set,
    }
}

/// `value` with the user and password of each address in it taken out
/// (`withoutCredentials`): `https://user:password@host` is
/// `https://***@host`, whichever setting holds it. As the Node release's
/// `/([a-z][a-z0-9+.-]*:\/\/)([^/@\s]+)@/gi` replaced them: a scheme that
/// holds a letter, `://`, then what comes before the first `/`, `@` or
/// white space, when that is an `@`.
pub fn without_credentials(value: &str) -> String {
    let is_scheme_byte =
        |byte: u8| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'.' || byte == b'-';
    let bytes = value.as_bytes();
    let mut written = String::with_capacity(value.len());
    // Up to where `value` is written, and from where `://` is looked for.
    let mut copied = 0;
    let mut from = 0;
    while let Some(found) = value.get(from..).and_then(|rest| rest.find("://")) {
        let separator = from + found;
        let mut scheme_start = separator;
        while scheme_start > copied && is_scheme_byte(bytes[scheme_start - 1]) {
            scheme_start -= 1;
        }
        let has_scheme = bytes[scheme_start..separator]
            .iter()
            .any(u8::is_ascii_alphabetic);
        let credentials_start = separator + 3;
        let credentials_end = value[credentials_start..]
            .char_indices()
            .find(|(_, ch)| *ch == '/' || *ch == '@' || js::is_whitespace(*ch))
            .filter(|(at, ch)| *ch == '@' && *at > 0)
            .map(|(at, _)| credentials_start + at);
        match credentials_end {
            Some(at) if has_scheme => {
                written.push_str(&value[copied..credentials_start]);
                written.push_str("***@");
                copied = at + 1;
                from = copied;
            }
            _ => from = credentials_start,
        }
    }
    written.push_str(&value[copied..]);
    written
}

/// The value a setting runs with, and where it comes from
/// (`getEffectiveSetting`): the environment when set to a value OneUptime
/// reads, under its own name or an older one while its own is unset, else
/// its default. What a page of the Admin Dashboard saved for a setting that
/// is only its starting value is not read here.
pub fn effective_setting(
    definition: &SettingDefinition,
    env: &EnvSource,
    older_names: &[String],
) -> EffectiveSetting {
    let mut raw = env.get(&definition.name);
    let mut read_from: Option<String> = None;
    if is_unset(raw) {
        if let Some(older) = older_names
            .iter()
            .find(|older| !is_unset(env.get(older.as_str())))
        {
            raw = env.get(older.as_str());
            read_from = Some(older.clone());
        }
    }
    let reading = read_setting_value(definition, raw);
    let mut source = SettingSource::Default;
    let mut value = definition
        .default_value
        .clone()
        .filter(|default_value| !default_value.is_empty());
    if matches!(
        reading.state,
        SettingValueState::Valid | SettingValueState::Respelled
    ) {
        source = SettingSource::Environment;
        value = reading.value.clone();
    }
    // A secret read from its file (NAME_FILE, #12881): the file alone says it is set.
    let file_name = format!("{}_FILE", definition.name);
    let is_read_from_file = definition.is_secret && is_unset(raw) && !is_unset(env.get(&file_name));
    if is_read_from_file {
        source = SettingSource::Environment;
        read_from = Some(file_name);
    }
    EffectiveSetting {
        name: definition.name.clone(),
        is_secret: definition.is_secret,
        value: if definition.is_secret {
            None
        } else {
            value.as_deref().map(without_credentials)
        },
        secret_state: definition.is_secret.then(|| {
            if is_read_from_file {
                SecretState::Set
            } else {
                secret_state(raw)
            }
        }),
        source,
        read_from: if reading.state == SettingValueState::Unset && !is_read_from_file {
            None
        } else {
            read_from
        },
        state: reading.state,
        reason: reading.reason,
        expected: reading.expected,
    }
}

/// Each setting of the list, in its order, with the value it runs with and
/// where that comes from (`getEffectiveSettings`).
pub fn effective_settings(env: &EnvSource) -> Vec<EffectiveSetting> {
    let list = list();
    list.settings
        .iter()
        .map(|definition| {
            let older_names = list
                .older_names
                .get(&definition.name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            effective_setting(definition, env, older_names)
        })
        .collect()
}

/// The settings of OneUptime's own (not the system's, nor a secret) this
/// process runs with at another value than their default, by name
/// (`getProcessSettings`): what it tells the other processes, so the
/// Configuration page can show a setting whose value differs between roles
/// or pods. At most [`PROCESS_SETTINGS_KEPT`], each cut to
/// [`PROCESS_SETTING_VALUE_LENGTH`]; a character the cut splits in two is
/// written as U+FFFD, where Node wrote half of it.
pub fn process_settings(env: &EnvSource) -> BTreeMap<String, String> {
    let mut settings = BTreeMap::new();
    for (definition, setting) in settings_list().iter().zip(effective_settings(env)) {
        if settings.len() >= PROCESS_SETTINGS_KEPT
            || setting.is_secret
            || setting.source != SettingSource::Environment
            || definition.owner == SettingOwner::Platform
        {
            continue;
        }
        let Some(value) = setting.value else {
            continue;
        };
        if value == definition.default_value.as_deref().unwrap_or_default() {
            continue;
        }
        settings.insert(
            setting.name,
            js::substring(&value, PROCESS_SETTING_VALUE_LENGTH),
        );
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_switch_is_on_as_the_list_says_of_it() {
        for (name, raw, is_on) in [
            ("DISABLE_UPDATE_CHECK", None, false),
            ("DISABLE_UPDATE_CHECK", Some(" TRUE "), true),
            ("DISABLE_UPDATE_CHECK", Some("yes"), false),
            ("DISABLE_UPDATE_CHECK", Some("1"), false),
            // On by default: only false turns it off.
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", None, true),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", Some(""), true),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", Some("False"), false),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", Some("no"), true),
            // Exactly as written, as the ingress reads it.
            ("PROVISION_SSL", Some("true"), true),
            ("PROVISION_SSL", Some("True"), false),
            // Other words of the list.
            ("TELEMETRY_WAIT_FOR_ASYNC_INSERT", Some("0"), false),
            (
                "OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT",
                Some("span_only"),
                true,
            ),
            // No setting, and one that is no switch.
            ("NOT_A_SETTING_OF_ONEUPTIME", Some("true"), false),
            ("HOST", Some("true"), false),
        ] {
            assert_eq!(is_switch_on(name, raw), is_on, "{name}={raw:?}");
        }
        assert!(crate::invalid_settings().contains(&"DISABLE_UPDATE_CHECK".to_string()));
    }

    fn definition(name: &str, kind: SettingType) -> SettingDefinition {
        SettingDefinition {
            name: name.to_string(),
            kind,
            default_value: None,
            min: None,
            max: None,
            is_min_excluded: false,
            is_any_number_form: false,
            values: Vec::new(),
            aliases: Vec::new(),
            is_exact: false,
            is_secret: kind == SettingType::Secret,
            owner: SettingOwner::OneUptime,
            replaced_by: None,
            group: String::new(),
            description: None,
            takes: String::new(),
            restart: SettingRestart::default(),
            guide: None,
            starting_value_of: None,
            is_read_once: false,
            overrides_page: None,
            helm_value: None,
        }
    }

    fn reading(definition: &SettingDefinition, raw: &str) -> (SettingValueState, Option<String>) {
        let read = read_setting_value(definition, Some(raw));
        (read.state, read.value)
    }

    fn valid(value: &str) -> (SettingValueState, Option<String>) {
        (SettingValueState::Valid, Some(value.to_string()))
    }

    fn respelled(value: &str) -> (SettingValueState, Option<String>) {
        (SettingValueState::Respelled, Some(value.to_string()))
    }

    fn invalid() -> (SettingValueState, Option<String>) {
        (SettingValueState::Invalid, None)
    }

    /// The environment of Node's `EffectiveSettings.test.ts`.
    fn env() -> EnvSource {
        EnvSource::from_pairs([
            ("LOG_LEVEL", "debug"),
            ("DISABLE_INSTANCE_CHECK_IN", "yes"),
            ("HOST", "oneuptime.acme.org"),
            ("ENCRYPTION_SECRET", "a-real-encryption-secret-value"),
            ("DATABASE_PASSWORD", "a-real-database-password"),
            ("ONEUPTIME_SECRET", "please-change-this-to-random-value"),
            ("REDIS_HOST", "cache.internal"),
            ("PATH", "/usr/local/bin:/usr/bin"),
        ])
    }

    #[test]
    fn the_list_is_read_whole_in_its_order() -> TestResult {
        let file: serde_json::Value = serde_json::from_str(SETTINGS_LIST)?;
        let listed = file["settings"].as_array().map_or(0, Vec::len);
        assert!(listed > 800, "{listed}");
        assert_eq!(settings_list().len(), listed);
        assert_eq!(settings_list()[0].name, "HOST");
        let mut names: Vec<&str> = settings_list().iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), listed);
        let log_level = setting_definition("LOG_LEVEL").ok_or("LOG_LEVEL")?;
        assert_eq!(log_level.kind, SettingType::Enum);
        assert_eq!(log_level.default_value.as_deref(), Some("INFO"));
        assert_eq!(
            log_level.aliases,
            vec![("WARNING".to_string(), "WARN".to_string())]
        );
        let secret = setting_definition("ENCRYPTION_SECRET").ok_or("ENCRYPTION_SECRET")?;
        assert!(secret.is_secret);
        assert_eq!(
            setting_definition("PATH").map(|s| s.owner),
            Some(SettingOwner::Platform)
        );
        assert_eq!(
            setting_definition("REDIS_HOST").and_then(|s| s.replaced_by.as_deref()),
            Some("VALKEY_HOST")
        );
        Ok(())
    }

    /// What the Configuration page says of each setting comes with the list
    /// (#15575): its group, of the groups in their order, its description,
    /// what it takes in words, what a change needs, and the Helm value or the
    /// page of the Admin Dashboard it goes with.
    #[test]
    fn the_list_says_what_the_configuration_page_says_of_each_setting() -> TestResult {
        let groups = setting_groups();
        assert!(groups.len() > 20, "{}", groups.len());
        assert_eq!(
            (groups[0].id.as_str(), groups[0].title.as_str()),
            ("host", "Start here")
        );
        for setting in settings_list() {
            assert!(
                groups.iter().any(|group| group.id == setting.group),
                "{} is in no group",
                setting.name
            );
            assert!(!setting.takes.is_empty(), "{} takes nothing", setting.name);
        }
        let log_level = setting_definition("LOG_LEVEL").ok_or("LOG_LEVEL")?;
        assert_eq!(log_level.group, "own-logs");
        assert_eq!(
            log_level.description.as_deref(),
            Some("How much each OneUptime service logs.")
        );
        assert_eq!(log_level.takes, "DEBUG, INFO, WARN, ERROR or OFF");
        assert_eq!(log_level.restart, SettingRestart::Process);
        assert_eq!(log_level.helm_value.as_deref(), Some("logLevel"));
        let products = setting_definition("SERVER_PRODUCTS").ok_or("SERVER_PRODUCTS")?;
        assert_eq!(products.restart, SettingRestart::Live);
        assert_eq!(
            products.starting_value_of.as_deref(),
            Some("/admin/settings/products")
        );
        let smtp = setting_definition("GLOBAL_EMAIL_SMTP_HOST").ok_or("GLOBAL_EMAIL_SMTP_HOST")?;
        assert_eq!(smtp.overrides_page.as_deref(), Some("/admin/settings/smtp"));
        assert!(settings_list()
            .iter()
            .any(|setting| setting.restart == SettingRestart::Recreate && setting.guide.is_some()));
        Ok(())
    }

    #[test]
    fn true_or_false_is_read_in_any_case_and_by_its_other_spellings() {
        let mut flag = definition("FLAG", SettingType::Boolean);
        flag.aliases = vec![("0".to_string(), "false".to_string())];
        assert_eq!(reading(&flag, "true"), valid("true"));
        assert_eq!(reading(&flag, " TRUE "), respelled("true"));
        assert_eq!(reading(&flag, "0"), respelled("false"));
        assert_eq!(reading(&flag, "yes"), invalid());
        let read = read_setting_value(&flag, Some("yes"));
        assert_eq!(read.reason.as_deref(), Some("expected true or false"));
        assert_eq!(
            read.expected,
            Some(vec!["true".to_string(), "false".to_string()])
        );
        flag.is_exact = true;
        assert_eq!(reading(&flag, "True"), invalid());
        assert_eq!(reading(&flag, "0"), invalid());
        assert_eq!(
            read_setting_value(&flag, Some(" true")).reason.as_deref(),
            Some("expected true or false, exactly as written")
        );
    }

    #[test]
    fn a_word_of_a_few_is_read_in_any_case_and_by_its_other_spellings() {
        let mut level = definition("LEVEL", SettingType::Enum);
        level.values = ["DEBUG", "INFO", "WARN"].map(String::from).to_vec();
        level.aliases = vec![("Warning".to_string(), "WARN".to_string())];
        assert_eq!(reading(&level, "INFO"), valid("INFO"));
        assert_eq!(reading(&level, "debug"), respelled("DEBUG"));
        assert_eq!(reading(&level, " warning "), respelled("WARN"));
        assert_eq!(reading(&level, "trace"), invalid());
        assert_eq!(
            read_setting_value(&level, Some("trace")).reason.as_deref(),
            Some("expected DEBUG, INFO or WARN")
        );
        level.is_exact = true;
        assert_eq!(reading(&level, "debug"), invalid());
        assert_eq!(
            read_setting_value(&level, Some("debug")).reason.as_deref(),
            Some("expected DEBUG, INFO or WARN, exactly as written")
        );
    }

    #[test]
    fn numbers_are_read_as_the_parsers_read_them_and_written_as_javascript_writes_them() {
        let mut count = definition("COUNT", SettingType::Integer);
        count.min = Some(1.0);
        assert_eq!(reading(&count, "0010"), valid("10"));
        assert_eq!(reading(&count, " 30 "), valid("30"));
        assert_eq!(reading(&count, "1e3"), invalid());
        assert_eq!(reading(&count, "30s"), invalid());
        assert_eq!(reading(&count, "9007199254740993"), invalid());
        let low = read_setting_value(&count, Some("0"));
        assert_eq!(low.reason.as_deref(), Some("must be at least 1"));
        assert_eq!(
            low.expected,
            Some(vec!["a whole number, 1 or more".to_string()])
        );
        count.is_any_number_form = true;
        assert_eq!(reading(&count, "1e3"), valid("1000"));
        assert_eq!(reading(&count, "1.5"), invalid());
        count.is_min_excluded = true;
        count.min = Some(0.0);
        count.max = Some(10.0);
        assert_eq!(
            read_setting_value(&count, Some("0")).reason.as_deref(),
            Some("must be more than 0")
        );
        assert_eq!(
            read_setting_value(&count, Some("11")).reason.as_deref(),
            Some("must be at most 10")
        );
        assert_eq!(
            read_setting_value(&count, Some("x")).expected,
            Some(vec!["a whole number from 0 to 10".to_string()])
        );
        let mut ratio = definition("RATIO", SettingType::Number);
        assert_eq!(reading(&ratio, "0.250"), valid("0.25"));
        assert_eq!(reading(&ratio, ".5"), valid("0.5"));
        assert_eq!(reading(&ratio, "Infinity"), invalid());
        assert_eq!(
            read_setting_value(&ratio, Some("half")).reason.as_deref(),
            Some("expected a number")
        );
        ratio.max = Some(1.0);
        assert_eq!(
            read_setting_value(&ratio, Some("half")).expected,
            Some(vec!["a number, at most 1".to_string()])
        );
    }

    #[test]
    fn text_is_read_as_written_and_empty_is_unset() {
        let text = definition("TEXT", SettingType::String);
        assert_eq!(reading(&text, "  spaced  "), valid("  spaced  "));
        assert_eq!(
            read_setting_value(&text, Some(" \u{a0}\t")).state,
            SettingValueState::Unset
        );
        assert_eq!(
            read_setting_value(&text, None).state,
            SettingValueState::Unset
        );
    }

    #[test]
    fn a_secret_is_said_to_be_set_a_placeholder_or_unset() {
        assert_eq!(secret_state(None), SecretState::Unset);
        assert_eq!(secret_state(Some("  ")), SecretState::Unset);
        assert_eq!(secret_state(Some(" secret ")), SecretState::Placeholder);
        assert_eq!(
            secret_state(Some("please-change-this-to-random-value")),
            SecretState::Placeholder
        );
        assert_eq!(secret_state(Some("a-real-one")), SecretState::Set);
    }

    #[test]
    fn the_credentials_of_an_address_are_taken_out() {
        assert_eq!(
            without_credentials("https://user:password@host.example/path"),
            "https://***@host.example/path"
        );
        assert_eq!(
            without_credentials("redis://:pw@a:6379,REDIS://u:p@b:6379"),
            "redis://***@a:6379,REDIS://***@b:6379"
        );
        // No credentials, or none before the path or a space.
        for unchanged in [
            "https://host.example/a@b",
            "https://host.example",
            "mailto:someone@example.com",
            "https://@host",
            "1://user@host",
            "a b://user @host",
            "a://b://c",
        ] {
            assert_eq!(without_credentials(unchanged), unchanged);
        }
        // The scheme may begin with a digit or sign, so long as a letter is in it.
        assert_eq!(without_credentials("x+1://u@h"), "x+1://***@h");
        assert_eq!(without_credentials("1x://u@h"), "1x://***@h");
        assert_eq!(without_credentials("a://b://c@d"), "a://b://***@d");
        // A scheme's letters are a to z: é is none, ü may be a user's.
        assert_eq!(without_credentials("é://u@h"), "é://u@h");
        assert_eq!(without_credentials("sé+a://ü:p@h ok"), "sé+a://***@h ok");
    }

    #[test]
    fn a_setting_runs_with_its_value_its_older_names_or_its_default() -> TestResult {
        let env = env();
        let settings = effective_settings(&env);
        assert_eq!(settings.len(), settings_list().len());
        let of = |name: &str| {
            settings
                .iter()
                .find(|setting| setting.name == name)
                .cloned()
                .ok_or(format!("{name} is not listed"))
        };
        let level = of("LOG_LEVEL")?;
        assert_eq!(level.value.as_deref(), Some("DEBUG"));
        assert_eq!(level.source, SettingSource::Environment);
        assert_eq!(level.state, SettingValueState::Respelled);
        let check_in = of("DISABLE_INSTANCE_CHECK_IN")?;
        assert_eq!(check_in.source, SettingSource::Default);
        assert_eq!(check_in.state, SettingValueState::Invalid);
        let valkey = of("VALKEY_HOST")?;
        assert_eq!(valkey.value.as_deref(), Some("cache.internal"));
        assert_eq!(valkey.read_from.as_deref(), Some("REDIS_HOST"));
        let secret = of("ENCRYPTION_SECRET")?;
        assert_eq!(secret.value, None);
        assert_eq!(secret.secret_state, Some(SecretState::Set));
        assert_eq!(
            of("ONEUPTIME_SECRET")?.secret_state,
            Some(SecretState::Placeholder)
        );
        let port = of("VALKEY_PORT")?;
        assert_eq!(port.source, SettingSource::Default);
        assert_eq!(port.read_from, None);
        // A secret read from its file.
        let from_file = EnvSource::from_pairs([("DATABASE_PASSWORD_FILE", "/run/secrets/db")]);
        let password = effective_settings(&from_file)
            .into_iter()
            .find(|setting| setting.name == "DATABASE_PASSWORD")
            .ok_or("DATABASE_PASSWORD")?;
        assert_eq!(password.source, SettingSource::Environment);
        assert_eq!(password.secret_state, Some(SecretState::Set));
        assert_eq!(
            password.read_from.as_deref(),
            Some("DATABASE_PASSWORD_FILE")
        );
        Ok(())
    }

    #[test]
    fn a_process_tells_the_settings_of_oneuptime_it_runs_with_at_another_value_than_their_default()
    {
        let settings = process_settings(&env());
        assert_eq!(settings.get("LOG_LEVEL").map(String::as_str), Some("DEBUG"));
        assert_eq!(
            settings.get("HOST").map(String::as_str),
            Some("oneuptime.acme.org")
        );
        // Read under the name it replaced, it runs with it all the same.
        assert_eq!(
            settings.get("VALKEY_HOST").map(String::as_str),
            Some("cache.internal")
        );
        // Left at its default, by a value it cannot read.
        assert_eq!(settings.get("DISABLE_INSTANCE_CHECK_IN"), None);
        // The system's own.
        assert_eq!(settings.get("PATH"), None);
        // Set to its default.
        let at_default = process_settings(&EnvSource::from_pairs([("HOST", "localhost")]));
        assert_eq!(at_default.get("HOST"), None);
    }

    #[test]
    fn a_process_never_tells_a_secret_and_at_most_the_settings_kept() {
        let settings = process_settings(&env());
        let text = format!("{settings:?}");
        for secret in [
            "a-real-encryption-secret-value",
            "a-real-database-password",
            "please-change-this-to-random-value",
        ] {
            assert!(!text.contains(secret), "{secret}");
        }
        assert_eq!(settings.get("ENCRYPTION_SECRET"), None);
        // Every setting of the list set to a value of its own it reads: at most 400 told.
        let everything = EnvSource::from_pairs(
            settings_list()
                .iter()
                .map(|setting| (setting.name.clone(), own_value(setting))),
        );
        let told = process_settings(&everything);
        assert_eq!(told.len(), PROCESS_SETTINGS_KEPT);
        assert!(told.keys().all(|name| setting_definition(name)
            .is_some_and(|s| !s.is_secret && s.owner != SettingOwner::Platform)));
    }

    /// A value `setting` reads, and not its default where it can be another.
    fn own_value(setting: &SettingDefinition) -> String {
        let default_value = setting.default_value.as_deref().unwrap_or_default();
        match setting.kind {
            SettingType::Boolean if default_value == "true" => "false".to_string(),
            SettingType::Boolean => "true".to_string(),
            SettingType::Enum => setting
                .values
                .iter()
                .find(|value| *value != default_value)
                .cloned()
                .unwrap_or_default(),
            SettingType::Integer | SettingType::Duration | SettingType::Number => {
                js::number_to_string(setting.max.unwrap_or(987_654.0))
            }
            _ => format!("{}-own", setting.name),
        }
    }

    #[test]
    fn a_long_value_is_cut_and_an_address_loses_its_credentials() {
        let long = "x".repeat(PROCESS_SETTING_VALUE_LENGTH + 50);
        let settings = process_settings(&EnvSource::from_pairs([
            ("HOST", long.as_str()),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "https://user:token@otel.example/v1",
            ),
        ]));
        assert_eq!(
            settings.get("HOST").map(|value| value.chars().count()),
            Some(PROCESS_SETTING_VALUE_LENGTH)
        );
        assert_eq!(
            settings
                .get("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT")
                .map(String::as_str),
            Some("https://***@otel.example/v1")
        );

        assert_eq!(SettingRestart::Live.as_str(), "live");
        assert_eq!(SettingRestart::Process.as_str(), "process");
        assert_eq!(SettingRestart::Recreate.as_str(), "recreate");
        assert_eq!(listed_values(&[]), "");
        assert_eq!(listed_values(&["one".to_string()]), "one");
        if let Some(base) = settings_list().first().cloned() {
            let strict_min_def = SettingDefinition {
                kind: SettingType::Number,
                min: Some(0.0),
                max: None,
                is_min_excluded: true,
                ..base
            };
            let reading = read_setting_value(&strict_min_def, Some("not-a-number"));
            assert!(
                reading
                    .expected
                    .as_deref()
                    .is_some_and(|es| es.iter().any(|e| e.contains("more than 0"))),
                "{reading:?}"
            );
        }
    }
}
