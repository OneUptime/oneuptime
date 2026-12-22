use super::*;

// ============================================================================
// The Slack app
// ============================================================================

/// What the server keeps of its Slack app (`GlobalConfig.slackAppHealth`,
/// `SlackAppHealthEntry`), in two halves: the requests Slack sends, checked
/// against `SLACK_APP_SIGNING_SECRET`, and the token exchanges, made with
/// `SLACK_APP_CLIENT_ID` and `_SECRET`. Each half is marked with a keyed hash
/// of its settings, and read as nothing known once they change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackAppHealthEntry {
    pub signing_secret_fingerprint: Option<String>,
    /// The last request whose signature matched, written at most once an hour.
    pub last_accepted_at: Option<String>,
    /// The refusals since the last request accepted: the first, the last,
    /// how many were noted.
    pub refused_since: Option<String>,
    pub last_refused_at: Option<String>,
    pub refused_count: i64,
    /// Noted since only refusals of requests that name a workspace this
    /// server is connected to count (#13058). A run noted before, which
    /// forged requests could have made, is not read.
    pub refusals_of_connected_workspaces: bool,
    pub client_fingerprint: Option<String>,
    /// The last token exchange Slack took, written at most once an hour.
    pub last_exchanged_at: Option<String>,
    /// Since when Slack refuses the app's credentials, and its error.
    pub exchange_failing_since: Option<String>,
    pub last_exchange_failed_at: Option<String>,
    pub exchange_error: Option<String>,
}

impl SlackAppHealthEntry {
    /// The entry as it is stored (`WorkspaceAppHealthUtil.toJSON`): every
    /// key, a null for what is not known.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Map::new()))
    }

    /// Whether Slack's requests say the signing secret is wrong
    /// (`isSigningSecretRefused`): refused for ten minutes at least, three
    /// times at least, and none accepted since the first.
    pub fn is_signing_secret_refused(&self) -> bool {
        let (Some(since), Some(last)) = (
            parse_date(self.refused_since.as_deref()),
            parse_date(self.last_refused_at.as_deref()),
        ) else {
            return false;
        };
        self.refused_count >= SLACK_REFUSALS_FAILING_COUNT
            && (last - since).num_milliseconds() >= SLACK_REFUSALS_FAILING_AFTER_MS
    }

    /// Whether a refusal now goes on the refusals before it, rather than
    /// starting again (`continuesRefusals`).
    pub(super) fn continues_refusals(&self, now: DateTime<Utc>) -> bool {
        if self.refused_since.is_none() || self.last_refused_at.is_none() {
            return false;
        }
        if self.is_signing_secret_refused() {
            return true;
        }
        age_of(self.last_refused_at.as_deref(), now).is_some_and(|gap| gap <= SLACK_REFUSALS_GAP_MS)
    }
}

/// The Slack app's entry, read whole from whatever was stored
/// (`readSlackEntry`). A run of refusals noted before only requests naming a
/// workspace this server is connected to counted (#13058) is not read:
/// forged requests could have made it.
pub fn read_slack_entry(value: Option<&Value>) -> SlackAppHealthEntry {
    let Some(value) = value.and_then(Value::as_object) else {
        return SlackAppHealthEntry::default();
    };
    let is_run_counted = value.get("refusalsOfConnectedWorkspaces") == Some(&Value::Bool(true));
    let counted = |key: &str| is_run_counted.then(|| read_date(value.get(key))).flatten();
    SlackAppHealthEntry {
        signing_secret_fingerprint: read_stored_text(value.get("signingSecretFingerprint")),
        last_accepted_at: read_date(value.get("lastAcceptedAt")),
        refused_since: counted("refusedSince"),
        last_refused_at: counted("lastRefusedAt"),
        refused_count: if is_run_counted {
            read_count(value.get("refusedCount"))
        } else {
            0
        },
        refusals_of_connected_workspaces: is_run_counted,
        client_fingerprint: read_stored_text(value.get("clientFingerprint")),
        last_exchanged_at: read_date(value.get("lastExchangedAt")),
        exchange_failing_since: read_date(value.get("exchangeFailingSince")),
        last_exchange_failed_at: read_date(value.get("lastExchangeFailedAt")),
        exchange_error: read_stored_text(value.get("exchangeError")),
    }
}

/// The Slack entry, as far as it was learned with the settings the server
/// runs with now (`getCurrentSlackEntry`): a half learned with others reads
/// as nothing known, and is marked with the settings now, for the next write.
pub fn current_slack_entry(
    entry: &SlackAppHealthEntry,
    signing_secret_fingerprint: &str,
    client_fingerprint: &str,
) -> SlackAppHealthEntry {
    let mut current = entry.clone();
    if entry.signing_secret_fingerprint.as_deref() != Some(signing_secret_fingerprint) {
        current.signing_secret_fingerprint = Some(signing_secret_fingerprint.to_string());
        current.last_accepted_at = None;
        current.refused_since = None;
        current.last_refused_at = None;
        current.refused_count = 0;
        current.refusals_of_connected_workspaces = false;
    }
    if entry.client_fingerprint.as_deref() != Some(client_fingerprint) {
        current.client_fingerprint = Some(client_fingerprint.to_string());
        current.last_exchanged_at = None;
        current.exchange_failing_since = None;
        current.last_exchange_failed_at = None;
        current.exchange_error = None;
    }
    current
}

/// The settings of the Slack app the server runs with, as Node's
/// `EnvironmentConfig` reads them: a value, or none when unset or empty.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SlackAppSettings {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub signing_secret: Option<String>,
    /// `ENCRYPTION_SECRET`, as it is set.
    pub encryption_secret: Option<String>,
}

/// Which settings are set, never a secret.
impl std::fmt::Debug for SlackAppSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackAppSettings")
            .field("client_id", &self.client_id)
            .field("has_client_secret", &self.client_secret.is_some())
            .field("has_signing_secret", &self.signing_secret.is_some())
            .field("has_encryption_secret", &self.encryption_secret.is_some())
            .finish()
    }
}

impl SlackAppSettings {
    /// The settings from `lookup`, which reads a variable as it is set.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| lookup(name).filter(|value| !value.is_empty());
        Self {
            client_id: set("SLACK_APP_CLIENT_ID"),
            client_secret: set("SLACK_APP_CLIENT_SECRET"),
            signing_secret: set("SLACK_APP_SIGNING_SECRET"),
            encryption_secret: set("ENCRYPTION_SECRET"),
        }
    }

    /// Each setting of the app, by its variable's name, and whether it is
    /// set: a value that is not only spaces (`getSettings`).
    pub fn settings(&self) -> [WorkspaceAppSetting; 3] {
        let of = |name: &'static str, value: &Option<String>| WorkspaceAppSetting {
            name,
            is_set: value
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty()),
        };
        [
            of(SLACK_APP_SETTING_NAMES[0], &self.client_id),
            of(SLACK_APP_SETTING_NAMES[1], &self.client_secret),
            of(SLACK_APP_SETTING_NAMES[2], &self.signing_secret),
        ]
    }

    /// Whether every setting of the app is set: only then is anything
    /// learned of it (`isSetUp`).
    pub fn is_set_up(&self) -> bool {
        self.settings().iter().all(|setting| setting.is_set)
    }

    pub(super) fn key(&self) -> &str {
        self.encryption_secret.as_deref().unwrap_or("secret")
    }

    /// The hash the requests' half of an entry is marked with
    /// (`getSlackFingerprints().signingSecret`).
    pub fn signing_secret_fingerprint(&self) -> String {
        fingerprint(
            self.key(),
            &[Some("slack-signing-secret"), self.signing_secret.as_deref()],
        )
    }

    /// The hash the token exchanges' half is marked with
    /// (`getSlackFingerprints().client`).
    pub fn client_fingerprint(&self) -> String {
        fingerprint(
            self.key(),
            &[
                Some("slack-client"),
                self.client_id.as_deref(),
                self.client_secret.as_deref(),
            ],
        )
    }

    /// An entry as far as it was learned with these settings.
    pub fn current_entry(&self, stored: Option<&Value>) -> SlackAppHealthEntry {
        current_slack_entry(
            &read_slack_entry(stored),
            &self.signing_secret_fingerprint(),
            &self.client_fingerprint(),
        )
    }

    /// Where the app stands, from its entry as stored.
    pub fn status(&self, stored: Option<&Value>) -> WorkspaceAppStatus {
        slack_status(&self.settings(), &self.current_entry(stored))
    }
}

/// Where the Slack app stands (`getSlackStatus`): not set up while none of
/// its settings is; failing while one is not, while its requests say the
/// signing secret is wrong, or while Slack refuses its client ID or secret;
/// working once a request was accepted or a token exchanged with these
/// settings. `entry` is as [`current_slack_entry`] gives it.
pub fn slack_status(
    settings: &[WorkspaceAppSetting],
    entry: &SlackAppHealthEntry,
) -> WorkspaceAppStatus {
    let (is_any_set, missing) = missing_setting(settings);
    if !is_any_set {
        return not_set_up(WorkspaceApp::Slack);
    }
    let last_worked_at = later_of(
        entry.last_accepted_at.as_deref(),
        entry.last_exchanged_at.as_deref(),
    )
    .map(str::to_string);
    if let Some(missing) = missing {
        return status_of(
            WorkspaceApp::Slack,
            vec![setting_missing(missing)],
            last_worked_at,
            false,
        );
    }
    let mut failures = Vec::new();
    if entry.is_signing_secret_refused() {
        failures.push(WorkspaceAppFailure::of(
            WorkspaceAppProblem::SigningSecretRefused,
            entry.refused_since.clone(),
            None,
        ));
    }
    if entry.exchange_failing_since.is_some() {
        failures.push(WorkspaceAppFailure::of(
            WorkspaceAppProblem::ClientCredentialsRefused,
            entry.exchange_failing_since.clone(),
            entry.exchange_error.clone(),
        ));
    }
    status_of(WorkspaceApp::Slack, failures, last_worked_at, false)
}

/// The Slack workspace and Enterprise organization ids a refused request
/// names, as Slack writes them - `T0123ABCD`, `E0123ABCD` - each once, and a
/// few at most: anything else names nothing (`readSlackWorkspaceIds`).
pub fn read_slack_workspace_ids(ids: &[String]) -> Vec<String> {
    let mut read: Vec<String> = Vec::new();
    for id in ids {
        let id = id.trim();
        // `/^[A-Z][A-Z0-9]{1,31}$/`
        let is_id = (2..=MAX_SLACK_WORKSPACE_ID_LENGTH).contains(&id.len())
            && id.starts_with(|first: char| first.is_ascii_uppercase())
            && id
                .chars()
                .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit());
        if is_id && !read.iter().any(|known| known == id) {
            read.push(id.to_string());
        }
        if read.len() >= MAX_SLACK_WORKSPACE_IDS {
            break;
        }
    }
    read
}

/// Whether a request refused for its signature counts toward "the signing
/// secret is wrong" (#13058, `isRefusalCounted`): only one that names a
/// Slack workspace or Enterprise organization a project on this server is
/// connected to, which a stranger would have to know.
pub fn is_refusal_counted(
    workspace_ids: &[String],
    connected_workspace_ids: &std::collections::HashSet<String>,
) -> bool {
    read_slack_workspace_ids(workspace_ids)
        .iter()
        .any(|id| connected_workspace_ids.contains(id))
}

/// The Slack entry after a request was accepted, or refused for its
/// signature (`withSlackRequest`).
pub fn with_slack_request(
    entry: &SlackAppHealthEntry,
    is_accepted: bool,
    now: DateTime<Utc>,
) -> SlackAppHealthEntry {
    let at = iso(now);
    if is_accepted {
        return SlackAppHealthEntry {
            last_accepted_at: Some(at),
            refused_since: None,
            last_refused_at: None,
            refused_count: 0,
            refusals_of_connected_workspaces: false,
            ..entry.clone()
        };
    }
    if !entry.continues_refusals(now) {
        return SlackAppHealthEntry {
            refused_since: Some(at.clone()),
            last_refused_at: Some(at),
            refused_count: 1,
            refusals_of_connected_workspaces: true,
            ..entry.clone()
        };
    }
    SlackAppHealthEntry {
        last_refused_at: Some(at),
        refused_count: (entry.refused_count + 1).min(MAX_COUNT),
        refusals_of_connected_workspaces: true,
        ..entry.clone()
    }
}

/// Whether a request is news worth a write (`isSlackRequestNews`): the first
/// accepted after refusals, or in an hour; the first refusal of a run, the
/// one that makes the run say the signing secret is wrong, one every few
/// minutes before that (so they are counted), and the same news an hour
/// later.
pub fn is_slack_request_news(
    entry: &SlackAppHealthEntry,
    is_accepted: bool,
    now: DateTime<Utc>,
) -> bool {
    if is_accepted {
        if entry.refused_since.is_some() {
            return true;
        }
        return age_of(entry.last_accepted_at.as_deref(), now)
            .is_none_or(|age| age >= WORKSPACE_APP_REWRITE_INTERVAL_MS);
    }
    if !entry.continues_refusals(now) {
        return true;
    }
    let is_refused = entry.is_signing_secret_refused();
    if !is_refused && with_slack_request(entry, false, now).is_signing_secret_refused() {
        return true;
    }
    let interval = if is_refused {
        WORKSPACE_APP_REWRITE_INTERVAL_MS
    } else {
        SLACK_REFUSAL_NOTE_INTERVAL_MS
    };
    age_of(entry.last_refused_at.as_deref(), now).is_none_or(|since_last| since_last >= interval)
}

/// How a Slack token exchange went (`SlackExchangeOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlackExchangeOutcome {
    /// Slack took the app's client ID and secret.
    Exchanged,
    /// It refused them, with its error: `invalid_client_id`, `bad_client_secret`.
    Refused(String),
}

/// Whether a Slack token exchange's error is the app's own credentials'
/// fault (`isSlackClientError`): anything else - a code used twice, a
/// redirect not allowed - is one person's exchange, not the app's.
pub fn is_slack_client_error(error: &str) -> bool {
    SLACK_CLIENT_ERRORS.contains(&error.trim())
}

/// The Slack entry after a token exchange went as it did (`withSlackExchange`).
pub fn with_slack_exchange(
    entry: &SlackAppHealthEntry,
    outcome: &SlackExchangeOutcome,
    now: DateTime<Utc>,
) -> SlackAppHealthEntry {
    let at = iso(now);
    match outcome {
        SlackExchangeOutcome::Exchanged => SlackAppHealthEntry {
            last_exchanged_at: Some(at),
            exchange_failing_since: None,
            last_exchange_failed_at: None,
            exchange_error: None,
            ..entry.clone()
        },
        SlackExchangeOutcome::Refused(error) => SlackAppHealthEntry {
            exchange_failing_since: entry
                .exchange_failing_since
                .clone()
                .or_else(|| Some(at.clone())),
            last_exchange_failed_at: Some(at),
            exchange_error: read_text(error),
            ..entry.clone()
        },
    }
}

/// Whether a token exchange is news (`isSlackExchangeNews`): a change at
/// once, the same an hour later.
pub fn is_slack_exchange_news(
    entry: &SlackAppHealthEntry,
    outcome: &SlackExchangeOutcome,
    now: DateTime<Utc>,
) -> bool {
    match outcome {
        SlackExchangeOutcome::Exchanged => {
            entry.exchange_failing_since.is_some()
                || age_of(entry.last_exchanged_at.as_deref(), now)
                    .is_none_or(|age| age >= WORKSPACE_APP_REWRITE_INTERVAL_MS)
        }
        SlackExchangeOutcome::Refused(error) => {
            entry.exchange_failing_since.is_none()
                || entry.exchange_error != read_text(error)
                || age_of(entry.last_exchange_failed_at.as_deref(), now)
                    .is_none_or(|age| age >= WORKSPACE_APP_REWRITE_INTERVAL_MS)
        }
    }
}

// ============================================================================
// What the Teams bot's token requests, posts and the tokens Teams sends it say
// ============================================================================

/// Whether a token request is news (`isMicrosoftTeamsSignInNews`): a sign-in
/// after refusals, or in an hour; a refusal at first, with another code, or
/// an hour later. A request that got no answer from Entra is never news
/// here: it says nothing about the app.
pub fn is_microsoft_teams_sign_in_news(
    entry: &MicrosoftTeamsAppHealthEntry,
    outcome: &MicrosoftTeamsSignInOutcome,
    now: DateTime<Utc>,
) -> bool {
    match outcome {
        MicrosoftTeamsSignInOutcome::SignedIn => {
            entry.failing_since.is_some()
                || age_of(entry.last_signed_in_at.as_deref(), now)
                    .is_none_or(|age| age >= WORKSPACE_APP_REWRITE_INTERVAL_MS)
        }
        MicrosoftTeamsSignInOutcome::NotSignedIn(error) if !error.is_refusal => false,
        MicrosoftTeamsSignInOutcome::NotSignedIn(error) => {
            entry.failing_since.is_none()
                || entry.error_code != error.code
                || entry.problem != error.problem
                || age_of(entry.last_failed_at.as_deref(), now)
                    .is_none_or(|age| age >= WORKSPACE_APP_REWRITE_INTERVAL_MS)
        }
    }
}

/// How the Teams bot's posts of a message went, as the Bot Framework
/// answered (#13054, `MicrosoftTeamsPostOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicrosoftTeamsPostOutcome {
    /// One went out.
    Posted,
    /// The bot itself was refused, with the Bot Framework's answer:
    /// `401 Unauthorized`, `403 BotNotRegistered`.
    Refused(String),
}

/// The Teams entry after the bot's posts of a message went as they did
/// (`withMicrosoftTeamsPost`): one that went out ends a refusal of the bot;
/// a refusal of the bot itself is kept with the Bot Framework's answer,
/// since the first.
pub fn with_microsoft_teams_post(
    entry: &MicrosoftTeamsAppHealthEntry,
    outcome: &MicrosoftTeamsPostOutcome,
    now: DateTime<Utc>,
) -> MicrosoftTeamsAppHealthEntry {
    match outcome {
        MicrosoftTeamsPostOutcome::Posted => MicrosoftTeamsAppHealthEntry {
            bot_refused_since: None,
            last_bot_refused_at: None,
            bot_refusal: None,
            ..entry.clone()
        },
        MicrosoftTeamsPostOutcome::Refused(refusal) => {
            let at = iso(now);
            MicrosoftTeamsAppHealthEntry {
                bot_refused_since: entry.bot_refused_since.clone().or_else(|| Some(at.clone())),
                last_bot_refused_at: Some(at),
                bot_refusal: read_text(refusal),
                ..entry.clone()
            }
        }
    }
}

/// Whether a post is news (`isMicrosoftTeamsPostNews`): one that went out
/// while the bot was refused; a refusal at first, with another answer, or an
/// hour later. A post that goes out while nothing is wrong is never news:
/// Entra's sign-ins say when the app last worked.
pub fn is_microsoft_teams_post_news(
    entry: &MicrosoftTeamsAppHealthEntry,
    outcome: &MicrosoftTeamsPostOutcome,
    now: DateTime<Utc>,
) -> bool {
    match outcome {
        MicrosoftTeamsPostOutcome::Posted => entry.bot_refused_since.is_some(),
        MicrosoftTeamsPostOutcome::Refused(refusal) => {
            entry.bot_refused_since.is_none()
                || entry.bot_refusal != read_text(refusal)
                || age_of(entry.last_bot_refused_at.as_deref(), now)
                    .is_none_or(|age| age >= WORKSPACE_APP_REWRITE_INTERVAL_MS)
        }
    }
}

/// How the bot's check of a token Teams sent went (#13057,
/// `MicrosoftTeamsIncomingOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicrosoftTeamsIncomingOutcome {
    /// The bot took it.
    Accepted,
    /// It refused it although the Bot Framework signed it: for another app ID
    /// ([`WorkspaceAppProblem::BotAppIdMismatch`], with the app ID it is for),
    /// or from the other Azure cloud's Bot Framework
    /// ([`WorkspaceAppProblem::BotCloudMismatch`], with its issuer).
    Refused {
        problem: WorkspaceAppProblem,
        refusal: String,
    },
}

/// The Teams entry after the bot checked a token Teams sent
/// (`withMicrosoftTeamsIncoming`): one accepted ends the refusals; one
/// refused is counted on them, with its reason and the token's word for it,
/// the last one's.
pub fn with_microsoft_teams_incoming(
    entry: &MicrosoftTeamsAppHealthEntry,
    outcome: &MicrosoftTeamsIncomingOutcome,
    now: DateTime<Utc>,
) -> MicrosoftTeamsAppHealthEntry {
    match outcome {
        MicrosoftTeamsIncomingOutcome::Accepted => entry.clone().without_incoming_refusals(),
        MicrosoftTeamsIncomingOutcome::Refused { problem, refusal } => {
            let at = iso(now);
            MicrosoftTeamsAppHealthEntry {
                incoming_refused_since: entry
                    .incoming_refused_since
                    .clone()
                    .or_else(|| Some(at.clone())),
                last_incoming_refused_at: Some(at),
                incoming_refused_count: (entry.incoming_refused_count + 1).min(MAX_COUNT),
                incoming_problem: Some(*problem),
                incoming_refusal: read_text(refusal),
                ..entry.clone()
            }
        }
    }
}

/// Whether a token the bot checked is news (`isMicrosoftTeamsIncomingNews`):
/// one accepted while refusals are noted; each refused one until they say
/// the settings do not match, so they are counted; after that, one for
/// another reason or app ID at most every few minutes, and the same an hour
/// later. A token accepted while nothing is refused is never news: Entra's
/// sign-ins say when the app last worked.
pub fn is_microsoft_teams_incoming_news(
    entry: &MicrosoftTeamsAppHealthEntry,
    outcome: &MicrosoftTeamsIncomingOutcome,
    now: DateTime<Utc>,
) -> bool {
    match outcome {
        MicrosoftTeamsIncomingOutcome::Accepted => entry.incoming_refused_since.is_some(),
        MicrosoftTeamsIncomingOutcome::Refused { problem, refusal } => {
            if !entry.is_incoming_refused() {
                return true;
            }
            let is_changed = entry.incoming_problem != Some(*problem)
                || entry.incoming_refusal != read_text(refusal);
            let interval = if is_changed {
                MICROSOFT_TEAMS_INCOMING_NOTE_INTERVAL_MS
            } else {
                WORKSPACE_APP_REWRITE_INTERVAL_MS
            };
            age_of(entry.last_incoming_refused_at.as_deref(), now).is_none_or(|age| age >= interval)
        }
    }
}

// ============================================================================
// Both apps
// ============================================================================

/// Where both apps stand, as one (`WorkspaceAppHealthUtil.summarize`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAppsSummary {
    pub state: WorkspaceAppState,
    /// Since when the first failure has lasted, or when the last one worked.
    pub time: Option<String>,
}

/// Where both stand, as one (`summarize`): not set up while neither is;
/// failing while either is; not checked yet while either is not; working
/// once each that is set up has. The time is since when the first failure
/// has lasted, or when the last one worked.
pub fn summarize(statuses: &[WorkspaceAppStatus]) -> WorkspaceAppsSummary {
    let set_up: Vec<&WorkspaceAppStatus> = statuses
        .iter()
        .filter(|status| status.state != WorkspaceAppState::NotSetUp)
        .collect();
    if set_up.is_empty() {
        return WorkspaceAppsSummary {
            state: WorkspaceAppState::NotSetUp,
            time: None,
        };
    }
    let failing: Vec<&&WorkspaceAppStatus> = set_up
        .iter()
        .filter(|status| status.state == WorkspaceAppState::Failing)
        .collect();
    if !failing.is_empty() {
        let mut since: Vec<(DateTime<Utc>, &String)> = failing
            .iter()
            .flat_map(|status| status.failures.iter())
            .filter_map(|failure| {
                let text = failure.since.as_ref()?;
                Some((parse_date(Some(text))?, text))
            })
            .collect();
        since.sort_by_key(|(at, _)| *at);
        return WorkspaceAppsSummary {
            state: WorkspaceAppState::Failing,
            time: since.first().map(|(_, text)| (*text).clone()),
        };
    }
    if set_up
        .iter()
        .any(|status| status.state == WorkspaceAppState::Untested)
    {
        return WorkspaceAppsSummary {
            state: WorkspaceAppState::Untested,
            time: None,
        };
    }
    let latest = set_up.iter().fold(None, |latest: Option<&str>, status| {
        later_of(latest, status.last_worked_at.as_deref())
    });
    WorkspaceAppsSummary {
        state: WorkspaceAppState::Working,
        time: latest.map(str::to_string),
    }
}

/// `GlobalConfig.slackAppHealth` and `.microsoftTeamsAppHealth`, as stored
/// (`WorkspaceAppHealthStatus.readConfig`).
pub async fn read_workspace_app_health(
    pool: &PgPool,
) -> Result<(Option<Value>, Option<Value>), sqlx::Error> {
    let row: Option<(Option<Value>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "slackAppHealth", "microsoftTeamsAppHealth" FROM "GlobalConfig" WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await?;
    Ok(row.unwrap_or_default())
}

/// Writes the Slack entry alone: no hooks, and `updatedAt` left as it is
/// (`WorkspaceAppHealthStatus.write`).
pub async fn write_slack_app_health(
    pool: &PgPool,
    entry: &SlackAppHealthEntry,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "GlobalConfig" SET "slackAppHealth" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(entry.to_json())
        .execute(pool)
        .await
        .map(|_| ())
}

/// Both apps, where they stand, from the settings and their entries as stored
/// (`WorkspaceAppHealthStatus.getStatusesFrom`): Slack, then Microsoft Teams.
pub fn workspace_app_statuses(
    slack: &SlackAppSettings,
    microsoft_teams: &MicrosoftTeamsAppSettings,
    slack_stored: Option<&Value>,
    microsoft_teams_stored: Option<&Value>,
) -> [WorkspaceAppStatus; 2] {
    [
        slack.status(slack_stored),
        microsoft_teams.status(microsoft_teams_stored),
    ]
}
