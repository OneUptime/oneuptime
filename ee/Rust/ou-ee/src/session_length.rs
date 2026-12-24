//! Session lengths in the Enterprise Edition (`ee/Server/SessionLength`): how long a sign-in to
//! OneUptime lasts, set by a master admin (Admin Dashboard > Settings > Session Length) - a
//! length and an idle timeout for every sign-in, and SSO sign-ins' own when they have them.
//!
//! - [`PgSessionLengthStore`] reads them where Node keeps them: the five columns of the zero
//!   `GlobalConfig` row (`SessionLengthStore.readLengths`).
//! - [`SessionLengthProvider`] holds them as Node's does (`SessionLengthProvider`). It is what
//!   core asks at every sign-in, renewal and request that carries a session, and tells when they
//!   change: core's [`SessionLengthSource`] (`getUserSessionLengths`,
//!   `forgetUserSessionLengths`).
//! - [`SessionLengthArea`] reads them at boot (`SessionLengthArea.init`).
//!
//! Without them there are no lengths, and every sign-in lasts as it does on the Community
//! Edition. The license does not decide here: setting the lengths needs it, and once set they
//! keep applying when it lapses.

use crate::EnterpriseAreaHook;
use async_trait::async_trait;
use ou_auth::session_length::{
    SessionLengthRule, SessionLengthSource, SessionLengths,
    DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES, MAX_SESSION_LENGTH_IN_MINUTES,
    MIN_SESSION_IDLE_TIMEOUT_IN_MINUTES, MIN_SESSION_LENGTH_IN_MINUTES,
};
use ou_auth::AuthError;
use ou_base_api::{AuthClock, SystemClock};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::fmt;
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

/// How long lengths read are held before they are read again
/// (`SESSION_LENGTHS_CACHE_TTL_IN_MS`).
pub const SESSION_LENGTHS_CACHE_TTL_MS: i64 = 30 * 1000;

/// How long after a read that failed the next is tried
/// (`SESSION_LENGTHS_RETRY_AFTER_FAILURE_IN_MS`).
pub const SESSION_LENGTHS_RETRY_AFTER_FAILURE_MS: i64 = 5 * 1000;

/// Why a session cannot be checked while the lengths have never been read
/// (`SESSION_LENGTHS_UNREAD_MESSAGE`).
pub const SESSION_LENGTHS_UNREAD_MESSAGE: &str = "The server's session lengths could not be read yet, so no session can be checked against them. Try again in a moment.";

/// Exact Node refusal message for invalid session length columns (`SESSION_LENGTH_PROBLEM`).
pub const SESSION_LENGTH_PROBLEM: &str = "A session length must be a whole number of minutes from 15 to 525600 (a year), or empty for no limit.";

/// Exact Node refusal message for invalid idle timeout columns (`SESSION_IDLE_TIMEOUT_PROBLEM`).
pub const SESSION_IDLE_TIMEOUT_PROBLEM: &str = "An idle timeout must be a whole number of minutes from 15 to 43200 (30 days), or empty for 30 days.";

/// Exact Node refusal message for invalid `useSeparateSsoSessionLengths` (`SEPARATE_SSO_SESSION_LENGTHS_PROBLEM`).
pub const SEPARATE_SSO_SESSION_LENGTHS_PROBLEM: &str =
    "Separate lengths for SSO sign-ins must be true or false.";

/// The five `GlobalConfig` columns validated by `POST /api/session-length/preview`
/// (`SESSION_LENGTH_SETTING_COLUMNS`), in Node's exact validation order.
pub const SESSION_LENGTH_SETTING_COLUMNS: [&str; 5] = [
    "sessionLengthInMinutes",
    "sessionIdleTimeoutInMinutes",
    "ssoSessionLengthInMinutes",
    "ssoSessionIdleTimeoutInMinutes",
    "useSeparateSsoSessionLengths",
];

/// Validates one `GlobalConfig` session-length column value, matching Node's
/// `getSessionLengthSettingProblem` (`Types/UserSession/SessionLength.ts`).
pub fn get_session_length_setting_problem(column: &str, value: &Value) -> Option<&'static str> {
    if value.is_null() {
        return None;
    }
    match column {
        "useSeparateSsoSessionLengths" => {
            (!value.is_boolean()).then_some(SEPARATE_SSO_SESSION_LENGTHS_PROBLEM)
        }
        "sessionLengthInMinutes" | "ssoSessionLengthInMinutes" => {
            let valid = value.as_i64().is_some_and(|v| {
                (MIN_SESSION_LENGTH_IN_MINUTES..=MAX_SESSION_LENGTH_IN_MINUTES).contains(&v)
            });
            (!valid).then_some(SESSION_LENGTH_PROBLEM)
        }
        "sessionIdleTimeoutInMinutes" | "ssoSessionIdleTimeoutInMinutes" => {
            let valid = value.as_i64().is_some_and(|v| {
                (MIN_SESSION_IDLE_TIMEOUT_IN_MINUTES..=DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES)
                    .contains(&v)
            });
            (!valid).then_some(SESSION_IDLE_TIMEOUT_PROBLEM)
        }
        _ => None,
    }
}

/// Parses and validates a `POST /api/session-length/preview` JSON body, matching Node's
/// `parseSessionLengthPreview` (`SessionLengthAPI.ts`): empty or non-object bodies default to
/// `{}` (all five columns unset), while each column is validated with
/// [`get_session_length_setting_problem`].
pub fn parse_session_length_preview(raw_body: &[u8]) -> Result<SessionLengths, &'static str> {
    let values: Map<String, Value> = if raw_body.iter().all(u8::is_ascii_whitespace) {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(raw_body) {
            Ok(Value::Object(map)) => map,
            Ok(_) => Map::new(),
            Err(_) => return Err("Invalid JSON request body."),
        }
    };

    for column in SESSION_LENGTH_SETTING_COLUMNS {
        if let Some(val) = values.get(column) {
            if let Some(problem) = get_session_length_setting_problem(column, val) {
                return Err(problem);
            }
        }
    }

    let settings = SessionLengthSettings {
        session_length_in_minutes: values.get("sessionLengthInMinutes").and_then(Value::as_i64),
        session_idle_timeout_in_minutes: values
            .get("sessionIdleTimeoutInMinutes")
            .and_then(Value::as_i64),
        use_separate_sso_session_lengths: values
            .get("useSeparateSsoSessionLengths")
            .and_then(Value::as_bool),
        sso_session_length_in_minutes: values
            .get("ssoSessionLengthInMinutes")
            .and_then(Value::as_i64),
        sso_session_idle_timeout_in_minutes: values
            .get("ssoSessionIdleTimeoutInMinutes")
            .and_then(Value::as_i64),
    };
    Ok(settings.lengths())
}

/// The five columns of the zero `GlobalConfig` row the lengths are kept in, as the database
/// holds them (`SESSION_LENGTH_SETTING_COLUMNS`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLengthSettings {
    /// `sessionLengthInMinutes`.
    pub session_length_in_minutes: Option<i64>,
    /// `sessionIdleTimeoutInMinutes`.
    pub session_idle_timeout_in_minutes: Option<i64>,
    /// `useSeparateSsoSessionLengths`.
    pub use_separate_sso_session_lengths: Option<bool>,
    /// `ssoSessionLengthInMinutes`.
    pub sso_session_length_in_minutes: Option<i64>,
    /// `ssoSessionIdleTimeoutInMinutes`.
    pub sso_session_idle_timeout_in_minutes: Option<i64>,
}

impl SessionLengthSettings {
    /// The lengths they set (`readSessionLengths`): a value no write could have set is unset,
    /// and SSO sign-ins are held to every sign-in's rule unless they have their own.
    pub fn lengths(self) -> SessionLengths {
        let standard = SessionLengthRule {
            length_in_minutes: self.session_length_in_minutes,
            idle_timeout_in_minutes: self.session_idle_timeout_in_minutes,
        };
        let sso = if self.use_separate_sso_session_lengths == Some(true) {
            SessionLengthRule {
                length_in_minutes: self.sso_session_length_in_minutes,
                idle_timeout_in_minutes: self.sso_session_idle_timeout_in_minutes,
            }
        } else {
            standard
        };
        // Each value read as `readSessionLengthValue` reads it; nothing left set is Node's
        // `NO_SESSION_LENGTHS`.
        SessionLengths { standard, sso }
            .limits()
            .unwrap_or_default()
    }
}

/// Where the lengths are read from (`SessionLengthProviderDependencies.loadLengths`).
#[async_trait]
pub trait SessionLengthsLoader: Send + Sync + fmt::Debug {
    /// The lengths as they are kept now, or why they cannot be read.
    async fn load_lengths(&self) -> Result<SessionLengths, String>;
}

/// The row's five columns, as `GlobalConfigService.findOneById` reads them as root: a row that
/// was deleted is no row.
const READ_SETTINGS: &str = r#"SELECT "sessionLengthInMinutes", "sessionIdleTimeoutInMinutes", "useSeparateSsoSessionLengths", "ssoSessionLengthInMinutes", "ssoSessionIdleTimeoutInMinutes" FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#;

/// The columns of [`READ_SETTINGS`], as the database answers them.
type SettingsRow = (
    Option<i32>,
    Option<i32>,
    Option<bool>,
    Option<i32>,
    Option<i32>,
);

/// The lengths where Node keeps them (`SessionLengthStore`).
#[derive(Clone)]
pub struct PgSessionLengthStore {
    pool: PgPool,
}

impl fmt::Debug for PgSessionLengthStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PgSessionLengthStore { .. }")
    }
}

impl PgSessionLengthStore {
    /// The store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The row's five columns, or `None` without a row: an installation that is still being set
    /// up.
    pub async fn read_settings(&self) -> Result<Option<SessionLengthSettings>, sqlx::Error> {
        let row: Option<SettingsRow> = sqlx::query_as(READ_SETTINGS)
            .bind(Uuid::nil())
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(
            |(length, idle, separate, sso_length, sso_idle)| SessionLengthSettings {
                session_length_in_minutes: length.map(i64::from),
                session_idle_timeout_in_minutes: idle.map(i64::from),
                use_separate_sso_session_lengths: separate,
                sso_session_length_in_minutes: sso_length.map(i64::from),
                sso_session_idle_timeout_in_minutes: sso_idle.map(i64::from),
            },
        ))
    }
}

#[async_trait]
impl SessionLengthsLoader for PgSessionLengthStore {
    /// `readLengths`: what the row applies to each kind of sign-in; no row is no lengths.
    async fn load_lengths(&self) -> Result<SessionLengths, String> {
        let settings = self.read_settings().await.map_err(|err| err.to_string())?;
        Ok(settings.unwrap_or_default().lengths())
    }
}

/// What a read gives the asks waiting on it: the lengths, or `None` when it failed.
type Loaded = Option<SessionLengths>;

/// One read of the lengths, and the change it was made after (`SessionLengthsLoad`).
#[derive(Debug)]
struct Load {
    id: u64,
    generation: u64,
    landed: watch::Receiver<Option<Loaded>>,
}

/// What the provider holds.
#[derive(Debug, Default)]
struct Held {
    /// `None` until the first read lands.
    lengths: Option<SessionLengths>,
    loaded_at_ms: i64,
    /// The change the lengths held were read after; `None` until the first read lands.
    loaded_generation: Option<u64>,
    /// Moves on at every change ([`SessionLengthProvider::forget`]).
    generation: u64,
    last_failed_at_ms: Option<i64>,
    in_flight: Option<Load>,
    /// Reads started, which names each.
    reads: u64,
}

impl Held {
    /// Whether the lengths held were read after the last change.
    fn is_current(&self) -> bool {
        self.loaded_generation == Some(self.generation)
    }

    fn is_fresh(&self, now_ms: i64) -> bool {
        now_ms - self.loaded_at_ms < SESSION_LENGTHS_CACHE_TTL_MS
    }

    fn is_in_failure_backoff(&self, now_ms: i64) -> bool {
        self.last_failed_at_ms
            .is_some_and(|failed_at| now_ms - failed_at < SESSION_LENGTHS_RETRY_AFTER_FAILURE_MS)
    }
}

struct Inner {
    loader: Arc<dyn SessionLengthsLoader>,
    clock: Arc<dyn AuthClock>,
    held: Mutex<Held>,
}

impl Inner {
    /// A read made after the last change: the one already on its way when it was started after
    /// it, or a new one (`loadCurrent`). The read runs on its own, so what it reads is held even
    /// when nobody waits for it any more. `held` is locked across the choice, as Node's is one
    /// turn of its event loop.
    fn read_current(self: &Arc<Self>, held: &mut Held) -> watch::Receiver<Option<Loaded>> {
        // A read whose task stopped before it landed (its runtime shut down) is not on its way.
        if let Some(load) = held
            .in_flight
            .as_ref()
            .filter(|load| load.generation == held.generation && load.landed.has_changed().is_ok())
        {
            return load.landed.clone();
        }
        held.reads += 1;
        let (id, generation) = (held.reads, held.generation);
        let (land, landed) = watch::channel(None);
        held.in_flight = Some(Load {
            id,
            generation,
            landed: landed.clone(),
        });
        let inner = Arc::clone(self);
        ou_runtime::requests::spawn(async move {
            let read = inner.loader.load_lengths().await;
            let loaded = inner.land(id, generation, read);
            land.send_replace(Some(loaded));
        });
        landed
    }

    /// What a read lands as: the lengths, held unless they were read before a change whose read
    /// is held already; or, when it failed, when, so the next is tried only after a pause.
    fn land(&self, id: u64, generation: u64, read: Result<SessionLengths, String>) -> Loaded {
        let now_ms = self.clock.now_ms();
        let mut held = self.held.lock();
        let loaded = match read {
            Ok(lengths) => {
                // Never keep a read older than the lengths held.
                if held
                    .loaded_generation
                    .is_none_or(|loaded| generation >= loaded)
                {
                    held.lengths = Some(lengths);
                    held.loaded_generation = Some(generation);
                    held.loaded_at_ms = now_ms;
                }
                held.last_failed_at_ms = None;
                Some(lengths)
            }
            Err(error) => {
                held.last_failed_at_ms = Some(now_ms);
                if held.lengths.is_some() {
                    tracing::warn!(%error, "OneUptime Enterprise Edition: could not read the session lengths; keeping the lengths read earlier.");
                } else {
                    tracing::warn!(%error, "OneUptime Enterprise Edition: could not read the session lengths; sessions cannot be checked against them until they can be read.");
                }
                None
            }
        };
        if held.in_flight.as_ref().is_some_and(|load| load.id == id) {
            held.in_flight = None;
        }
        loaded
    }

    /// What the read gives the ask waiting on it.
    async fn wait(mut landed: watch::Receiver<Option<Loaded>>) -> Loaded {
        match landed.wait_for(Option::is_some).await {
            Ok(loaded) => loaded.flatten(),
            // The read stopped before it landed (its runtime is shutting down): as one that
            // failed.
            Err(_) => None,
        }
    }
}

/// The session lengths this process holds (`SessionLengthProvider`):
///
/// - read at boot ([`SessionLengthArea`]), and read again once they are older than
///   [`SESSION_LENGTHS_CACHE_TTL_MS`]: the ask is answered from what is held while the new
///   read is on its way;
/// - a change, made on this server or announced from another one, forgets them
///   ([`Self::forget`]): the next ask waits for a read made after the change, so a shorter
///   length applies to the very next request, and a read that was on its way when the change
///   came is never kept in place of it;
/// - asks made together share one read;
/// - a read that fails keeps what was read before, and is tried again after
///   [`SESSION_LENGTHS_RETRY_AFTER_FAILURE_MS`], so a database blip never changes how long
///   anyone's sign-in lasts. With nothing read yet at all, the ask fails: a session check that
///   cannot know the lengths refuses, rather than let a session last longer than it may.
#[derive(Clone)]
pub struct SessionLengthProvider {
    inner: Arc<Inner>,
}

impl fmt::Debug for SessionLengthProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionLengthProvider { .. }")
    }
}

impl SessionLengthProvider {
    /// The lengths `loader` reads, held by the system's clock.
    pub fn new(loader: Arc<dyn SessionLengthsLoader>) -> Self {
        Self::with_clock(loader, Arc::new(SystemClock))
    }

    /// The lengths `loader` reads, held by `clock`.
    pub fn with_clock(loader: Arc<dyn SessionLengthsLoader>, clock: Arc<dyn AuthClock>) -> Self {
        Self {
            inner: Arc::new(Inner {
                loader,
                clock,
                held: Mutex::new(Held::default()),
            }),
        }
    }

    /// The lengths (`getLengths`), as the provider describes. Fails only while nothing has been
    /// read, and the read made for this ask failed too.
    pub async fn lengths(&self) -> Result<SessionLengths, AuthError> {
        let (lengths, waiting) = {
            let now_ms = self.inner.clock.now_ms();
            let mut held = self.inner.held.lock();
            let lengths = held.lengths;
            let is_in_backoff = held.is_in_failure_backoff(now_ms);
            if let Some(current) = lengths.filter(|_| held.is_current()) {
                if !held.is_fresh(now_ms) && !is_in_backoff {
                    // Read again in the background; this ask is answered now.
                    self.inner.read_current(&mut held);
                }
                return Ok(current);
            }
            // Never read, or read before the last change: wait for a new read.
            let waiting = (!is_in_backoff).then(|| self.inner.read_current(&mut held));
            (lengths, waiting)
        };
        if let Some(landed) = waiting {
            if let Some(loaded) = Inner::wait(landed).await {
                return Ok(loaded);
            }
        }
        lengths.ok_or_else(|| AuthError::Internal(SESSION_LENGTHS_UNREAD_MESSAGE.to_string()))
    }

    /// The lengths have just changed (`forget`): the next ask waits for a read made after now.
    pub fn forget(&self) {
        let mut held = self.inner.held.lock();
        held.generation += 1;
        // A change was just written: the database answers, so read at once.
        held.last_failed_at_ms = None;
    }

    /// Reads the lengths now (`refresh`, at boot): what was read, or `None` when the read
    /// failed, which is logged and tried again at the next ask.
    pub async fn refresh(&self) -> Option<SessionLengths> {
        let landed = self.inner.read_current(&mut self.inner.held.lock());
        Inner::wait(landed).await
    }
}

#[async_trait]
impl SessionLengthSource for SessionLengthProvider {
    /// `getUserSessionLengths`, as core takes them (`EnterpriseEdition.getUserSessionLengths`):
    /// `None` when none are set.
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        Ok(self.lengths().await?.limits())
    }

    /// `forgetUserSessionLengths`.
    fn forget_user_session_lengths(&self) {
        self.forget();
    }
}

/// The `SessionLength` area (`SessionLengthArea`): reads the lengths at boot, so the first
/// request after it is checked against them.
#[derive(Debug, Clone)]
pub struct SessionLengthArea {
    provider: SessionLengthProvider,
}

impl SessionLengthArea {
    /// The area holding `provider`'s lengths.
    pub fn new(provider: SessionLengthProvider) -> Self {
        Self { provider }
    }
}

#[async_trait]
impl EnterpriseAreaHook for SessionLengthArea {
    fn name(&self) -> &'static str {
        "SessionLength"
    }

    /// Never fails: a read that does is tried again at the next ask.
    async fn init(&self) -> Result<(), String> {
        self.provider.refresh().await;
        Ok(())
    }
}
