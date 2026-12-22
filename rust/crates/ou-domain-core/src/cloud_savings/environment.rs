//! Whether a cloud resource is production (Node's `Types/Cloud/CloudResourceEnvironment.ts`).
//!
//! Acting on savings changes a customer's cloud, so it has to know what it must never touch
//! on its own: an off-hours schedule never stops production. Production on any sign of it;
//! non-production only on a sign of it, never because nothing says production; unknown
//! otherwise, read as production by every schedule and rule.
//!
//! The signs: the resource's own cloud tags (`environment`, `env`, `stage`, ...), its
//! account's Environment setting, and its OneUptime labels. A change nobody approves (an
//! off-hours schedule's stop) reads non-production only from the tags or the account's
//! setting, never from a label alone (#11347); a label that says production holds a
//! resource back whatever the rest says.

use serde_json::{Map, Value};

/// Stored on a savings action and an account: a wire contract.
pub const PRODUCTION: &str = "Production";
/// Stored on a savings action and an account: a wire contract.
pub const NON_PRODUCTION: &str = "NonProduction";
/// Stored on a savings action and an account: a wire contract.
pub const UNKNOWN: &str = "Unknown";

/// A resource's environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    /// Production: never stopped by a schedule.
    Production,
    /// Known not to be production.
    NonProduction,
    /// Nothing says: read as production.
    Unknown,
}

impl Environment {
    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Production => PRODUCTION,
            Self::NonProduction => NON_PRODUCTION,
            Self::Unknown => UNKNOWN,
        }
    }

    /// The stored word read back; anything else is unknown.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            PRODUCTION => Some(Self::Production),
            NON_PRODUCTION => Some(Self::NonProduction),
            UNKNOWN => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Where a resource's environment was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Its cloud tags.
    Tag,
    /// Its account's Environment setting.
    Account,
    /// Its OneUptime labels.
    Label,
    /// Nothing.
    None,
}

impl Source {
    /// The word the API sends (`CloudEnvironmentSource`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tag => "Tag",
            Self::Account => "Account",
            Self::Label => "Label",
            Self::None => "None",
        }
    }
}

/// A resource's environment and the sign that decided it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// What the signs say.
    pub environment: Environment,
    /// The sign that decided it.
    pub source: Source,
}

/// Both readings of one resource's signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readings {
    /// Every sign, labels' names included: what a person reads.
    pub reading: Reading,
    /// What a change nobody approves reads: non-production only from tags or the account.
    pub unattended: Reading,
}

/// The tag keys that name a resource's environment, compared without case and without
/// "-", "_", "." or spaces.
pub const ENVIRONMENT_TAG_KEYS: [&str; 10] = [
    "environment",
    "env",
    "stage",
    "tier",
    "appenv",
    "deploymentenvironment",
    "deploymentenvironmentname",
    "appenvironment",
    "environmentname",
    "envname",
];

/// The words that say production.
pub const PRODUCTION_WORDS: [&str; 4] = ["prod", "production", "prd", "live"];

/// The words that say not production.
pub const NON_PRODUCTION_WORDS: [&str; 39] = [
    "dev",
    "develop",
    "development",
    "devel",
    "test",
    "testing",
    "tst",
    "qa",
    "uat",
    "staging",
    "stage",
    "stg",
    "sandbox",
    "sbx",
    "demo",
    "preview",
    "nonprod",
    "nonproduction",
    "preprod",
    "preproduction",
    "perf",
    "performance",
    "load",
    "loadtest",
    "ci",
    "e2e",
    "lab",
    "playground",
    "experiment",
    "experimental",
    "integration",
    "int",
    "sit",
    "poc",
    "scratch",
    "temp",
    "ephemeral",
    "review",
    "training",
];

/// A key or word as compared: lower case, without "-", "_", "." or white space.
pub fn normalize_word(value: &str) -> String {
    value
        .chars()
        .filter(|c| !(c.is_whitespace() || matches!(c, '.' | '_' | '-')))
        .flat_map(char::to_lowercase)
        .collect()
}

/// What a value says: the whole value first ("non-prod" is one word), then each word in it
/// ("prod-eu-1"): a production word anywhere wins.
pub fn read_word(value: &str) -> Environment {
    let whole = normalize_word(value);
    if whole.is_empty() {
        return Environment::Unknown;
    }
    if PRODUCTION_WORDS.contains(&whole.as_str()) {
        return Environment::Production;
    }
    if NON_PRODUCTION_WORDS.contains(&whole.as_str()) {
        return Environment::NonProduction;
    }
    let lower = value.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|w| PRODUCTION_WORDS.contains(w)) {
        return Environment::Production;
    }
    if words.iter().any(|w| NON_PRODUCTION_WORDS.contains(w)) {
        return Environment::NonProduction;
    }
    Environment::Unknown
}

/// Several signs as one: production wins, then non-production, then unknown.
pub fn combine(signs: impl IntoIterator<Item = Environment>) -> Environment {
    let mut non_production = false;
    for sign in signs {
        match sign {
            Environment::Production => return Environment::Production,
            Environment::NonProduction => non_production = true,
            Environment::Unknown => {}
        }
    }
    if non_production {
        Environment::NonProduction
    } else {
        Environment::Unknown
    }
}

/// What a resource's cloud tags say of its environment.
pub fn read_tags(tags: Option<&Map<String, Value>>) -> Environment {
    combine(tags.into_iter().flatten().filter_map(|(key, value)| {
        let key = normalize_word(key);
        if !ENVIRONMENT_TAG_KEYS.contains(&key.as_str()) {
            return None;
        }
        value.as_str().map(read_word)
    }))
}

/// What a resource's OneUptime labels say: a label named for its environment ("Production",
/// "Staging"), or one written `env: dev`.
pub fn read_labels(names: &[String]) -> Environment {
    combine(names.iter().map(|name| {
        let whole = normalize_word(name);
        if PRODUCTION_WORDS.contains(&whole.as_str()) {
            return Environment::Production;
        }
        if NON_PRODUCTION_WORDS.contains(&whole.as_str()) {
            return Environment::NonProduction;
        }
        if let Some(index) = name.find([':', '=']) {
            if index > 0 {
                let key = normalize_word(&name[..index]);
                if ENVIRONMENT_TAG_KEYS.contains(&key.as_str()) {
                    return read_word(&name[index + 1..]);
                }
            }
        }
        Environment::Unknown
    }))
}

fn read_from(signs: &[(Environment, Source)], non_production_from: &[Source]) -> Reading {
    if let Some((environment, source)) = signs
        .iter()
        .find(|(environment, _)| *environment == Environment::Production)
    {
        return Reading {
            environment: *environment,
            source: *source,
        };
    }
    if let Some((environment, source)) = signs.iter().find(|(environment, source)| {
        *environment == Environment::NonProduction && non_production_from.contains(source)
    }) {
        return Reading {
            environment: *environment,
            source: *source,
        };
    }
    Reading {
        environment: Environment::Unknown,
        source: Source::None,
    }
}

/// Both readings of one resource's signs: its cloud tags, its account's Environment
/// setting and its labels' names.
pub fn readings(
    tags: Option<&Map<String, Value>>,
    account_environment: Option<&str>,
    label_names: &[String],
) -> Readings {
    let account = account_environment
        .and_then(Environment::parse)
        .unwrap_or(Environment::Unknown);
    let signs = [
        (read_tags(tags), Source::Tag),
        (account, Source::Account),
        (read_labels(label_names), Source::Label),
    ];
    Readings {
        reading: read_from(&signs, &[Source::Tag, Source::Account, Source::Label]),
        unattended: read_from(&signs, &[Source::Tag, Source::Account]),
    }
}

/// Whether a reading's non-production is its labels' alone.
pub fn is_non_production_only_by_labels(reading: &Reading) -> bool {
    reading.environment == Environment::NonProduction && reading.source == Source::Label
}

/// Why a change nobody approves may not be made to a resource now (Node's
/// `getCloudSavingsAiEnvironmentReason`), or `None` when it may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldReason {
    /// The resource is production.
    Production,
    /// Only its OneUptime labels say it is not production.
    OnlyLabelsSayNonProduction,
    /// Nothing says it is not production.
    EnvironmentNotKnown,
}

/// Why a change nobody approves is held for a resource, or `None` when it may be made.
pub fn hold_reason(readings: &Readings) -> Option<HoldReason> {
    if readings.reading.environment == Environment::Production
        || readings.unattended.environment == Environment::Production
    {
        return Some(HoldReason::Production);
    }
    if readings.reading.environment == Environment::NonProduction
        && readings.unattended.environment == Environment::NonProduction
    {
        return None;
    }
    if readings.reading.environment == Environment::NonProduction {
        Some(HoldReason::OnlyLabelsSayNonProduction)
    } else {
        Some(HoldReason::EnvironmentNotKnown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tags(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn words_are_read_whole_then_one_by_one() {
        assert_eq!(read_word("Non-Prod"), Environment::NonProduction);
        assert_eq!(read_word("prod-eu-1"), Environment::Production);
        assert_eq!(read_word("dev west"), Environment::NonProduction);
        assert_eq!(read_word("office-hours"), Environment::Unknown);
        assert_eq!(read_word(""), Environment::Unknown);
    }

    #[test]
    fn tags_name_the_environment_by_known_keys_only() {
        assert_eq!(
            read_tags(Some(&tags(json!({"Environment": "staging"})))),
            Environment::NonProduction
        );
        assert_eq!(
            read_tags(Some(&tags(json!({"deployment.environment": "prod"})))),
            Environment::Production
        );
        assert_eq!(
            read_tags(Some(&tags(json!({"Schedule": "dev"})))),
            Environment::Unknown
        );
        // Production wins over non-production.
        assert_eq!(
            read_tags(Some(&tags(json!({"env": "dev", "stage": "live"})))),
            Environment::Production
        );
    }

    #[test]
    fn labels_say_non_production_only_to_a_person() {
        let none = readings(None, None, &["Staging".to_string()]);
        assert_eq!(none.reading.environment, Environment::NonProduction);
        assert_eq!(none.reading.source, Source::Label);
        assert_eq!(none.unattended.environment, Environment::Unknown);
        assert_eq!(
            hold_reason(&none),
            Some(HoldReason::OnlyLabelsSayNonProduction)
        );
        assert!(is_non_production_only_by_labels(&none.reading));
    }

    #[test]
    fn a_production_label_holds_whatever_the_tags_say() {
        let both = readings(
            Some(&tags(json!({"env": "dev"}))),
            Some(NON_PRODUCTION),
            &["Production".to_string()],
        );
        assert_eq!(both.unattended.environment, Environment::Production);
        assert_eq!(hold_reason(&both), Some(HoldReason::Production));
    }

    #[test]
    fn tags_or_the_account_let_a_schedule_act() {
        let tagged = readings(Some(&tags(json!({"env": "dev"}))), None, &[]);
        assert_eq!(hold_reason(&tagged), None);
        let account = readings(None, Some(NON_PRODUCTION), &[]);
        assert_eq!(account.unattended.source, Source::Account);
        assert_eq!(hold_reason(&account), None);
        let nothing = readings(None, Some("Unknown"), &[]);
        assert_eq!(hold_reason(&nothing), Some(HoldReason::EnvironmentNotKnown));
    }

    #[test]
    fn labels_written_as_key_and_value_are_read() {
        assert_eq!(
            read_labels(&["env: dev".to_string()]),
            Environment::NonProduction
        );
        assert_eq!(
            read_labels(&["team=prod".to_string()]),
            Environment::Unknown
        );
    }
}
