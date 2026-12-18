//! The Microsoft Teams app this server runs with, as the server checks it
//! (#12944, Node's `Types/Workspace/WorkspaceAppHealth`,
//! `Server/Utils/Workspace/WorkspaceAppHealthStatus` and
//! `MicrosoftTeams/MicrosoftTeamsAppCheck`).
//!
//! A self-hosted server runs its own Microsoft Entra app for Teams
//! (`MICROSOFT_TEAMS_APP_CLIENT_ID`, `_CLIENT_SECRET`, `_TENANT_ID`), and its
//! client secret expires: Entra then refuses the bot's token request
//! (AADSTS7000222) and every project's Teams posts fail. So the server keeps
//! how the app fares in `GlobalConfig.microsoftTeamsAppHealth`, an entry
//! marked with a keyed hash of those settings, and checks the app itself
//! (`MicrosoftTeams:CheckApp`): a Bot Framework token request with the
//! settings it runs with, once a day, and once an hour while Entra refuses
//! it or while the check could not ask. A check that could not ask says so,
//! and never says the app works.
//!
//! The entry is written whole, in Node's shape, with no hooks and without
//! touching `updatedAt`. Where the app stands is read from it and the
//! settings (`getMicrosoftTeamsStatus`, [`microsoft_teams_status`]): the
//! Outage Notifications tell master admins when it stops working. This
//! release learns only what Entra answers the server's own check, not the
//! bot's posts nor the tokens Teams sends it (#14707), so the status it reads
//! leaves those out ([`MicrosoftTeamsAppHealthEntry::as_learned_here`]).

use aws_lc_rs::hmac as lc_hmac;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::trusting_process_roots;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

use crate::teams::MicrosoftTeamsCloud;

/// The settings of the Microsoft Teams app, in the order they are read
/// (`WORKSPACE_APP_SETTING_NAMES`).
pub const MICROSOFT_TEAMS_APP_SETTING_NAMES: [&str; 3] = [
    "MICROSOFT_TEAMS_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
    "MICROSOFT_TEAMS_APP_TENANT_ID",
];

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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MicrosoftTeamsAppSettings {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub tenant_id: Option<String>,
    /// `MICROSOFT_TEAMS_CLOUD`, as it is set.
    pub cloud: Option<String>,
    /// `ENCRYPTION_SECRET`, as it is set.
    pub encryption_secret: Option<String>,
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

    /// Where the app stands, from its entry as stored, as far as this release
    /// learns it ([`MicrosoftTeamsAppHealthEntry::as_learned_here`]).
    pub fn status_learned_here(&self, stored: Option<&Value>) -> WorkspaceAppStatus {
        microsoft_teams_status(
            &self.settings(),
            &self.current_entry(stored).as_learned_here(),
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

    /// The entry as far as this release learns it (#14707): what Microsoft
    /// Entra ID answers the server's own check (`MicrosoftTeams:CheckApp`),
    /// without the Bot Framework's refusals of the bot's posts and the
    /// refusals of the tokens Teams sends the bot. Nothing here notes a post
    /// or a token yet, so what a Node release noted of them would never end.
    pub fn as_learned_here(&self) -> Self {
        Self {
            bot_refused_since: None,
            last_bot_refused_at: None,
            bot_refusal: None,
            ..self.clone()
        }
        .without_incoming_refusals()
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
        let state = if !failures.is_empty() {
            WorkspaceAppState::Failing
        } else if entry.last_signed_in_at.is_some() && !is_untested {
            WorkspaceAppState::Working
        } else {
            WorkspaceAppState::Untested
        };
        WorkspaceAppStatus {
            app: WorkspaceApp::MicrosoftTeams,
            state,
            failures,
            last_worked_at: entry.last_signed_in_at.clone(),
            last_checked_at: None,
            check_problem: None,
        }
    };
    let (is_any_set, missing) = missing_setting(settings);
    if !is_any_set {
        return WorkspaceAppStatus {
            app: WorkspaceApp::MicrosoftTeams,
            state: WorkspaceAppState::NotSetUp,
            failures: Vec::new(),
            last_worked_at: None,
            last_checked_at: None,
            check_problem: None,
        };
    }
    if let Some(missing) = missing {
        return status(
            vec![WorkspaceAppFailure {
                setting: Some(missing),
                ..WorkspaceAppFailure::of(WorkspaceAppProblem::SettingMissing, None, None)
            }],
            false,
        );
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
fn aadsts_code_in(text: &str) -> Option<String> {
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

/// A check that could not ask Entra, and why.
fn could_not_ask(detail: &str) -> MicrosoftTeamsSignInOutcome {
    MicrosoftTeamsSignInOutcome::NotSignedIn(read_entra_error("", detail, detail, None, None))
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
        .await;
    let response = match response {
        Ok(response) => response,
        Err(err) => return could_not_ask(&err.without_url().to_string()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hours: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
            .single()
            .unwrap_or_default()
            + chrono::Duration::hours(hours)
    }

    #[test]
    fn an_expired_secret_reads_as_entra_says_it() {
        let body = json!({
            "error": "invalid_client",
            "error_description": "AADSTS7000222: The provided client secret keys for app 'abc' are expired. Visit the Azure portal to create new keys for your app: https://aka.ms/NewClientSecret. Trace ID: 1 Correlation ID: 2 Timestamp: 2026-12-16 12:00:00Z",
            "error_codes": [7000222],
            "trace_id": "1",
            "correlation_id": "2",
        });
        let reading = read_entra_error_answer(401, &body);
        assert!(reading.is_refusal);
        assert_eq!(reading.problem, Some(WorkspaceAppProblem::SecretExpired));
        assert_eq!(reading.code.as_deref(), Some("AADSTS7000222"));
        assert_eq!(
            reading.description.as_deref(),
            Some("AADSTS7000222: The provided client secret keys for app 'abc' are expired.")
        );
    }

    #[test]
    fn entra_unavailable_is_no_refusal() {
        let body = json!({ "error": "temporarily_unavailable", "error_description": "AADSTS50000: try later." });
        let reading = read_entra_error_answer(503, &body);
        assert!(!reading.is_refusal);
        assert_eq!(reading.code.as_deref(), Some("AADSTS50000"));
        assert!(reading.detail.is_some());
    }

    #[test]
    fn a_refusal_without_a_code_is_a_sign_in_refused() {
        let reading = read_entra_error_answer(400, &json!({ "error": "invalid_scope" }));
        assert!(reading.is_refusal);
        assert_eq!(reading.problem, Some(WorkspaceAppProblem::SignInRefused));
        assert_eq!(reading.code, None);
    }

    #[test]
    fn a_check_is_due_daily_and_hourly_while_failing() {
        let mut entry = MicrosoftTeamsAppHealthEntry::default();
        assert!(is_microsoft_teams_check_due(&entry, at(0)));
        entry.last_checked_at = Some(iso(at(0)));
        assert!(!is_microsoft_teams_check_due(&entry, at(23)));
        assert!(is_microsoft_teams_check_due(&entry, at(24)));
        entry.failing_since = Some(iso(at(0)));
        entry.last_failed_at = Some(iso(at(0)));
        assert!(!is_microsoft_teams_check_due(&entry, at(0)));
        assert!(is_microsoft_teams_check_due(&entry, at(1)));
    }

    #[test]
    fn a_fingerprint_is_a_keyed_hash_of_length_prefixed_parts() {
        let one = fingerprint("key", &[Some("microsoft-teams"), Some(" a "), None]);
        let two = fingerprint("key", &[Some("microsoft-teams"), Some("a"), Some("")]);
        assert_eq!(one, two);
        assert_ne!(
            one,
            fingerprint("other", &[Some("microsoft-teams"), Some("a")])
        );
        assert_eq!(one.len(), 64);
    }

    #[test]
    fn an_entry_learned_with_other_settings_reads_as_nothing_known() {
        let stored = json!({
            "fingerprint": "old",
            "lastSignedInAt": "2026-12-16T12:00:00Z",
            "incomingFingerprint": "in",
            "incomingRefusedSince": "2026-12-16T12:00:00.000Z",
            "lastIncomingRefusedAt": "2026-12-16T12:00:00.000Z",
            "incomingRefusedCount": 3,
            "incomingProblem": "bot-app-id-mismatch",
        });
        let entry = read_microsoft_teams_entry(Some(&stored));
        assert_eq!(
            entry.last_signed_in_at.as_deref(),
            Some("2026-12-16T12:00:00.000Z")
        );
        let current = current_microsoft_teams_entry(&entry, "new", Some("in"));
        assert_eq!(current.fingerprint.as_deref(), Some("new"));
        assert_eq!(current.last_signed_in_at, None);
        assert_eq!(current.incoming_refused_count, 3);
        let moved = current_microsoft_teams_entry(&entry, "new", Some("moved"));
        assert_eq!(moved.incoming_refused_count, 0);
    }

    fn teams_settings(
        client_id: &str,
        client_secret: &str,
        tenant_id: &str,
    ) -> MicrosoftTeamsAppSettings {
        let set = |value: &str| (!value.is_empty()).then(|| value.to_string());
        MicrosoftTeamsAppSettings {
            client_id: set(client_id),
            client_secret: set(client_secret),
            tenant_id: set(tenant_id),
            ..MicrosoftTeamsAppSettings::default()
        }
    }

    fn teams_status(
        settings: &MicrosoftTeamsAppSettings,
        entry: &MicrosoftTeamsAppHealthEntry,
    ) -> WorkspaceAppStatus {
        microsoft_teams_status(&settings.settings(), entry, settings.client_id.as_deref())
    }

    #[test]
    fn the_teams_app_is_not_set_up_or_set_up_in_part_by_its_settings() {
        let entry = MicrosoftTeamsAppHealthEntry {
            last_signed_in_at: Some(iso(at(0))),
            ..MicrosoftTeamsAppHealthEntry::default()
        };
        let none = teams_status(&teams_settings("", " ", ""), &entry);
        assert_eq!(none.state, WorkspaceAppState::NotSetUp);
        assert_eq!(none.app, WorkspaceApp::MicrosoftTeams);
        assert!(none.failures.is_empty());
        assert_eq!(none.last_worked_at, None);

        // A value of spaces is no setting.
        let part = teams_status(&teams_settings("app", " ", ""), &entry);
        assert_eq!(part.state, WorkspaceAppState::Failing);
        assert_eq!(part.failures.len(), 1);
        assert_eq!(
            part.failures[0].problem,
            WorkspaceAppProblem::SettingMissing
        );
        assert_eq!(
            part.failures[0].setting.as_deref(),
            Some("MICROSOFT_TEAMS_APP_CLIENT_SECRET, MICROSOFT_TEAMS_APP_TENANT_ID")
        );
        assert_eq!(
            part.last_worked_at.as_deref(),
            Some("2026-12-16T12:00:00.000Z")
        );
        assert_eq!(part.outage_failure(), None);
    }

    #[test]
    fn the_teams_app_works_once_entra_signed_it_in_unless_a_later_check_could_not_ask() {
        let settings = teams_settings("app", "secret", "tenant");
        let mut entry = MicrosoftTeamsAppHealthEntry::default();
        assert_eq!(
            teams_status(&settings, &entry).state,
            WorkspaceAppState::Untested
        );

        entry.last_signed_in_at = Some(iso(at(0)));
        let working = teams_status(&settings, &entry);
        assert_eq!(working.state, WorkspaceAppState::Working);
        assert_eq!(
            working.last_worked_at.as_deref(),
            Some("2026-12-16T12:00:00.000Z")
        );

        // A check that could not ask, before the sign-in: still working.
        entry.last_checked_at = Some(iso(at(-1)));
        entry.check_problem = Some("connect ETIMEDOUT".to_string());
        let older = teams_status(&settings, &entry);
        assert_eq!(older.state, WorkspaceAppState::Working);
        assert_eq!(older.check_problem, None);
        assert_eq!(
            older.last_checked_at.as_deref(),
            Some("2026-12-16T11:00:00.000Z")
        );

        // Since the sign-in: not checked, and why.
        entry.last_checked_at = Some(iso(at(1)));
        let newer = teams_status(&settings, &entry);
        assert_eq!(newer.state, WorkspaceAppState::Untested);
        assert_eq!(newer.check_problem.as_deref(), Some("connect ETIMEDOUT"));
    }

    #[test]
    fn the_teams_app_fails_while_entra_its_bot_or_teams_tokens_refuse_it() {
        let settings = teams_settings("app-id", "secret", "tenant");
        let mut entry = MicrosoftTeamsAppHealthEntry {
            last_signed_in_at: Some(iso(at(-48))),
            failing_since: Some(iso(at(-2))),
            last_failed_at: Some(iso(at(0))),
            problem: Some(WorkspaceAppProblem::SecretExpired),
            error_code: Some("AADSTS7000222".to_string()),
            error_description: Some(
                "AADSTS7000222: The provided client secret keys are expired.".to_string(),
            ),
            ..MicrosoftTeamsAppHealthEntry::default()
        };
        let failing = teams_status(&settings, &entry);
        assert_eq!(failing.state, WorkspaceAppState::Failing);
        assert_eq!(
            failing.failures,
            vec![WorkspaceAppFailure {
                problem: WorkspaceAppProblem::SecretExpired,
                since: Some("2026-12-16T10:00:00.000Z".to_string()),
                code: Some("AADSTS7000222".to_string()),
                error: Some(
                    "AADSTS7000222: The provided client secret keys are expired.".to_string()
                ),
                setting: None,
                app_id: None,
            }]
        );
        assert_eq!(
            failing.outage_failure().map(|failure| failure.problem),
            Some(WorkspaceAppProblem::SecretExpired)
        );

        // A refusal with no problem kept, nor words: sign-in refused, in its code.
        entry.problem = None;
        entry.error_description = None;
        let refused = teams_status(&settings, &entry);
        assert_eq!(
            refused.failures[0].problem,
            WorkspaceAppProblem::SignInRefused
        );
        assert_eq!(refused.failures[0].error.as_deref(), Some("AADSTS7000222"));

        // The Bot Framework refusing the bot, and Teams' tokens for another app
        // ID, three at least: each a failure, with the app ID the server runs with.
        entry.failing_since = None;
        entry.bot_refused_since = Some(iso(at(-1)));
        entry.bot_refusal = Some("403 BotNotRegistered".to_string());
        entry.incoming_refused_since = Some(iso(at(-3)));
        entry.last_incoming_refused_at = Some(iso(at(0)));
        entry.incoming_problem = Some(WorkspaceAppProblem::BotAppIdMismatch);
        entry.incoming_refusal = Some("other-app".to_string());
        entry.incoming_refused_count = 2;
        let two = teams_status(&settings, &entry);
        assert_eq!(
            two.failures
                .iter()
                .map(|failure| failure.problem)
                .collect::<Vec<_>>(),
            vec![WorkspaceAppProblem::BotRefused]
        );
        assert_eq!(
            two.failures[0].code.as_deref(),
            Some("403 BotNotRegistered")
        );
        entry.incoming_refused_count = 3;
        let three = teams_status(&settings, &entry);
        assert_eq!(three.failures.len(), 2);
        assert_eq!(
            three.failures[1].problem,
            WorkspaceAppProblem::BotAppIdMismatch
        );
        assert_eq!(three.failures[1].app_id.as_deref(), Some("app-id"));
        assert_eq!(three.failures[1].code.as_deref(), Some("other-app"));
        entry.incoming_problem = Some(WorkspaceAppProblem::BotCloudMismatch);
        assert_eq!(teams_status(&settings, &entry).failures[1].app_id, None);

        // This release learns neither the bot's posts nor Teams' tokens: what
        // a Node release noted of them is not read.
        let learned = entry.as_learned_here();
        assert_eq!(learned.bot_refused_since, None);
        assert_eq!(learned.bot_refusal, None);
        assert_eq!(learned.incoming_refused_since, None);
        assert_eq!(learned.incoming_refused_count, 0);
        assert_eq!(learned.last_signed_in_at, entry.last_signed_in_at);
        assert_eq!(
            teams_status(&settings, &learned).state,
            WorkspaceAppState::Working
        );
    }

    #[test]
    fn the_status_learned_here_reads_the_entry_of_the_settings_now() {
        let settings = MicrosoftTeamsAppSettings {
            encryption_secret: Some("key".to_string()),
            ..teams_settings("app", "secret", "tenant")
        };
        let stored = json!({
            "fingerprint": settings.fingerprint(),
            "lastSignedInAt": "2026-12-14T12:00:00.000Z",
            "failingSince": "2026-12-16T10:00:00.000Z",
            "lastFailedAt": "2026-12-16T12:00:00.000Z",
            "problem": "secret-expired",
            "errorCode": "AADSTS7000222",
            "botRefusedSince": "2026-12-16T11:00:00.000Z",
            "botRefusal": "401 Unauthorized",
        });
        let status = settings.status_learned_here(Some(&stored));
        assert_eq!(status.state, WorkspaceAppState::Failing);
        assert_eq!(
            status
                .failures
                .iter()
                .map(|failure| failure.problem)
                .collect::<Vec<_>>(),
            vec![WorkspaceAppProblem::SecretExpired]
        );
        // Learned with another secret: nothing known.
        let moved = MicrosoftTeamsAppSettings {
            client_secret: Some("new".to_string()),
            ..settings.clone()
        };
        assert_eq!(
            moved.status_learned_here(Some(&stored)).state,
            WorkspaceAppState::Untested
        );
        assert_eq!(
            teams_settings("", "", "")
                .status_learned_here(Some(&stored))
                .state,
            WorkspaceAppState::NotSetUp
        );
    }
}
