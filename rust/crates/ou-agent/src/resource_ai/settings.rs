//! What the settings of a resource or host AI agent name, and what is missing or wrong in them
//! (Node's `parseConfig` and `resolveIdentity`), in the words of its log and of `/status`. With
//! anything missing the agent stays up, does nothing and sends its key nowhere.

use super::{AiResourceType, ResourceAiConfig, MAX_POSTURE_STRING_LENGTH};
use crate::ai_agent::ingest::without_login;
use crate::data_observability::{DATABASE_SERVER_ADDRESS_ENV, DATABASE_SYSTEM_ENV};
use crate::database_identity::DATABASE_SERVER_ID_ENV;
use ou_config::EnvSource;
use url::Url;

/// Where a person sets what is missing.
const WHERE_TO_SET: &str =
    "in the .env file the AI agent shares with the collector (or the agent container's environment)";

/// The settings a key can come from, in the order they are read.
const KEY_SETTINGS: [&str; 5] = [
    "ONEUPTIME_AI_AGENT_KEY",
    "ONEUPTIME_INGESTION_KEY",
    "ONEUPTIME_TELEMETRY_INGESTION_KEY",
    "ONEUPTIME_API_KEY",
    "ONEUPTIME_SERVICE_TOKEN",
];

/// The settings that say which kind of resource the agent serves, in the order they are read.
const KIND_SETTINGS: [&str; 3] = [
    "ONEUPTIME_AI_AGENT_RESOURCE_TYPE",
    "ONEUPTIME_RESOURCE_TYPE",
    "RESOURCE_TYPE",
];

/// The settings that name the resource whatever its kind, in the order they are read.
const NAME_SETTINGS: [&str; 2] = ["ONEUPTIME_AI_AGENT_RESOURCE_NAME", "RESOURCE_IDENTIFIER"];

/// The first of `names` that is set, and what it says.
fn first_set(
    env: &EnvSource,
    names: impl IntoIterator<Item = &'static str>,
) -> Option<(&'static str, String)> {
    let mut names = names.into_iter();
    names.find_map(|name| Some((name, env.get_non_empty(name)?)))
}

/// The key the agent registers with: its own, or the one the collector beside it uses.
pub(super) fn key_of(env: &EnvSource) -> Option<String> {
    first_set(env, KEY_SETTINGS).map(|(_, key)| key)
}

/// The kind of resource the settings name, else `default_type`: none when what they name is no
/// kind the agent knows, for that is never guessed.
pub(super) fn kind_of(
    env: &EnvSource,
    default_type: Option<AiResourceType>,
) -> Option<AiResourceType> {
    match first_set(env, KIND_SETTINGS) {
        Some((_, kind)) => AiResourceType::parse(&kind),
        None => default_type,
    }
}

/// The name the settings give the resource whatever its kind.
pub(super) fn given_name(env: &EnvSource) -> Option<String> {
    first_set(env, NAME_SETTINGS).map(|(_, name)| name)
}

/// The name the settings give a resource of `kind`: the given one, or the one its collector
/// reports. Another kind's name, or the agent's own container, never stands in for it.
pub(super) fn name_of(env: &EnvSource, kind: Option<AiResourceType>) -> String {
    let of_kind = || {
        let settings = kind?.info().identity_env_vars;
        first_set(env, settings.iter().copied()).map(|(_, name)| name)
    };
    given_name(env).or_else(of_kind).unwrap_or_default()
}

/// The settings a message is about, as a person knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NamedSettings {
    /// Where the agent's key came from.
    pub(super) key: &'static str,
    /// Where the name of its resource came from, or could.
    pub(super) identity: String,
}

impl NamedSettings {
    pub(super) fn of(env: &EnvSource, kind: Option<AiResourceType>) -> Self {
        let of_kind = kind.map_or(&[][..], |kind| kind.info().identity_env_vars);
        let names = NAME_SETTINGS.into_iter().chain(of_kind.iter().copied());
        let identity = first_set(env, names).map_or_else(
            || [of_kind, &NAME_SETTINGS[..1]].concat().join(" / "),
            |(name, _)| name.to_string(),
        );
        Self {
            key: first_set(env, KEY_SETTINGS).map_or("ONEUPTIME_INGESTION_KEY", |(name, _)| name),
            identity,
        }
    }
}

/// What `ONEUPTIME_AI_AGENT_RESOURCE_TYPE` can be.
pub(super) fn known_kinds() -> String {
    let kinds = AiResourceType::ALL.map(|kind| kind.info().agent_alias);
    kinds.join(", ")
}

/// What keeps the agent from starting, each with what to set.
pub(super) fn problems_of(config: &ResourceAiConfig, env: &EnvSource) -> Vec<String> {
    let has_key = !config.ingestion_key.trim().is_empty();
    let resource = match config.resource_type {
        Some(kind) => identity_problems(config, kind, env),
        None => vec![kind_problem(env)],
    };
    address_problem(&config.oneuptime_url)
        .into_iter()
        .chain((!has_key).then(key_problem))
        .chain(resource)
        .collect()
}

fn address_problem(url: &str) -> Option<String> {
    let set =
        format!("Set it {WHERE_TO_SET} to your OneUptime address, e.g. https://oneuptime.com.");
    if url.is_empty() {
        return Some(format!("ONEUPTIME_URL is not set. {set}"));
    }
    let is_http = Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"));
    let shown = without_login(url);
    (!is_http).then(|| format!("ONEUPTIME_URL=\"{shown}\" is not an http(s) URL. {set}"))
}

fn key_problem() -> String {
    let settings = KEY_SETTINGS.join(", ");
    format!("None of {settings} is set. Set one of them {WHERE_TO_SET} to the telemetry ingestion key the collector uses (a Cloud AI agent's setup command sets ONEUPTIME_AI_AGENT_KEY to its account's own key).")
}

fn kind_problem(env: &EnvSource) -> String {
    let kinds = known_kinds();
    match first_set(env, KIND_SETTINGS) {
        Some((name, kind)) => format!("{name}=\"{kind}\" is not a resource type this agent knows. Set it to one of: {kinds}."),
        None => format!("ONEUPTIME_AI_AGENT_RESOURCE_TYPE is not set. Set it to the kind of resource this agent serves: {kinds}."),
    }
}

fn identity_problems(
    config: &ResourceAiConfig,
    kind: AiResourceType,
    env: &EnvSource,
) -> Vec<String> {
    if let Some(problem) = &config.identity_problem {
        return vec![problem.clone()];
    }
    let info = kind.info();
    let (noun, name) = (info.sentence_name, config.resource_identifier.trim());
    let length = name.encode_utf16().count();
    if length > MAX_POSTURE_STRING_LENGTH {
        let setting = NamedSettings::of(env, Some(kind)).identity;
        return vec![format!("The {noun} identity from {setting} is {length} characters long; OneUptime accepts at most {MAX_POSTURE_STRING_LENGTH}.")];
    }
    if length > 0 || kind.is_named_by_its_agent() {
        return Vec::new();
    }
    if kind == AiResourceType::DatabaseServer {
        return database_problems(env);
    }
    let (settings, given) = (info.identity_env_vars.join(" / "), NAME_SETTINGS[0]);
    vec![format!("{settings} is not set. Set it {WHERE_TO_SET} to the name the {noun}'s collector reports (or set {given}), so the agent serves the same {noun} in OneUptime.")]
}

/// A database is named by its engine and address together, or by its id in OneUptime.
fn database_problems(env: &EnvSource) -> Vec<String> {
    let needed = [
        (
            DATABASE_SYSTEM_ENV,
            "the database engine (postgresql, mysql, redis, mongodb, ...)",
        ),
        (
            DATABASE_SERVER_ADDRESS_ENV,
            "the host name your applications use for this database",
        ),
    ];
    let missing = needed
        .into_iter()
        .filter(|(name, _)| env.get_non_empty(name).is_none());
    let problem = |(name, what)| {
        format!("{name} is not set. Set it {WHERE_TO_SET} to {what}, or set {DATABASE_SERVER_ID_ENV} to the database's id in OneUptime.")
    };
    missing.map(problem).collect()
}

/// What to say of a resource that has the name its collector gives everyone who set none
/// (`describeDefaultIdentity`): the agent serves it all the same.
pub(super) fn shared_name_warning(config: &ResourceAiConfig, setting: &str) -> Option<String> {
    let (kind, name) = (config.resource_type?, &config.resource_identifier);
    let noun = kind.info().sentence_name;
    kind.is_default_identity(name).then(|| format!("This {noun} is named \"{name}\", the collector's default ({setting}). Every {noun} installed with the default reports into the same OneUptime resource, so commands for it could reach any of them. Set {setting} to a name unique to this {noun} on both the collector and the AI agent."))
}
