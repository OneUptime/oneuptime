//! The Slack and Microsoft Teams apps this server runs with (#12944, Node's
//! `Types/Workspace/WorkspaceAppHealth`,
//! `Server/Utils/Workspace/WorkspaceAppHealthStatus` and
//! `MicrosoftTeams/MicrosoftTeamsAppCheck`).
//!
//! A self-hosted server runs its own Slack app (`SLACK_APP_CLIENT_ID`,
//! `_CLIENT_SECRET`, `_SIGNING_SECRET`) and its own Microsoft Entra app for
//! Teams (`MICROSOFT_TEAMS_APP_CLIENT_ID`, `_CLIENT_SECRET`, `_TENANT_ID`).
//! Either can break for every project at once: a Teams client secret
//! expires, and Entra refuses the bot's token request (AADSTS7000222); a
//! wrong Slack signing secret makes the server refuse every button press,
//! slash command and event Slack sends, and a wrong client ID or secret
//! every connection and sign-in. So the server keeps how each app fares, an
//! entry an app in `GlobalConfig` (`slackAppHealth`,
//! `microsoftTeamsAppHealth`), each marked with keyed hashes of the
//! settings it was learned with, so settings changed since read as not
//! checked yet.
//!
//! The entries are written as the code that uses the apps tells how they
//! fared ([`crate::workspace_app_outcomes`], written down by
//! [`crate::workspace_app_recorder`]): Slack's requests accepted or refused
//! for their signature - a refused one only when it names a Slack workspace
//! a project here is connected to (#13058) - its token exchanges, the Teams
//! bot's token requests, its posts the Bot Framework took or refused
//! (#13054) and the tokens Teams sends it (#13057); and by the server's own
//! check of its Teams app (`MicrosoftTeams:CheckApp`): a Bot Framework token
//! request with the settings it runs with, once a day, and once an hour
//! while Entra refuses it or while the check could not ask. A check that
//! could not ask says so, and never says the app works.
//!
//! Each entry is written whole, in Node's shape, with no hooks and without
//! touching `updatedAt`. Where each app stands is read from its entry and
//! its settings (`getSlackStatus`, `getMicrosoftTeamsStatus`): the server
//! setup checklist's Slack and Microsoft Teams check, OneUptime Health and
//! the Outage Notifications read it.

use ou_runtime::job_places::WaitsOutside;

pub(super) use aws_lc_rs::hmac as lc_hmac;
pub(super) use chrono::{DateTime, SecondsFormat, Utc};
pub(super) use ou_http_kit::trusting_process_roots;
pub(super) use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
pub(super) use reqwest::{redirect, Client};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::time::Duration;
pub(super) use uuid::Uuid;

use crate::no_answer::not_reached;
pub(super) use crate::teams::MicrosoftTeamsCloud;

mod slack_and_summary;
#[cfg(test)]
mod tests;

pub use slack_and_summary::*;

/// The settings of the Microsoft Teams app, in the order they are read
/// (`WORKSPACE_APP_SETTING_NAMES`).
pub const MICROSOFT_TEAMS_APP_SETTING_NAMES: [&str; 3] = [
    "MICROSOFT_TEAMS_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
    "MICROSOFT_TEAMS_APP_TENANT_ID",
];

/// The settings of the Slack app, in the order they are read
/// (`WORKSPACE_APP_SETTING_NAMES`).
pub const SLACK_APP_SETTING_NAMES: [&str; 3] = [
    "SLACK_APP_CLIENT_ID",
    "SLACK_APP_CLIENT_SECRET",
    "SLACK_APP_SIGNING_SECRET",
];

/// How long refusals of Slack's requests last before they say the signing
/// secret is wrong (`SLACK_REFUSALS_FAILING_AFTER_MS`).
pub const SLACK_REFUSALS_FAILING_AFTER_MS: i64 = 10 * 60 * 1000;

/// And how many there have to be: a stray request or two is no pattern
/// (`SLACK_REFUSALS_FAILING_COUNT`).
pub const SLACK_REFUSALS_FAILING_COUNT: i64 = 3;

/// Refusals more than an hour apart, while they do not say the signing
/// secret is wrong yet, are not one run of them: the next starts again
/// (`SLACK_REFUSALS_GAP_MS`).
pub const SLACK_REFUSALS_GAP_MS: i64 = 60 * 60 * 1000;

/// A refusal that changes nothing is noted at most this often, to count
/// them (`SLACK_REFUSAL_NOTE_INTERVAL_MS`).
pub const SLACK_REFUSAL_NOTE_INTERVAL_MS: i64 = 5 * 60 * 1000;

/// The most Slack workspace ids a refused request is looked up by: a
/// workspace and its organization, each once (`MAX_SLACK_WORKSPACE_IDS`).
const MAX_SLACK_WORKSPACE_IDS: usize = 4;

/// The longest Slack workspace or organization id (`SLACK_WORKSPACE_ID`).
const MAX_SLACK_WORKSPACE_ID_LENGTH: usize = 32;

/// The same news is written again at most once an hour
/// (`WORKSPACE_APP_REWRITE_INTERVAL_MS`).
pub const WORKSPACE_APP_REWRITE_INTERVAL_MS: i64 = 60 * 60 * 1000;

/// After the bot's refusals of Teams' tokens say its settings do not match,
/// a refusal for another reason or app ID is noted at most this often
/// (`MICROSOFT_TEAMS_INCOMING_NOTE_INTERVAL_MS`).
pub const MICROSOFT_TEAMS_INCOMING_NOTE_INTERVAL_MS: i64 = 5 * 60 * 1000;

/// Slack's errors for the app's own client ID and secret (`SLACK_CLIENT_ERRORS`).
const SLACK_CLIENT_ERRORS: [&str; 2] = ["invalid_client_id", "bad_client_secret"];

/// What a fingerprint is a hash of, so no other hash of the same settings
/// reads alike (`FINGERPRINT_SCHEME`).
const FINGERPRINT_SCHEME: &str = "workspace-app-health:1";

/// The server checks its Teams app once a day, when nothing else has
/// (`MICROSOFT_TEAMS_CHECK_INTERVAL_MS`).
pub const MICROSOFT_TEAMS_CHECK_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;

/// And once an hour while it fails, or while it could not check
/// (`MICROSOFT_TEAMS_RECHECK_INTERVAL_MS`).
pub const MICROSOFT_TEAMS_RECHECK_INTERVAL_MS: i64 = 60 * 60 * 1000;

/// What the check says when no answer came and nothing says why.
pub const NO_ANSWER_FROM_ENTRA: &str = "no answer from Microsoft Entra ID";

/// The longest text an entry keeps (`MAX_TEXT_LENGTH`).
const MAX_TEXT_LENGTH: usize = 300;

/// The largest count an entry keeps (`MAX_COUNT`).
const MAX_COUNT: i64 = 1_000_000;

/// How long the check's token request may take (Node's job had two minutes).
const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// What MSAL writes for a value Entra's answer left out (`Constants.NOT_AVAILABLE`).
const NOT_AVAILABLE: &str = "Not Available";

/// `encodeURIComponent`'s set: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// What is wrong with an app (`WorkspaceAppProblem`), as Node writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceAppProblem {
    /// One of the app's settings is set, and another is not.
    #[serde(rename = "setting-missing")]
    SettingMissing,
    /// Slack's requests are refused for their signature.
    #[serde(rename = "signing-secret-refused")]
    SigningSecretRefused,
    /// Slack refused the app's client ID or secret.
    #[serde(rename = "client-credentials-refused")]
    ClientCredentialsRefused,
    /// Entra refuses the Teams app: its client secret expired (AADSTS7000222),
    #[serde(rename = "secret-expired")]
    SecretExpired,
    /// is not one of the app's secrets (AADSTS7000215),
    #[serde(rename = "secret-invalid")]
    SecretInvalid,
    /// names an app the tenant does not have (AADSTS700016),
    #[serde(rename = "app-not-found")]
    AppNotFound,
    /// names no tenant Entra knows (AADSTS90002, AADSTS900023),
    #[serde(rename = "tenant-not-found")]
    TenantNotFound,
    /// is of an app that is disabled (AADSTS7000112),
    #[serde(rename = "app-disabled")]
    AppDisabled,
    /// or for a reason OneUptime has no words of its own for.
    #[serde(rename = "sign-in-refused")]
    SignInRefused,
    /// The Bot Framework refuses the bot's posts (#13054).
    #[serde(rename = "bot-refused")]
    BotRefused,
    /// Teams sends the bot tokens for another app ID (#13057),
    #[serde(rename = "bot-app-id-mismatch")]
    BotAppIdMismatch,
    /// or from the Bot Framework of the other Azure cloud.
    #[serde(rename = "bot-cloud-mismatch")]
    BotCloudMismatch,
}

impl WorkspaceAppProblem {
    /// Every problem, in Node's order.
    pub const ALL: [Self; 12] = [
        Self::SettingMissing,
        Self::SigningSecretRefused,
        Self::ClientCredentialsRefused,
        Self::SecretExpired,
        Self::SecretInvalid,
        Self::AppNotFound,
        Self::TenantNotFound,
        Self::AppDisabled,
        Self::SignInRefused,
        Self::BotRefused,
        Self::BotAppIdMismatch,
        Self::BotCloudMismatch,
    ];

    /// The problem's value, as stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SettingMissing => "setting-missing",
            Self::SigningSecretRefused => "signing-secret-refused",
            Self::ClientCredentialsRefused => "client-credentials-refused",
            Self::SecretExpired => "secret-expired",
            Self::SecretInvalid => "secret-invalid",
            Self::AppNotFound => "app-not-found",
            Self::TenantNotFound => "tenant-not-found",
            Self::AppDisabled => "app-disabled",
            Self::SignInRefused => "sign-in-refused",
            Self::BotRefused => "bot-refused",
            Self::BotAppIdMismatch => "bot-app-id-mismatch",
            Self::BotCloudMismatch => "bot-cloud-mismatch",
        }
    }

    /// The problem a stored value names, if it names one (`isProblem`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|problem| problem.as_str() == value)
    }

    /// The problem an Entra AADSTS code says (`ENTRA_PROBLEMS`).
    fn of_entra_code(code: &str) -> Option<Self> {
        match code {
            "AADSTS7000222" => Some(Self::SecretExpired),
            "AADSTS7000215" => Some(Self::SecretInvalid),
            "AADSTS700016" => Some(Self::AppNotFound),
            "AADSTS90002" | "AADSTS900023" => Some(Self::TenantNotFound),
            "AADSTS7000112" => Some(Self::AppDisabled),
            _ => None,
        }
    }
}

/// What the server keeps of its Microsoft Teams app
/// (`GlobalConfig.microsoftTeamsAppHealth`, `MicrosoftTeamsAppHealthEntry`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicrosoftTeamsAppHealthEntry {
    /// The keyed hash of the settings it was learned with.
    pub fingerprint: Option<String>,
    /// The last token Entra gave.
    pub last_signed_in_at: Option<String>,
    /// Since when Entra refuses the app's sign-in, and why.
    pub failing_since: Option<String>,
    pub last_failed_at: Option<String>,
    pub problem: Option<WorkspaceAppProblem>,
    /// Entra's code, AADSTS7000222, and its first sentence.
    pub error_code: Option<String>,
    pub error_description: Option<String>,
    /// The server's own check: when it last asked, and why it could not.
    pub last_checked_at: Option<String>,
    pub check_problem: Option<String>,
    /// Since when the Bot Framework refuses the bot's posts, and its answer.
    pub bot_refused_since: Option<String>,
    pub last_bot_refused_at: Option<String>,
    pub bot_refusal: Option<String>,
    /// The refusals of the tokens Teams sends the bot, marked with a keyed
    /// hash of the settings the bot checks them with.
    pub incoming_fingerprint: Option<String>,
    pub incoming_refused_since: Option<String>,
    pub last_incoming_refused_at: Option<String>,
    pub incoming_refused_count: i64,
    pub incoming_problem: Option<WorkspaceAppProblem>,
    pub incoming_refusal: Option<String>,
}

impl MicrosoftTeamsAppHealthEntry {
    /// The entry with no refusal of Teams' tokens noted (`NO_INCOMING_REFUSALS`).
    fn without_incoming_refusals(mut self) -> Self {
        self.incoming_refused_since = None;
        self.last_incoming_refused_at = None;
        self.incoming_refused_count = 0;
        self.incoming_problem = None;
        self.incoming_refusal = None;
        self
    }

    /// The entry as it is stored (`WorkspaceAppHealthUtil.toJSON`): every
    /// key, a null for what is not known.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Map::new()))
    }
}

/// Microsoft Entra ID's answer to a token request that failed
/// (`EntraErrorReading`): a refusal of the app's credentials, or no answer
/// at all, which says nothing about them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntraErrorReading {
    /// Entra refused the app's credentials: something to fix.
    pub is_refusal: bool,
    /// What the refusal says.
    pub problem: Option<WorkspaceAppProblem>,
    /// Entra's AADSTS code.
    pub code: Option<String>,
    /// Entra's first sentence.
    pub description: Option<String>,
    /// Why no answer came, when it is not a refusal.
    pub detail: Option<String>,
}

/// How a Teams token request went (`MicrosoftTeamsSignInOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicrosoftTeamsSignInOutcome {
    /// Entra gave a token.
    SignedIn,
    /// It did not: why.
    NotSignedIn(EntraErrorReading),
}

/// A date as Node keeps one: what `new Date(value).toISOString()` writes.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A stored date, written again as Node writes it; none for anything else (`readDate`).
fn read_date(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|at| iso(at.with_timezone(&Utc)))
}

/// A stored date as a time.
fn parse_date(value: Option<&str>) -> Option<DateTime<Utc>> {
    value
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// Text with its whitespace made single spaces, trimmed and cut to 300; none
/// when empty (`readText`).
pub fn read_text(value: &str) -> Option<String> {
    let flat = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    let mut kept = String::new();
    let mut units = 0usize;
    for ch in flat.chars() {
        units += ch.len_utf16();
        if units > MAX_TEXT_LENGTH {
            break;
        }
        kept.push(ch);
    }
    Some(kept)
}

/// A stored text, read as [`read_text`] reads one.
fn read_stored_text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).and_then(read_text)
}

/// A stored count: a whole number from 0 to a million, else 0 (`readCount`).
fn read_count(value: Option<&Value>) -> i64 {
    value
        .and_then(Value::as_i64)
        .filter(|count| (0..=MAX_COUNT).contains(count))
        .unwrap_or(0)
}

/// A stored problem, when it names one.
fn read_problem(value: Option<&Value>) -> Option<WorkspaceAppProblem> {
    value
        .and_then(Value::as_str)
        .and_then(WorkspaceAppProblem::parse)
}

/// Milliseconds since a date, or none when there is none (`ageOf`).
fn age_of(at: Option<&str>, now: DateTime<Utc>) -> Option<i64> {
    parse_date(at).map(|at| (now - at).num_milliseconds())
}

/// The later of two dates, either of which may be none (`laterOf`).
fn later_of<'a>(first: Option<&'a str>, second: Option<&'a str>) -> Option<&'a str> {
    match (first, second) {
        (Some(a), Some(b)) => {
            let (ta, tb) = (parse_date(Some(a)), parse_date(Some(b)));
            if ta >= tb {
                Some(a)
            } else {
                Some(b)
            }
        }
        (a, b) => a.or(b),
    }
}

/// The Microsoft Teams app's entry, read whole from whatever was stored
/// (`readMicrosoftTeamsEntry`). Refusals of Teams' tokens are read whole or
/// not at all: a run without its start, or for a reason they cannot say, is
/// none.
pub fn read_microsoft_teams_entry(value: Option<&Value>) -> MicrosoftTeamsAppHealthEntry {
    let Some(value) = value.and_then(Value::as_object) else {
        return MicrosoftTeamsAppHealthEntry::default();
    };
    let incoming_problem = read_problem(value.get("incomingProblem")).filter(|problem| {
        matches!(
            problem,
            WorkspaceAppProblem::BotAppIdMismatch | WorkspaceAppProblem::BotCloudMismatch
        )
    });
    let incoming_refused_since = read_date(value.get("incomingRefusedSince"));
    let last_incoming_refused_at = read_date(value.get("lastIncomingRefusedAt"));
    let entry = MicrosoftTeamsAppHealthEntry {
        fingerprint: read_stored_text(value.get("fingerprint")),
        last_signed_in_at: read_date(value.get("lastSignedInAt")),
        failing_since: read_date(value.get("failingSince")),
        last_failed_at: read_date(value.get("lastFailedAt")),
        problem: read_problem(value.get("problem")),
        error_code: read_stored_text(value.get("errorCode")),
        error_description: read_stored_text(value.get("errorDescription")),
        last_checked_at: read_date(value.get("lastCheckedAt")),
        check_problem: read_stored_text(value.get("checkProblem")),
        bot_refused_since: read_date(value.get("botRefusedSince")),
        last_bot_refused_at: read_date(value.get("lastBotRefusedAt")),
        bot_refusal: read_stored_text(value.get("botRefusal")),
        incoming_fingerprint: read_stored_text(value.get("incomingFingerprint")),
        ..MicrosoftTeamsAppHealthEntry::default()
    };
    match (
        incoming_refused_since,
        last_incoming_refused_at,
        incoming_problem,
    ) {
        (Some(since), Some(last), Some(problem)) => MicrosoftTeamsAppHealthEntry {
            incoming_refused_since: Some(since),
            last_incoming_refused_at: Some(last),
            incoming_refused_count: read_count(value.get("incomingRefusedCount")),
            incoming_problem: Some(problem),
            incoming_refusal: read_stored_text(value.get("incomingRefusal")),
            ..entry
        },
        _ => entry,
    }
}

/// The Teams entry, as far as it was learned with the settings now
/// (`getCurrentMicrosoftTeamsEntry`): an entry learned with others reads as
/// nothing known, marked with the settings now. Given the fingerprint of the
/// settings the bot checks Teams' tokens with, the refusals of those tokens
/// are judged by it alone.
pub fn current_microsoft_teams_entry(
    entry: &MicrosoftTeamsAppHealthEntry,
    fingerprint: &str,
    incoming_fingerprint: Option<&str>,
) -> MicrosoftTeamsAppHealthEntry {
    let current = if entry.fingerprint.as_deref() == Some(fingerprint) {
        entry.clone()
    } else {
        MicrosoftTeamsAppHealthEntry {
            fingerprint: Some(fingerprint.to_string()),
            ..MicrosoftTeamsAppHealthEntry::default()
        }
    };
    let Some(incoming_fingerprint) = incoming_fingerprint else {
        return current;
    };
    if entry.incoming_fingerprint.as_deref() != Some(incoming_fingerprint) {
        return MicrosoftTeamsAppHealthEntry {
            incoming_fingerprint: Some(incoming_fingerprint.to_string()),
            ..current
        }
        .without_incoming_refusals();
    }
    MicrosoftTeamsAppHealthEntry {
        incoming_fingerprint: entry.incoming_fingerprint.clone(),
        incoming_refused_since: entry.incoming_refused_since.clone(),
        last_incoming_refused_at: entry.last_incoming_refused_at.clone(),
        incoming_refused_count: entry.incoming_refused_count,
        incoming_problem: entry.incoming_problem,
        incoming_refusal: entry.incoming_refusal.clone(),
        ..current
    }
}

/// A keyed hash of settings, each part trimmed and length-prefixed: never a
/// setting itself (`WorkspaceAppHealthStatus.fingerprint`). The key is the
/// server's `ENCRYPTION_SECRET`, `secret` when none is set, as Node's
/// `EncryptionSecret` reads it.
pub fn fingerprint(encryption_secret: &str, parts: &[Option<&str>]) -> String {
    let mut message = String::new();
    for part in std::iter::once(Some(FINGERPRINT_SCHEME)).chain(parts.iter().copied()) {
        let text = part.unwrap_or_default().trim();
        message.push_str(&format!("{}:{text}", text.encode_utf16().count()));
    }
    let key = lc_hmac::Key::new(lc_hmac::HMAC_SHA256, encryption_secret.as_bytes());
    hex::encode(lc_hmac::sign(&key, message.as_bytes()).as_ref())
}

/// The settings of the Microsoft Teams app the server runs with, as Node's
/// `EnvironmentConfig` reads them: a value, or none when unset or empty.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MicrosoftTeamsAppSettings {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub tenant_id: Option<String>,
    /// `MICROSOFT_TEAMS_CLOUD`, as it is set.
    pub cloud: Option<String>,
    /// `ENCRYPTION_SECRET`, as it is set.
    pub encryption_secret: Option<String>,
}

/// Which settings are set, never a secret.
impl std::fmt::Debug for MicrosoftTeamsAppSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicrosoftTeamsAppSettings")
            .field("client_id", &self.client_id)
            .field("has_client_secret", &self.client_secret.is_some())
            .field("tenant_id", &self.tenant_id)
            .field("cloud", &self.cloud)
            .field("has_encryption_secret", &self.encryption_secret.is_some())
            .finish()
    }
}

impl MicrosoftTeamsAppSettings {
    /// The settings from `lookup`, which reads a variable as it is set.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
        Self {
            client_id: set("MICROSOFT_TEAMS_APP_CLIENT_ID"),
            client_secret: set("MICROSOFT_TEAMS_APP_CLIENT_SECRET"),
            tenant_id: set("MICROSOFT_TEAMS_APP_TENANT_ID"),
            cloud: set("MICROSOFT_TEAMS_CLOUD"),
            encryption_secret: set("ENCRYPTION_SECRET"),
        }
    }

    /// Whether every setting of the app is set: only then is anything learned
    /// of it (`isSetUp`).
    pub fn is_set_up(&self) -> bool {
        [&self.client_id, &self.client_secret, &self.tenant_id]
            .iter()
            .all(|value| value.as_deref().is_some_and(|v| !v.trim().is_empty()))
    }

    fn key(&self) -> &str {
        self.encryption_secret.as_deref().unwrap_or("secret")
    }

    /// The hash an entry learned with these settings is marked with
    /// (`getMicrosoftTeamsFingerprint`).
    pub fn fingerprint(&self) -> String {
        fingerprint(
            self.key(),
            &[
                Some("microsoft-teams"),
                self.client_id.as_deref(),
                self.client_secret.as_deref(),
                self.tenant_id.as_deref(),
            ],
        )
    }

    /// The hash of the settings the bot checks Teams' tokens with
    /// (`getMicrosoftTeamsIncomingFingerprint`).
    pub fn incoming_fingerprint(&self) -> String {
        fingerprint(
            self.key(),
            &[
                Some("microsoft-teams-incoming"),
                self.client_id.as_deref(),
                self.cloud.as_deref(),
            ],
        )
    }

    /// An entry as far as it was learned with these settings.
    pub fn current_entry(&self, stored: Option<&Value>) -> MicrosoftTeamsAppHealthEntry {
        current_microsoft_teams_entry(
            &read_microsoft_teams_entry(stored),
            &self.fingerprint(),
            Some(&self.incoming_fingerprint()),
        )
    }

    /// Each setting of the app, by its variable's name, and whether it is
    /// set: a value that is not only spaces
    /// (`WorkspaceAppHealthStatus.getSettings`).
    pub fn settings(&self) -> [WorkspaceAppSetting; 3] {
        let of = |name: &'static str, value: &Option<String>| WorkspaceAppSetting {
            name,
            is_set: value
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty()),
        };
        [
            of(MICROSOFT_TEAMS_APP_SETTING_NAMES[0], &self.client_id),
            of(MICROSOFT_TEAMS_APP_SETTING_NAMES[1], &self.client_secret),
            of(MICROSOFT_TEAMS_APP_SETTING_NAMES[2], &self.tenant_id),
        ]
    }

    /// Where the app stands, from its entry as stored
    /// (`WorkspaceAppHealthStatus.getStatusesFrom`).
    pub fn status(&self, stored: Option<&Value>) -> WorkspaceAppStatus {
        microsoft_teams_status(
            &self.settings(),
            &self.current_entry(stored),
            self.client_id.as_deref(),
        )
    }
}

/// The Slack and Microsoft Teams apps a server runs with (`WorkspaceApp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceApp {
    Slack,
    MicrosoftTeams,
}

impl WorkspaceApp {
    /// The app's own name (`WORKSPACE_APP_TITLES`).
    pub const fn title(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
        }
    }

    /// The app, as an answer spells it (`WorkspaceApp`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft-teams",
        }
    }
}

/// Where an app stands (`WorkspaceAppState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAppState {
    /// None of its settings is set.
    NotSetUp,
    /// Set, and nothing has shown yet whether it works with these settings.
    Untested,
    Working,
    /// Set, and it does not work: why is in its failures.
    Failing,
}

impl WorkspaceAppState {
    /// The state, as an answer spells it (`WorkspaceAppState`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not-set-up",
            Self::Untested => "untested",
            Self::Working => "working",
            Self::Failing => "failing",
        }
    }
}

/// A setting of an app, by its variable's name, and whether it is set
/// (`WorkspaceAppSetting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceAppSetting {
    pub name: &'static str,
    pub is_set: bool,
}

/// One thing wrong with an app (`WorkspaceAppFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAppFailure {
    pub problem: WorkspaceAppProblem,
    /// Since when, as Node writes a date: none for a setting that is not set.
    pub since: Option<String>,
    /// The provider's own code: AADSTS7000222, "403 BotNotRegistered".
    pub code: Option<String>,
    /// Entra's first sentence, for a refusal OneUptime has no words for.
    pub error: Option<String>,
    /// The settings that are not set, by their variables' names, joined.
    pub setting: Option<String>,
    /// The app ID the server runs with, beside the one Teams' tokens are for
    /// (#13057): never a secret.
    pub app_id: Option<String>,
}

impl WorkspaceAppFailure {
    fn of(problem: WorkspaceAppProblem, since: Option<String>, code: Option<String>) -> Self {
        Self {
            problem,
            since,
            code,
            error: None,
            setting: None,
            app_id: None,
        }
    }
}

/// An app, where it stands (`WorkspaceAppStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAppStatus {
    pub app: WorkspaceApp,
    pub state: WorkspaceAppState,
    pub failures: Vec<WorkspaceAppFailure>,
    /// When it last worked: a token Entra gave, a request Slack sent accepted.
    pub last_worked_at: Option<String>,
    /// Teams: when the server last checked the app, and why it could not.
    pub last_checked_at: Option<String>,
    pub check_problem: Option<String>,
}

impl WorkspaceAppStatus {
    /// The first of its failures that is no setting left unset
    /// (`WorkspaceAppAlerts.getOutageFailure`).
    pub fn outage_failure(&self) -> Option<&WorkspaceAppFailure> {
        self.failures
            .iter()
            .find(|failure| failure.problem != WorkspaceAppProblem::SettingMissing)
    }

    /// The app, as the server setup checklist's answer carries it
    /// (`ServerSetupCheckResult.workspaceApps`, read back by
    /// `WorkspaceAppHealthUtil.parseStatuses`): every key, a null for what is
    /// not known, and a failure's `appId` only where it has one.
    pub fn to_json(&self) -> Value {
        let failures: Vec<Value> = self
            .failures
            .iter()
            .map(|failure| {
                let mut row = json!({
                    "problem": failure.problem.as_str(),
                    "since": failure.since,
                    "code": failure.code,
                    "error": failure.error,
                    "setting": failure.setting,
                });
                if let (Some(app_id), Some(row)) = (failure.app_id.as_ref(), row.as_object_mut()) {
                    row.insert("appId".to_string(), json!(app_id));
                }
                row
            })
            .collect();
        json!({
            "app": self.app.as_str(),
            "state": self.state.as_str(),
            "failures": failures,
            "lastWorkedAt": self.last_worked_at,
            "lastCheckedAt": self.last_checked_at,
            "checkProblem": self.check_problem,
        })
    }
}

/// An app where it stands, from its failures (`WorkspaceAppHealthUtil.status`):
/// failing while it has one; working once it worked, unless a check since
/// could not ask; not checked yet otherwise.
fn status_of(
    app: WorkspaceApp,
    failures: Vec<WorkspaceAppFailure>,
    last_worked_at: Option<String>,
    is_untested: bool,
) -> WorkspaceAppStatus {
    let state = if !failures.is_empty() {
        WorkspaceAppState::Failing
    } else if last_worked_at.is_some() && !is_untested {
        WorkspaceAppState::Working
    } else {
        WorkspaceAppState::Untested
    };
    WorkspaceAppStatus {
        app,
        state,
        failures,
        last_worked_at,
        last_checked_at: None,
        check_problem: None,
    }
}

/// An app none of whose settings is set (`WorkspaceAppHealthUtil.notSetUp`).
fn not_set_up(app: WorkspaceApp) -> WorkspaceAppStatus {
    WorkspaceAppStatus {
        app,
        state: WorkspaceAppState::NotSetUp,
        failures: Vec::new(),
        last_worked_at: None,
        last_checked_at: None,
        check_problem: None,
    }
}

/// The settings named, not set while another is (`WorkspaceAppHealthUtil.settingMissing`).
fn setting_missing(setting: String) -> WorkspaceAppFailure {
    WorkspaceAppFailure {
        setting: Some(setting),
        ..WorkspaceAppFailure::of(WorkspaceAppProblem::SettingMissing, None, None)
    }
}

/// How many refused tokens from Teams, at least, say the bot's settings do
/// not match its Azure Bot (`MICROSOFT_TEAMS_INCOMING_REFUSALS_FAILING_COUNT`).
pub const MICROSOFT_TEAMS_INCOMING_REFUSALS_FAILING_COUNT: i64 = 3;

impl MicrosoftTeamsAppHealthEntry {
    /// Whether the tokens Teams sends say the bot's settings do not match
    /// its Azure Bot (`isMicrosoftTeamsIncomingRefused`): three refused at
    /// least, and none accepted since the first.
    pub fn is_incoming_refused(&self) -> bool {
        self.incoming_refused_since.is_some()
            && self.incoming_problem.is_some()
            && self.incoming_refused_count >= MICROSOFT_TEAMS_INCOMING_REFUSALS_FAILING_COUNT
    }
}

/// The settings of an app that are not set while another is, by name
/// (`getMissingSetting`): whether any is set, and those that are not, joined.
fn missing_setting(settings: &[WorkspaceAppSetting]) -> (bool, Option<String>) {
    let is_any_set = settings.iter().any(|setting| setting.is_set);
    let missing: Vec<&str> = settings
        .iter()
        .filter(|setting| !setting.is_set)
        .map(|setting| setting.name)
        .collect();
    let missing = (is_any_set && !missing.is_empty()).then(|| missing.join(", "));
    (is_any_set, missing)
}

/// Where the Teams app stands (`getMicrosoftTeamsStatus`): not set up while
/// none of its settings is; failing while one is not, while Entra refuses
/// its sign-in, while the Bot Framework refuses its posts (#13054), or while
/// the bot refuses the tokens Teams sends (#13057); working once Entra
/// signed it in with these settings - unless the server's last check, made
/// since, could not ask, which leaves it not checked. `entry` is as
/// [`current_microsoft_teams_entry`] gives it; `client_id` is
/// `MICROSOFT_TEAMS_APP_CLIENT_ID`, said beside the app ID Teams' tokens are
/// for.
pub fn microsoft_teams_status(
    settings: &[WorkspaceAppSetting],
    entry: &MicrosoftTeamsAppHealthEntry,
    client_id: Option<&str>,
) -> WorkspaceAppStatus {
    let status = |failures: Vec<WorkspaceAppFailure>, is_untested: bool| {
        status_of(
            WorkspaceApp::MicrosoftTeams,
            failures,
            entry.last_signed_in_at.clone(),
            is_untested,
        )
    };
    let (is_any_set, missing) = missing_setting(settings);
    if !is_any_set {
        return not_set_up(WorkspaceApp::MicrosoftTeams);
    }
    if let Some(missing) = missing {
        return status(vec![setting_missing(missing)], false);
    }

    let mut failures = Vec::new();
    if entry.failing_since.is_some() {
        failures.push(WorkspaceAppFailure {
            error: entry
                .error_description
                .clone()
                .or_else(|| entry.error_code.clone()),
            ..WorkspaceAppFailure::of(
                entry.problem.unwrap_or(WorkspaceAppProblem::SignInRefused),
                entry.failing_since.clone(),
                entry.error_code.clone(),
            )
        });
    }
    if entry.bot_refused_since.is_some() {
        failures.push(WorkspaceAppFailure::of(
            WorkspaceAppProblem::BotRefused,
            entry.bot_refused_since.clone(),
            entry.bot_refusal.clone(),
        ));
    }
    if let Some(problem) = entry
        .incoming_problem
        .filter(|_| entry.is_incoming_refused())
    {
        failures.push(WorkspaceAppFailure {
            app_id: (problem == WorkspaceAppProblem::BotAppIdMismatch)
                .then(|| client_id.and_then(read_text))
                .flatten(),
            ..WorkspaceAppFailure::of(
                problem,
                entry.incoming_refused_since.clone(),
                entry.incoming_refusal.clone(),
            )
        });
    }

    // A check that could not ask, made since Entra last signed the app in.
    let is_check_newer = entry.check_problem.is_some()
        && parse_date(entry.last_checked_at.as_deref()).is_some_and(|checked| {
            parse_date(entry.last_signed_in_at.as_deref())
                .is_none_or(|signed_in| signed_in < checked)
        });
    WorkspaceAppStatus {
        last_checked_at: entry.last_checked_at.clone(),
        check_problem: entry.check_problem.clone().filter(|_| is_check_newer),
        ..status(failures, is_check_newer)
    }
}

/// What a failed token request said, read for Entra's answer
/// (`readEntraError`): its AADSTS code - MSAL's `errorNo`, or the code in
/// Entra's description - and its first sentence. A refusal of the app's
/// credentials is something to fix; an error with no answer from Entra, or
/// one Entra answers when it cannot serve (HTTP 5xx), is only that the
/// request could not be made.
///
/// `error_code` is OAuth's error (`invalid_client`), `error_message` and
/// `message` what MSAL threw, `status` the HTTP status, `error_no` the
/// number of Entra's first code.
pub fn read_entra_error(
    error_code: &str,
    error_message: &str,
    message: &str,
    status: Option<u16>,
    error_no: Option<&str>,
) -> EntraErrorReading {
    let text = format!("{error_message} {message}");
    let error_no = error_no.map(str::trim).unwrap_or_default();
    let code = if error_no.len() >= 4 && error_no.chars().all(|c| c.is_ascii_digit()) {
        Some(format!("AADSTS{error_no}"))
    } else {
        aadsts_code_in(&text)
    };
    let is_unavailable = status.is_some_and(|status| status >= 500)
        || error_code == "server_error"
        || error_code == "temporarily_unavailable";
    let said = if error_message.is_empty() {
        message
    } else {
        error_message
    };
    let first_line = said
        .split('\n')
        .next()
        .and_then(|line| line.split(" Trace ID:").next())
        .and_then(read_text)
        .or_else(|| {
            (!error_code.is_empty())
                .then(|| read_text(error_code))
                .flatten()
        });
    let is_refusal_error = matches!(
        error_code,
        "invalid_client"
            | "unauthorized_client"
            | "invalid_request"
            | "invalid_grant"
            | "invalid_scope"
    );
    if !is_unavailable && (code.is_some() || is_refusal_error) {
        let description = code
            .as_deref()
            .and_then(|code| entra_sentence(&text, code))
            .or(first_line);
        return EntraErrorReading {
            is_refusal: true,
            problem: Some(
                code.as_deref()
                    .and_then(WorkspaceAppProblem::of_entra_code)
                    .unwrap_or(WorkspaceAppProblem::SignInRefused),
            ),
            code,
            description,
            detail: None,
        };
    }
    EntraErrorReading {
        is_refusal: false,
        problem: None,
        code,
        description: None,
        detail: first_line,
    }
}

/// The first `AADSTS<digits>` (four digits at least) in `text`.
pub(crate) fn aadsts_code_in(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(at) = rest.find("AADSTS") {
        let after = &rest[at + "AADSTS".len()..];
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if digits.len() >= 4 {
            return Some(format!("AADSTS{digits}"));
        }
        rest = after;
    }
    None
}

/// Entra's first sentence, from its description, without the IDs after it
/// (`getEntraSentence`): "AADSTS7000222: The provided client secret keys for
/// app '...' are expired."
fn entra_sentence(text: &str, code: &str) -> Option<String> {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some(start) = flat.find(&format!("{code}:")) else {
        return Some(code.to_string());
    };
    let rest = &flat[start..];
    // `^.+?[.!?](?= |$)`: up to the first stop followed by a space or the end.
    let mut end = None;
    for (index, ch) in rest.char_indices() {
        if index > 0 && matches!(ch, '.' | '!' | '?') {
            let next = rest[index + ch.len_utf8()..].chars().next();
            if next.is_none() || next == Some(' ') {
                end = Some(index + ch.len_utf8());
                break;
            }
        }
    }
    let sentence = end.map_or(rest, |end| &rest[..end]);
    let sentence = sentence
        .split(" Trace ID:")
        .next()
        .unwrap_or_default()
        .split(" - Correlation ID:")
        .next()
        .unwrap_or_default()
        .trim();
    read_text(sentence).or_else(|| Some(code.to_string()))
}

/// What MSAL threw for Entra's error answer (`ServerError`), read as
/// [`read_entra_error`] reads it: OAuth's error, MSAL's message made of
/// Entra's codes, description and IDs, the status and the first code.
pub fn read_entra_error_answer(status: u16, body: &Value) -> EntraErrorReading {
    let field = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let codes: Vec<String> = body
        .get("error_codes")
        .and_then(Value::as_array)
        .map(|codes| {
            codes
                .iter()
                .map(|code| match code {
                    Value::String(code) => code.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let error_code = field("error").unwrap_or_default();
    let error_message = format!(
        "Error(s): {} - Timestamp: {} - Description: {} - Correlation ID: {} - Trace ID: {}",
        if codes.is_empty() {
            NOT_AVAILABLE.to_string()
        } else {
            codes.join(",")
        },
        field("timestamp").unwrap_or(NOT_AVAILABLE),
        field("error_description").unwrap_or(NOT_AVAILABLE),
        field("correlation_id").unwrap_or(NOT_AVAILABLE),
        field("trace_id").unwrap_or(NOT_AVAILABLE),
    );
    let message = if error_code.is_empty() {
        error_message.clone()
    } else {
        format!("{error_code}: {error_message}")
    };
    read_entra_error(
        error_code,
        &error_message,
        &message,
        Some(status),
        codes.first().map(String::as_str),
    )
}

/// An answer that is not Entra's JSON, as MSAL's network reads one
/// (`parseBody`): a client or server error with the HTTP status.
fn unreadable_answer(status: u16, reason: Option<&str>) -> Value {
    let (kind, who) = match status {
        400..=499 => ("client", "A client"),
        500..=599 => ("server", "A server"),
        _ => ("unknown", "An unknown"),
    };
    json!({
        "error": format!("{kind}_error"),
        "error_description": format!(
            "{who} error occured.\nHttp status code: {status}\nHttp status message: {}",
            reason.unwrap_or("Unknown")
        ),
    })
}

/// Entra's answer to a token request that failed, from the HTTP status, its
/// reason and the body it came with, as MSAL reads one: Entra's JSON, or a
/// client or server error with the status when the body is not JSON.
pub fn read_entra_token_answer(status: u16, reason: Option<&str>, body: &str) -> EntraErrorReading {
    let body: Value =
        serde_json::from_str(body).unwrap_or_else(|_| unreadable_answer(status, reason));
    read_entra_error_answer(status, &body)
}

/// A token request that got no answer from Entra, and why: never a refusal
/// of the app's credentials (`readEntraError` of a network error).
pub fn entra_not_answered(detail: &str) -> EntraErrorReading {
    read_entra_error("", detail, detail, None, None)
}

/// A check that could not ask Entra, and why.
fn could_not_ask(detail: &str) -> MicrosoftTeamsSignInOutcome {
    MicrosoftTeamsSignInOutcome::NotSignedIn(entra_not_answered(detail))
}

/// The server's own check of its Teams app (`MicrosoftTeamsAppCheck.requestToken`):
/// one Bot Framework token request with the settings it runs with - the
/// public cloud's sign-in and scope, or the US Government channel's - asked
/// for anew, never from a cache. `sign_in_origin` is Entra's origin for the
/// cloud, given so a test can stand in for it.
pub async fn request_microsoft_teams_app_token(
    settings: &MicrosoftTeamsAppSettings,
    sign_in_origin: Option<&str>,
) -> MicrosoftTeamsSignInOutcome {
    let cloud = match MicrosoftTeamsCloud::parse(settings.cloud.as_deref()) {
        Ok(cloud) => cloud,
        Err(err) => return could_not_ask(&err.to_string()),
    };
    let (Some(client_id), Some(client_secret), Some(tenant_id)) = (
        settings.client_id.as_deref(),
        settings.client_secret.as_deref(),
        settings.tenant_id.as_deref(),
    ) else {
        return could_not_ask("The Microsoft Teams app has no credentials to sign in with.");
    };
    let hosts = cloud.hosts();
    let origin = sign_in_origin.unwrap_or(hosts.sign_in_origin);
    let url = format!(
        "{}/{}/oauth2/v2.0/token",
        origin.trim_end_matches('/'),
        utf8_percent_encode(tenant_id.trim(), URI_COMPONENT)
    );
    let client = match trusting_process_roots(Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(TOKEN_REQUEST_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(err) => return could_not_ask(&err.to_string()),
    };
    let response = client
        .post(&url)
        .form(&[
            ("client_id", client_id.trim()),
            ("scope", hosts.bot_oauth_scope),
            ("client_secret", client_secret),
            ("grant_type", "client_credentials"),
        ])
        .send()
        .outside()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(err) => return could_not_ask(&not_reached("Microsoft Entra ID", err)),
    };
    let status = response.status();
    let reason = status.canonical_reason();
    let text = response.text().await.unwrap_or_default();
    let body: Value =
        serde_json::from_str(&text).unwrap_or_else(|_| unreadable_answer(status.as_u16(), reason));
    if status.is_success()
        && body
            .get("access_token")
            .and_then(Value::as_str)
            .is_some_and(|token| !token.is_empty())
    {
        return MicrosoftTeamsSignInOutcome::SignedIn;
    }
    if status.is_success() && body.get("error").is_none() {
        return could_not_ask("Microsoft Entra ID answered without a token.");
    }
    MicrosoftTeamsSignInOutcome::NotSignedIn(read_entra_error_answer(status.as_u16(), &body))
}

/// The Teams entry after a token request went as it did (`withMicrosoftTeamsSignIn`).
pub fn with_microsoft_teams_sign_in(
    entry: &MicrosoftTeamsAppHealthEntry,
    outcome: &MicrosoftTeamsSignInOutcome,
    now: DateTime<Utc>,
) -> MicrosoftTeamsAppHealthEntry {
    let at = iso(now);
    match outcome {
        MicrosoftTeamsSignInOutcome::SignedIn => MicrosoftTeamsAppHealthEntry {
            last_signed_in_at: Some(at),
            failing_since: None,
            last_failed_at: None,
            problem: None,
            error_code: None,
            error_description: None,
            ..entry.clone()
        },
        MicrosoftTeamsSignInOutcome::NotSignedIn(error) if !error.is_refusal => entry.clone(),
        MicrosoftTeamsSignInOutcome::NotSignedIn(error) => MicrosoftTeamsAppHealthEntry {
            failing_since: entry.failing_since.clone().or_else(|| Some(at.clone())),
            last_failed_at: Some(at),
            problem: Some(error.problem.unwrap_or(WorkspaceAppProblem::SignInRefused)),
            error_code: error.code.clone(),
            error_description: error.description.clone(),
            ..entry.clone()
        },
    }
}

/// The Teams entry after the server's own check, and why it could not ask,
/// if it could not (`withMicrosoftTeamsCheck`).
pub fn with_microsoft_teams_check(
    entry: &MicrosoftTeamsAppHealthEntry,
    outcome: &MicrosoftTeamsSignInOutcome,
    now: DateTime<Utc>,
) -> MicrosoftTeamsAppHealthEntry {
    let check_problem = match outcome {
        MicrosoftTeamsSignInOutcome::NotSignedIn(error) if !error.is_refusal => Some(
            error
                .detail
                .clone()
                .unwrap_or_else(|| NO_ANSWER_FROM_ENTRA.to_string()),
        ),
        _ => None,
    };
    MicrosoftTeamsAppHealthEntry {
        last_checked_at: Some(iso(now)),
        check_problem,
        ..with_microsoft_teams_sign_in(entry, outcome, now)
    }
}

/// Whether the server's own check of its Teams app is due
/// (`isMicrosoftTeamsCheckDue`): never checked with these settings; once an
/// hour while Entra refuses it, or while the check could not ask; once a day
/// while nothing else - a project's post - has signed it in.
pub fn is_microsoft_teams_check_due(
    entry: &MicrosoftTeamsAppHealthEntry,
    now: DateTime<Utc>,
) -> bool {
    let (since, interval) = if entry.failing_since.is_some() || entry.check_problem.is_some() {
        (
            later_of(
                entry.last_checked_at.as_deref(),
                entry.last_failed_at.as_deref(),
            ),
            MICROSOFT_TEAMS_RECHECK_INTERVAL_MS,
        )
    } else {
        (
            later_of(
                entry.last_checked_at.as_deref(),
                entry.last_signed_in_at.as_deref(),
            ),
            MICROSOFT_TEAMS_CHECK_INTERVAL_MS,
        )
    };
    age_of(since, now).is_none_or(|age| age >= interval)
}

/// `GlobalConfig.microsoftTeamsAppHealth`, as stored.
pub async fn read_microsoft_teams_app_health(pool: &PgPool) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "microsoftTeamsAppHealth" FROM "GlobalConfig" WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .fetch_optional(pool)
        .await
        .map(Option::flatten)
}

/// Writes the Teams entry alone: no hooks, and `updatedAt` left as it is
/// (`WorkspaceAppHealthStatus.write`).
pub async fn write_microsoft_teams_app_health(
    pool: &PgPool,
    entry: &MicrosoftTeamsAppHealthEntry,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "GlobalConfig" SET "microsoftTeamsAppHealth" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(entry.to_json())
        .execute(pool)
        .await
        .map(|_| ())
}

/// What one run of the server's own check did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicrosoftTeamsAppCheckRun {
    /// Not every setting of the app is set: nothing is learned of it.
    NotSetUp,
    /// The last check, or a project's post, is recent enough.
    NotDue,
    /// Entra was asked; the entry written.
    Checked(Box<MicrosoftTeamsAppHealthEntry>),
}

/// The server's own check of its Teams app
/// (`WorkspaceAppHealthStatus.checkMicrosoftTeamsApp`): a token request with
/// the settings it runs with, when one is due. What the bot's posts wrote
/// while the request was out is kept: the entry is read again before the
/// outcome is written on it.
pub async fn check_microsoft_teams_app(
    pool: &PgPool,
    settings: &MicrosoftTeamsAppSettings,
    sign_in_origin: Option<&str>,
    now: impl Fn() -> DateTime<Utc>,
) -> Result<MicrosoftTeamsAppCheckRun, sqlx::Error> {
    if !settings.is_set_up() {
        return Ok(MicrosoftTeamsAppCheckRun::NotSetUp);
    }
    let entry = settings.current_entry(read_microsoft_teams_app_health(pool).await?.as_ref());
    if !is_microsoft_teams_check_due(&entry, now()) {
        return Ok(MicrosoftTeamsAppCheckRun::NotDue);
    }
    let outcome = request_microsoft_teams_app_token(settings, sign_in_origin).await;
    let after = settings.current_entry(read_microsoft_teams_app_health(pool).await?.as_ref());
    let written = with_microsoft_teams_check(&after, &outcome, now());
    write_microsoft_teams_app_health(pool, &written).await?;
    Ok(MicrosoftTeamsAppCheckRun::Checked(Box::new(written)))
}
