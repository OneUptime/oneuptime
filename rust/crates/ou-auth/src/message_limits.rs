//! The messages the identity routes send to an address their caller names,
//! counted as Node's `PublicMessageRateLimit` counts them.
//!
//! A sign-up, a sign-in to an address not verified yet, a password reset, a
//! sign-in link, the SSO sign-in links of an address's organizations, and a
//! status page's, dashboard's or form's private user's reset or link each
//! email an address the request names, and anyone can ask for them without
//! signing in. So each route asks here right before it sends, and is refused
//! (`429`, saying when to come back) when either of two counts has had
//! enough:
//!
//! - the client's: its address (and, for an IPv6 client, its /64, with room
//!   for ten addresses) may cause so many messages of each kind in a quarter
//!   of an hour;
//! - the address's: each mailbox may be sent so many messages of each kind
//!   in an hour, from every client together - counted however the mailbox is
//!   spelt (case, a `+tag`, Gmail's dots), and kept under a hash, never the
//!   address itself.
//!
//! An address's count is spent only by a request its client's count lets
//! through, so a client already refused cannot keep a mailbox's allowance
//! used up; a sign-up that ends with nothing sent gives the address its
//! count back ([`MessageLimits::give_back`]).
//!
//! The counts are kept where the server keeps its other rate limits - for a
//! deployment, Valkey, under the keys Node keeps them under in Redis - and
//! while they cannot be kept, a message is let through uncounted, with a
//! warning a minute: refusing every sign-up and password reset for as long
//! as the store is away would cost real people more than the emails that go
//! out uncounted meanwhile. (Node refuses a text message then; the identity
//! routes send none.)

use crate::account_links::js_trim;
use crate::AuthError;
use axum::http::HeaderMap;
use ou_config::EnvSource;
use ou_db_pg::DbError;
use ou_security::subscriber_messages::mailbox_of;
use ou_security::{
    count_client_request, sanitize_key_segment, seconds_until_window_end, window_index_for,
    ClientCounterSpec, ClientIpResolver, CounterRefusal, FixedCounterSpec, InMemoryRateLimitStore,
    RateLimitStore, RateLimitStoreError, RATE_LIMIT_TTL_MULTIPLIER,
};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The namespace of every count here (`KEY_PREFIX`).
const KEY_PREFIX: &str = "pubmsg:rl:";
/// What a request naming anything but one mailbox is refused with
/// (`PUBLIC_MESSAGE_ONE_EMAIL_ADDRESS_MESSAGE`).
pub const ONE_EMAIL_ADDRESS_MESSAGE: &str = "Please enter one email address.";
/// How often a kind's lost count is logged (`COUNTER_UNAVAILABLE_LOG_INTERVAL_MS`).
const UNAVAILABLE_LOG_INTERVAL: Duration = Duration::from_secs(60);
/// `Number.MAX_SAFE_INTEGER`: the largest setting Node reads.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// What a message is (`PublicMessageKind`): the ones the identity routes send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageKind {
    /// A status page's private user's password reset.
    StatusPagePasswordReset,
    /// A status page's private user's sign-in link.
    StatusPageMagicLink,
    /// A dashboard's or a form's private user's password reset.
    PrivateUserPasswordReset,
    /// An account's password reset (or the link to set its first password).
    PasswordReset,
    /// An account's sign-in link.
    MagicLink,
    /// The SSO sign-in links of an address's organizations.
    SsoSignInLinks,
    /// What a sign-up sends - a welcome, "you already have an account", or
    /// an invitation's link - and the verification link a sign-in to an
    /// address not verified yet sends.
    SignUpEmail,
    /// A form's follow-up inviting another person to follow a request.
    FormFollowUpInvite,
    /// A fresh access link emailed for the Enterprise license page.
    EnterpriseLicensePageLink,
}

impl MessageKind {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 9] = [
        Self::StatusPagePasswordReset,
        Self::StatusPageMagicLink,
        Self::PrivateUserPasswordReset,
        Self::PasswordReset,
        Self::MagicLink,
        Self::SsoSignInLinks,
        Self::SignUpEmail,
        Self::FormFollowUpInvite,
        Self::EnterpriseLicensePageLink,
    ];

    /// Its name in the keys and the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StatusPagePasswordReset => "status-page-password-reset",
            Self::StatusPageMagicLink => "status-page-magic-link",
            Self::PrivateUserPasswordReset => "private-user-password-reset",
            Self::PasswordReset => "password-reset",
            Self::MagicLink => "magic-link",
            Self::SsoSignInLinks => "sso-sign-in-links",
            Self::SignUpEmail => "sign-up-email",
            Self::FormFollowUpInvite => "form-follow-up-invite",
            Self::EnterpriseLicensePageLink => "enterprise-license-page-link",
        }
    }

    /// The name of its settings, `PUBLIC_MESSAGE_RATE_LIMIT_<name>_PER_IP`
    /// and `_PER_CONTACT`, and their defaults: per client, per address.
    fn settings(self) -> (&'static str, u64, u64) {
        match self {
            Self::StatusPagePasswordReset => ("STATUS_PAGE_PASSWORD_RESETS", 30, 5),
            Self::StatusPageMagicLink => ("STATUS_PAGE_MAGIC_LINKS", 30, 10),
            Self::PrivateUserPasswordReset => ("PRIVATE_USER_PASSWORD_RESETS", 30, 5),
            Self::PasswordReset => ("PASSWORD_RESETS", 30, 5),
            Self::MagicLink => ("MAGIC_LINKS", 30, 10),
            Self::SsoSignInLinks => ("SSO_SIGN_IN_LINKS", 30, 5),
            Self::SignUpEmail => ("SIGN_UP_EMAILS", 60, 5),
            Self::FormFollowUpInvite => ("FORM_FOLLOW_UP_INVITES", 60, 10),
            Self::EnterpriseLicensePageLink => ("ENTERPRISE_LICENSE_PAGE_LINKS", 20, 5),
        }
    }

    /// What a client refused by its own count is told (`CLIENT_REFUSALS`).
    pub fn client_refusal(self) -> &'static str {
        match self {
            Self::StatusPagePasswordReset | Self::PrivateUserPasswordReset | Self::PasswordReset => {
                "Too many password resets asked for from your network. Please wait a few minutes and try again."
            }
            Self::StatusPageMagicLink | Self::MagicLink | Self::SsoSignInLinks => {
                "Too many sign-in links asked for from your network. Please wait a few minutes and try again."
            }
            Self::SignUpEmail => {
                "Too many sign-ups from your network. Please wait a few minutes and try again."
            }
            Self::FormFollowUpInvite => {
                "Too many people added from your network. Please wait a few minutes and try again."
            }
            Self::EnterpriseLicensePageLink => {
                "Too many license page links asked for from your network. Please wait a few minutes and try again."
            }
        }
    }

    /// What a client refused by an address's count is told
    /// (`CONTACT_REFUSALS`): the same whether or not the address has an
    /// account.
    pub fn address_refusal(self) -> &'static str {
        match self {
            Self::StatusPagePasswordReset | Self::PrivateUserPasswordReset | Self::PasswordReset => {
                "Too many password resets asked for this email address in the last hour. Please use the link in the latest email, or try again later."
            }
            Self::StatusPageMagicLink | Self::MagicLink => {
                "Too many sign-in links asked for this email address in the last hour. Please use the link in the latest email, or try again later."
            }
            Self::SsoSignInLinks => {
                "Too many sign-in links asked for this email address in the last hour. Please use the links in the latest email, or try again later."
            }
            Self::SignUpEmail => {
                "Too many sign-up emails asked for this email address in the last hour. Please use the link in the latest one, or try again later."
            }
            Self::FormFollowUpInvite => {
                "Too many requests added this email address in the last hour. Please try again later."
            }
            Self::EnterpriseLicensePageLink => {
                "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later."
            }
        }
    }
}

/// How much of each kind may be sent (`PublicMessageRateLimitConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageLimitConfig {
    /// The window of the clients' counts, in seconds.
    pub client_window_seconds: u64,
    /// The window of the addresses' counts, in seconds.
    pub address_window_seconds: u64,
    /// Each kind's limits: messages per client window, per address window.
    /// A kind left out has Node's defaults.
    pub limits: HashMap<MessageKind, (u64, u64)>,
    /// The invitations one project may send one address per address window
    /// (`INVITATIONS_PER_CONTACT_IN_PROJECT`, #10179).
    pub invitations_per_address_in_project: u64,
    /// The invitations every project together may send one address per address window: the
    /// cap no person is sent more than (`INVITATIONS_PER_CONTACT`).
    pub invitations_per_address: u64,
}

/// What an invitation refused by the cap on every project's invitations to an address together
/// is answered with (`INVITATION_NOT_NOW_MESSAGE`, #10179): that it cannot be sent now - 503,
/// in words that name no other project's invitations.
pub const INVITATION_NOT_NOW_MESSAGE: &str =
    "This invitation cannot be sent right now. Please try again later.";

/// A refusal of the counts, or of the store, as a write that sends an invitation answers it: with
/// the seconds after which it can be sent, where the refusal has them.
pub fn write_refusal(error: AuthError) -> DbError {
    match error {
        AuthError::Thrown {
            error,
            retry_after_seconds,
        } => match (*error, retry_after_seconds) {
            (AuthError::TooManyRequests(message), Some(retry_after_secs)) => {
                DbError::TooManyRequestsWithRetryAfter {
                    message,
                    retry_after_secs,
                }
            }
            (error, _) => write_refusal(error),
        },
        AuthError::TooManyRequests(message) => DbError::TooManyRequests(message),
        AuthError::ServiceUnavailable(message) => DbError::ServiceUnavailable(message),
        AuthError::QueryTimeout(message) => DbError::QueryTimeout(message),
        AuthError::Internal(message) => DbError::Database(message),
        other => DbError::BadData(other.to_string()),
    }
}

/// What a project that sent an address enough invitations this hour is told
/// (`TEAM_CONTACT_REFUSALS[Invitation]`).
pub fn invitation_refusal(email: &str) -> String {
    format!("Too many invitations were sent to {email} in the last hour. Please try again later.")
}

impl Default for MessageLimitConfig {
    /// Node's defaults.
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl MessageLimitConfig {
    /// The limits `env` sets (`PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS`,
    /// `_PER_CONTACT_WINDOW_SECONDS`, and each kind's `_PER_IP` and
    /// `_PER_CONTACT`), each a whole number of at least 1, or Node's default.
    pub fn from_env(env: &EnvSource) -> Self {
        let read = |name: &str, default| {
            parse_int_env_var(env, &format!("PUBLIC_MESSAGE_RATE_LIMIT_{name}"), default)
        };
        let limits = MessageKind::ALL
            .into_iter()
            .map(|kind| {
                let (name, per_client, per_address) = kind.settings();
                let per_client = read(&format!("{name}_PER_IP"), per_client);
                let per_address = read(&format!("{name}_PER_CONTACT"), per_address);
                (kind, (per_client, per_address))
            })
            .collect();
        Self {
            client_window_seconds: read("WINDOW_SECONDS", 15 * 60),
            address_window_seconds: read("PER_CONTACT_WINDOW_SECONDS", 60 * 60),
            limits,
            invitations_per_address_in_project: read("INVITATIONS_PER_CONTACT_IN_PROJECT", 10),
            invitations_per_address: read("INVITATIONS_PER_CONTACT", 50),
        }
    }

    /// `kind`'s limits: per client, per address.
    fn limits_of(&self, kind: MessageKind) -> (u64, u64) {
        let (_, per_client, per_address) = kind.settings();
        let limits = self.limits.get(&kind).copied();
        limits.unwrap_or((per_client, per_address))
    }
}

/// `parseIntEnvVar(name, default)`: plain decimal digits, with an optional
/// `-` and JavaScript's spaces around them, for a whole number from 1 to
/// `Number.MAX_SAFE_INTEGER`. Anything else keeps `default`, with Node's
/// warning.
fn parse_int_env_var(env: &EnvSource, name: &str, default: u64) -> u64 {
    let Some(raw) = env.get(name).filter(|raw| !js_trim(raw).is_empty()) else {
        return default;
    };
    let trimmed = js_trim(raw);
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let reason = if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        "expected an integer >= 1"
    } else {
        let value = trimmed.parse::<i64>().ok();
        match value.filter(|value| value.unsigned_abs() <= MAX_SAFE_INTEGER) {
            None => "integer is out of safe range",
            Some(value) if value < 1 => "must be at least 1",
            Some(value) => return value.unsigned_abs(),
        }
    };
    let warning = format!(
        "Invalid environment variable {name}=\"{raw}\" ({reason}). Falling back to default {default}."
    );
    tracing::warn!("{warning}");
    default
}

/// The mailbox `email` names, as an address's count knows it ([`mailbox_of`]). Refused, as
/// Node's route throws the refusal, unless it is one mailbox: a list, a name and an address, a
/// quoted local part or a domain literal is sent to the addresses inside it, not counted as
/// one.
pub fn mailbox(email: &str) -> Result<String, AuthError> {
    mailbox_of(email).ok_or_else(|| {
        let refusal = AuthError::BadData(ONE_EMAIL_ADDRESS_MESSAGE.to_string());
        AuthError::thrown(refusal, None)
    })
}

/// The key an address is counted under: a hash of its channel and mailbox,
/// so no address is written to the store (`getContactKey`).
fn address_key(mailbox: &str) -> String {
    let digest = Sha256::digest(format!("email:{mailbox}").as_bytes());
    hex::encode(digest)[..32].to_string()
}

/// What a request let through carries on with: the address's count, which a
/// sign-up that ends with nothing sent gives back
/// ([`MessageLimits::give_back`], `PublicMessageSendPermit`).
#[derive(Debug)]
pub struct MessagePermit {
    kind: MessageKind,
    /// The key the address was counted under, unless it went uncounted.
    address_count: Option<String>,
}

/// An invitation counted for its project and its address (`PublicMessageSendPermit` of
/// `assertTeamMaySend`): the counts an invitation that ends with nothing sent gives back
/// ([`MessageLimits::give_back_invitation`]).
#[derive(Debug, Default)]
pub struct InvitationPermit {
    /// The keys it was counted under, none when it went uncounted.
    counted: Vec<String>,
}

/// Which of an invitation's counts refused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InvitationScope {
    /// The project's invitations to the address.
    Project,
    /// Every project's invitations to the address together.
    Cap,
}

ou_security::rate_limit_scope_names!(InvitationScope { Project => "project", Cap => "cap" });

/// Which count refused a message (`PublicMessageRateLimitScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The client's messages of this kind.
    Client,
    /// The messages of this kind to the address, from every client.
    Address,
}

// Node's `PublicMessageRateLimitScope`: the client's, and the contact's.
ou_security::rate_limit_scope_names!(Scope { Client => "client", Address => "contact" });

/// What the identity routes' messages are counted by, and how a request's
/// client is told apart (`TRUSTED_PROXY_HOPS`).
#[derive(Debug)]
pub struct MessageLimits {
    store: Arc<dyn RateLimitStore>,
    config: MessageLimitConfig,
    client_ip: ClientIpResolver,
    unavailable_logged_at: Mutex<HashMap<MessageKind, Instant>>,
}

impl Default for MessageLimits {
    /// Node's limits and client, counted in this process. Node counts in
    /// Redis, so every server shares one count: a deployment gives
    /// [`MessageLimits::new`] a shared store (`ou_security::CacheRateLimitStore`).
    fn default() -> Self {
        let env = EnvSource::new();
        Self::new(
            Arc::new(InMemoryRateLimitStore::new()),
            MessageLimitConfig::from_env(&env),
            ClientIpResolver::from_env(&env),
        )
    }
}

impl MessageLimits {
    /// Messages counted in `store`, to the limits `config` sets, each counted
    /// for the client `client_ip` tells.
    pub fn new(
        store: Arc<dyn RateLimitStore>,
        config: MessageLimitConfig,
        client_ip: ClientIpResolver,
    ) -> Self {
        Self {
            store,
            config,
            client_ip,
            unavailable_logged_at: Mutex::new(HashMap::new()),
        }
    }

    /// Who a request's messages are counted for (`resolveClientIp`): its
    /// address as the trusted proxies tell it, or `unknown`, shared by every
    /// client that cannot be told apart.
    pub fn client_of(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> String {
        let client = self.client_ip.resolve(headers, peer);
        client.map_or_else(
            || "unknown".to_string(),
            |ip| sanitize_key_segment(&ip, false),
        )
    }

    /// For a route about to send a message of `kind` to `email` for `client`
    /// ([`MessageLimits::client_of`]): counts it, and hands back the permit
    /// when it may go on (`assertMaySend`). Refused, as Node's route throws
    /// the refusal, when a count has had enough (`429`, with `Retry-After`
    /// the seconds until that count's window ends), and when `email` is not
    /// one mailbox (`400`).
    pub async fn assert_may_send(
        &self,
        client: &str,
        kind: MessageKind,
        email: &str,
    ) -> Result<MessagePermit, AuthError> {
        let mailbox = mailbox(email)?;
        let now_ms = self.store.now_ms();
        let name = kind.as_str();
        match self.count(client, kind, &mailbox, now_ms).await {
            Ok(Ok(address_count)) => Ok(MessagePermit {
                kind,
                address_count: Some(address_count),
            }),
            Ok(Err(refusal)) => {
                let (message, window) = match refusal.scope {
                    Scope::Client => (kind.client_refusal(), self.config.client_window_seconds),
                    Scope::Address => (kind.address_refusal(), self.config.address_window_seconds),
                };
                // Once a window: the caller keeps knocking, and a line a
                // request would bury the rest of the log.
                if refusal.is_first_refusal_in_window {
                    let limit = describe_limit(&refusal);
                    let warning =
                        format!("PublicMessageRateLimit: refused {name} from {client} ({limit})");
                    tracing::warn!("{warning}");
                }
                let retry_after_seconds = seconds_until_window_end(now_ms, window);
                let refusal = AuthError::TooManyRequests(message.to_string());
                Err(AuthError::thrown(refusal, Some(retry_after_seconds)))
            }
            Err(error) => {
                if self.is_unavailable_unlogged(kind) {
                    tracing::warn!(%error, "PublicMessageRateLimit: counter failed for {name} from {client}");
                }
                Ok(MessagePermit {
                    kind,
                    address_count: None,
                })
            }
        }
    }

    /// Counts a message of `kind` to `mailbox` for `client`: the client's
    /// count, then - only once that lets it through - the address's. The key
    /// the address was counted under, or the refusal.
    async fn count(
        &self,
        client: &str,
        kind: MessageKind,
        mailbox: &str,
        now_ms: u64,
    ) -> Result<Result<String, CounterRefusal<Scope>>, RateLimitStoreError> {
        let store = &*self.store;
        let (per_client, per_address) = self.config.limits_of(kind);
        let (client_window, address_window) = (
            self.config.client_window_seconds,
            self.config.address_window_seconds,
        );
        let name = kind.as_str();
        let client_count = ClientCounterSpec {
            scope: Scope::Client,
            limit: per_client,
            ipv6_network_limit: None,
            key_prefix: format!("{KEY_PREFIX}{name}:c:"),
            window_index: window_index_for(now_ms, client_window),
        };
        let ttl = client_window * RATE_LIMIT_TTL_MULTIPLIER;
        if let Some(refusal) =
            count_client_request(store, client, ttl, &[], &[client_count]).await?
        {
            return Ok(Err(refusal));
        }
        let window = window_index_for(now_ms, address_window);
        let address_count = FixedCounterSpec {
            scope: Scope::Address,
            key: format!("{KEY_PREFIX}{name}:k:{}:{window}", address_key(mailbox)),
            limit: per_address,
        };
        let ttl = address_window * RATE_LIMIT_TTL_MULTIPLIER;
        let counts = std::slice::from_ref(&address_count);
        let refusal = count_client_request(store, client, ttl, counts, &[]).await?;
        Ok(refusal.map_or(Ok(address_count.key), Err))
    }

    /// For a team about to invite `email` from `project_id` - to the project, or to one of its
    /// private status pages, dashboards or forms (`assertTeamMaySend`, `TeamMessageKind
    /// .Invitation`, #10179): counts it on the project's count of the address and on the count of
    /// every project's invitations to it together, and hands back the permit. Refused past the
    /// project's limit (`429`, with `Retry-After` the seconds until the window ends), and past
    /// the cap only as "not now" (`503`), in words that name nobody else's invitations; either
    /// way the other count is given back, as nothing went. The team itself is never counted,
    /// so adding many people at once goes on. A count that cannot be kept lets the invitation
    /// through uncounted.
    pub async fn assert_project_may_invite(
        &self,
        project_id: &str,
        email: &str,
    ) -> Result<InvitationPermit, AuthError> {
        let mailbox = mailbox(email)?;
        let now_ms = self.store.now_ms();
        let window_seconds = self.config.address_window_seconds;
        let window = window_index_for(now_ms, window_seconds);
        let address = address_key(&mailbox);
        let project = sanitize_key_segment(&project_id.trim().to_ascii_lowercase(), false);
        let counts = [
            FixedCounterSpec {
                scope: InvitationScope::Project,
                key: format!("{KEY_PREFIX}invitation:p:{project}:k:{address}:{window}"),
                limit: self.config.invitations_per_address_in_project,
            },
            FixedCounterSpec {
                scope: InvitationScope::Cap,
                key: format!("{KEY_PREFIX}invitation:k:{address}:{window}"),
                limit: self.config.invitations_per_address,
            },
        ];
        let ttl = window_seconds * RATE_LIMIT_TTL_MULTIPLIER;
        let refusal = match count_client_request(&*self.store, "team", ttl, &counts, &[]).await {
            Ok(refusal) => refusal,
            Err(error) => {
                tracing::warn!(%error, "PublicMessageRateLimit: counter failed for invitation");
                return Ok(InvitationPermit::default());
            }
        };
        let Some(refusal) = refusal else {
            return Ok(InvitationPermit {
                counted: counts.into_iter().map(|count| count.key).collect(),
            });
        };
        // Nothing is sent: every other count gets its count back.
        for count in counts.iter().filter(|count| count.scope != refusal.scope) {
            if let Err(error) = self.store.decrement_by(&count.key, 1, ttl).await {
                tracing::warn!(%error, "PublicMessageRateLimit: could not give invitation counts back");
            }
        }
        if refusal.is_first_refusal_in_window {
            tracing::warn!("PublicMessageRateLimit: refused invitation from project {project}");
        }
        let error = match refusal.scope {
            InvitationScope::Project => AuthError::thrown(
                AuthError::TooManyRequests(invitation_refusal(email.trim())),
                Some(seconds_until_window_end(now_ms, window_seconds)),
            ),
            InvitationScope::Cap => AuthError::thrown(
                AuthError::ServiceUnavailable(INVITATION_NOT_NOW_MESSAGE.to_string()),
                None,
            ),
        };
        Err(error)
    }

    /// Gives an invitation's counts back: the create it was counted for ended with nothing
    /// sent. A failure is logged and goes no further.
    pub async fn give_back_invitation(&self, permit: InvitationPermit) {
        let ttl = self.config.address_window_seconds * RATE_LIMIT_TTL_MULTIPLIER;
        for key in permit.counted {
            if let Err(error) = self.store.decrement_by(&key, 1, ttl).await {
                tracing::warn!(%error, "PublicMessageRateLimit: could not give invitation counts back");
            }
        }
    }

    /// Gives the address its count back, for a request that ended with
    /// nothing sent. A failure is logged and goes no further: it leaves the
    /// address counted for a message it was not sent, until the window ends.
    pub async fn give_back(&self, permit: MessagePermit) {
        let Some(key) = permit.address_count else {
            return;
        };
        let ttl = self.config.address_window_seconds * RATE_LIMIT_TTL_MULTIPLIER;
        if let Err(error) = self.store.decrement_by(&key, 1, ttl).await {
            if self.is_unavailable_unlogged(permit.kind) {
                let name = permit.kind.as_str();
                tracing::warn!(%error, "PublicMessageRateLimit: could not give {name} counts back");
            }
        }
    }

    /// Whether `kind`'s lost count has gone unlogged for a minute; if so, it
    /// counts as logged from now.
    fn is_unavailable_unlogged(&self, kind: MessageKind) -> bool {
        let now = Instant::now();
        let mut logged_at = self.unavailable_logged_at.lock();
        let is_recent = logged_at
            .get(&kind)
            .is_some_and(|at| now.duration_since(*at) < UNAVAILABLE_LOG_INTERVAL);
        if !is_recent {
            logged_at.insert(kind, now);
        }
        !is_recent
    }
}

/// Which count refused a message, in Node's words (`describeLimit`, then
/// the address's channel).
fn describe_limit(refusal: &CounterRefusal<Scope>) -> String {
    let (scope, channel) = match refusal.scope {
        Scope::Client => ("client", ""),
        Scope::Address => ("contact", ", email"),
    };
    match &refusal.ipv6_network_64 {
        Some(network) => format!("{scope} limit of {network}{channel}"),
        None => format!("{scope} limit{channel}"),
    }
}
