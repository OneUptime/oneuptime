//! The messages a status page's public routes send to a contact their caller names, counted as
//! Node's `PublicMessageRateLimit` counts them.
//!
//! A sign-up sends its contact a confirmation or a welcome, and asking for a subscription's
//! manage link sends that subscription a link. Neither route asks who is calling, so each
//! message is counted right before it is sent, and refused when one of these has had enough:
//!
//! - the client's messages of that kind, in a quarter of an hour;
//! - the client's text messages of every kind together, in a quarter of an hour: the project
//!   pays for each;
//! - the contact's messages of that kind, in an hour, from every client together - counted
//!   however the contact is written, and kept under a hash of it.
//!
//! A contact's count is spent only by a request its client's counts let through, and a request
//! that ends with nothing sent gives it back ([`SubscriberMessageLimits::give_back`]). While
//! the counts cannot be kept, a text message is refused and everything else goes out
//! uncounted: refusing every sign-up for as long as the store is away would cost real people
//! more than the emails that go out uncounted meanwhile.

use crate::node_env::parse_int;
use crate::node_text::js_trim;
use crate::rate_limit::{
    count_client_request, sanitize_key_segment, seconds_until_window_end, window_index_for,
    ClientCounterSpec, CounterRefusal, FixedCounterSpec, RateLimitStore, RateLimitStoreError,
    RATE_LIMIT_TTL_MULTIPLIER,
};
use ou_config::EnvSource;
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

/// The namespace of every count here (`KEY_PREFIX`): the sign-in messages' too.
const KEY_PREFIX: &str = "pubmsg:rl:";
/// The longest address there is (RFC 5321): nothing longer is one mailbox.
const MAX_EMAIL_ADDRESS_LENGTH: usize = 254;
/// Providers whose mailboxes ignore the dots of the local part.
const DOTS_IGNORED_DOMAINS: [&str; 2] = ["gmail.com", "googlemail.com"];
/// How often a lost count is logged (`COUNTER_UNAVAILABLE_LOG_INTERVAL_MS`).
const UNAVAILABLE_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// The mailbox `email` names, as its counts know it (`PublicMessageRateLimit.forEmail`): in
/// lower case, without a `+tag` (most providers deliver `name+anything@` to `name@`), and for
/// Gmail without the dots of the local part, which Gmail ignores. `None` unless it is one
/// mailbox: a list, a name and an address, a quoted local part or a domain literal is sent to
/// the addresses inside it, not counted as one.
pub fn mailbox_of(email: &str) -> Option<String> {
    let value = js_trim(email).to_lowercase();
    if value.len() > MAX_EMAIL_ADDRESS_LENGTH {
        return None;
    }
    let (local, domain) = one_mailbox(&value)?;
    let local = match local.split_once('+') {
        Some((name, _)) if !name.is_empty() => name,
        _ => local,
    };
    if DOTS_IGNORED_DOMAINS.contains(&domain) {
        return Some(format!("{}@gmail.com", local.replace('.', "")));
    }
    Some(format!("{local}@{domain}"))
}

/// The local part and the domain of `value`, in lower case, if it is one mailbox as
/// `ONE_MAILBOX` reads one: dot-separated words of `a-z0-9!#$%&'*+/=?^_\`{|}~-`, an `@`, and
/// two or more dot-separated labels of letters and digits with hyphens inside.
fn one_mailbox(value: &str) -> Option<(&str, &str)> {
    let is_word = |word: &str| {
        !word.is_empty()
            && word.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || b"!#$%&'*+/=?^_`{|}~-".contains(&b)
            })
    };
    let is_label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let (local, domain) = value.split_once('@')?;
    let is_one =
        local.split('.').all(is_word) && domain.contains('.') && domain.split('.').all(is_label);
    is_one.then_some((local, domain))
}

/// A phone number's line (`SubscriberContactKey.forPhone`): its digits, with a leading `00` -
/// how most of the world dials out of its country - read as the `+` it stands for, so
/// `+1 415 555 0100`, `14155550100` and `0014155550100` are one phone.
pub fn phone_line(number: &str) -> String {
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    match digits.strip_prefix("00") {
        Some(line) => line.to_string(),
        None => digits,
    }
}

/// The address a webhook is called at (`SubscriberContactKey.forUrl`): its scheme, host and
/// port as URL parsing writes them, its path and query with every spelling of one character
/// written one way, and without the credentials and the fragment, which do not change where it
/// is sent. Text that is no absolute URL is kept in lower case: nothing is ever sent to it.
pub fn webhook_address(url: &str) -> String {
    let value = js_trim(url);
    let Ok(parsed) = Url::parse(value) else {
        return value.to_lowercase();
    };
    let port = parsed.port().map(|port| format!(":{port}"));
    let query = parsed.query().filter(|query| !query.is_empty());
    format!(
        "{}://{}{}{}{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default(),
        port.unwrap_or_default(),
        one_percent_encoding(parsed.path()),
        query.map_or_else(String::new, |query| {
            format!("?{}", one_percent_encoding(query))
        }),
    )
}

/// `text` with each percent-encoded unreserved character written as itself, and the hex of
/// every other percent-encoded octet in upper case: the spellings RFC 3986 calls equivalent
/// read alike.
fn one_percent_encoding(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        let octet = after
            .get(..2)
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        let Some(octet) = octet else {
            out.push('%');
            rest = after;
            continue;
        };
        if octet.is_ascii_alphanumeric() || b"-._~".contains(&octet) {
            out.push(char::from(octet));
        } else {
            // Writing to a String does not fail.
            let _ = write!(out, "%{octet:02X}");
        }
        rest = after.get(2..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// What a message is (`PublicMessageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriberMessageKind {
    /// What a new subscription is sent.
    SignUp,
    /// A subscription's manage link.
    ManageLink,
}

impl SubscriberMessageKind {
    /// Its name in the keys and the log.
    fn as_str(self) -> &'static str {
        match self {
            Self::SignUp => "status-page-sign-up",
            Self::ManageLink => "status-page-manage-link",
        }
    }

    /// What a client refused by its own count is told (`CLIENT_REFUSALS`).
    fn client_refusal(self) -> &'static str {
        match self {
            Self::SignUp => {
                "Too many sign-ups from your network. Please wait a few minutes and try again."
            }
            Self::ManageLink => {
                "Too many links asked for from your network. Please wait a few minutes and try again."
            }
        }
    }

    /// What a client refused for its text messages is told (`CLIENT_TEXT_MESSAGE_REFUSALS`).
    fn client_text_message_refusal(self) -> &'static str {
        match self {
            Self::SignUp => {
                "Too many sign-ups by text message from your network. Please wait a few minutes and try again."
            }
            Self::ManageLink => {
                "Too many links asked for by text message from your network. Please wait a few minutes and try again."
            }
        }
    }

    /// What a client refused for a contact's count is told (`CONTACT_REFUSALS`): the same
    /// whether or not the contact is subscribed.
    fn contact_refusal(self, contact: &str) -> String {
        match self {
            Self::SignUp => {
                format!("Too many sign-ups for {contact} in the last hour. Please try again later.")
            }
            Self::ManageLink => format!(
                "Too many links asked for {contact} in the last hour. Please use the latest one, or try again later."
            ),
        }
    }

    /// What a text message is refused with while it cannot be counted
    /// (`TEXT_MESSAGE_UNAVAILABLE_REFUSALS`).
    fn text_message_not_now(self) -> &'static str {
        match self {
            Self::SignUp => {
                "Sign-ups by text message cannot be accepted right now. Please try again in a few minutes."
            }
            Self::ManageLink => {
                "Links cannot be sent by text message right now. Please try again in a few minutes."
            }
        }
    }
}

/// Where a message goes (`PublicMessageChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriberMessageChannel {
    /// An email address.
    Email,
    /// A phone.
    TextMessage,
    /// A Slack channel's incoming webhook, or a workspace's name.
    Slack,
    /// A Microsoft Teams channel's incoming webhook, or a workspace's name.
    MicrosoftTeams,
    /// A subscriber's webhook.
    Webhook,
}

impl SubscriberMessageChannel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::TextMessage => "text-message",
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft-teams",
            Self::Webhook => "webhook",
        }
    }

    /// How a refusal names a contact of it (`CONTACT_NAMES`).
    fn contact_name(self) -> &'static str {
        match self {
            Self::Email => "this email address",
            Self::TextMessage => "this phone number",
            Self::Slack => "this Slack channel",
            Self::MicrosoftTeams => "this Microsoft Teams channel",
            Self::Webhook => "this webhook",
        }
    }
}

/// One contact a message goes to: its channel, and the one form it is counted under however it
/// was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriberMessageContact {
    channel: SubscriberMessageChannel,
    canonical: String,
}

impl SubscriberMessageContact {
    /// An email address, if it is one mailbox ([`mailbox_of`]).
    pub fn email(address: &str) -> Option<Self> {
        let canonical = mailbox_of(address)?;
        Some(Self {
            channel: SubscriberMessageChannel::Email,
            canonical,
        })
    }

    /// A phone number ([`phone_line`]).
    pub fn phone(number: &str) -> Self {
        Self {
            channel: SubscriberMessageChannel::TextMessage,
            canonical: phone_line(number),
        }
    }

    /// A webhook of `channel` ([`webhook_address`]).
    pub fn webhook(channel: SubscriberMessageChannel, url: &str) -> Self {
        Self {
            channel,
            canonical: webhook_address(url),
        }
    }

    /// A Slack or Microsoft Teams workspace, by the name it has on the status page
    /// `status_page_id`: two pages' workspaces may have one name (`forWorkspace`).
    pub fn workspace(channel: SubscriberMessageChannel, status_page_id: &str, name: &str) -> Self {
        let page = status_page_id.to_lowercase();
        Self {
            channel,
            canonical: format!("{page}:{}", js_trim(name).to_lowercase()),
        }
    }

    /// The key it is counted under: a hash, so no address or number is written to the store
    /// (`getContactKey`).
    fn key(&self) -> String {
        let named = format!("{}:{}", self.channel.as_str(), self.canonical);
        let mut key = hex::encode(Sha256::digest(named.as_bytes()));
        key.truncate(32);
        key
    }
}

/// How many messages each may have (`PublicMessageRateLimitConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriberMessageLimitConfig {
    /// The window of the clients' counts, in seconds.
    pub client_window_seconds: u64,
    /// The window of the contacts' counts, in seconds.
    pub contact_window_seconds: u64,
    /// Text messages of every kind one client may cause in its window.
    pub text_messages_per_client: u64,
    /// Sign-ups: per client, per contact.
    pub sign_ups: (u64, u64),
    /// Manage links: per client, per contact.
    pub manage_links: (u64, u64),
}

impl Default for SubscriberMessageLimitConfig {
    /// Node's defaults.
    fn default() -> Self {
        Self::from_env(&EnvSource::new())
    }
}

impl SubscriberMessageLimitConfig {
    /// The limits `env` sets (`PUBLIC_MESSAGE_RATE_LIMIT_*`), each a whole number of at least
    /// 1, or Node's default.
    pub fn from_env(env: &EnvSource) -> Self {
        let read = |name: &str, default| {
            parse_int(env, &format!("PUBLIC_MESSAGE_RATE_LIMIT_{name}"), default)
        };
        Self {
            client_window_seconds: read("WINDOW_SECONDS", 15 * 60),
            contact_window_seconds: read("PER_CONTACT_WINDOW_SECONDS", 60 * 60),
            text_messages_per_client: read("TEXT_MESSAGES_PER_IP", 10),
            sign_ups: (
                read("STATUS_PAGE_SIGN_UPS_PER_IP", 60),
                read("STATUS_PAGE_SIGN_UPS_PER_CONTACT", 10),
            ),
            manage_links: (
                read("STATUS_PAGE_MANAGE_LINKS_PER_IP", 30),
                read("STATUS_PAGE_MANAGE_LINKS_PER_CONTACT", 5),
            ),
        }
    }

    /// `kind`'s limits: per client, per contact.
    fn limits_of(&self, kind: SubscriberMessageKind) -> (u64, u64) {
        match kind {
            SubscriberMessageKind::SignUp => self.sign_ups,
            SubscriberMessageKind::ManageLink => self.manage_links,
        }
    }
}

/// Why a message may not be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriberMessageRefusal {
    /// A count has had enough (`429`).
    TooMany {
        /// What the caller is told.
        message: String,
        /// The seconds until that count's window ends.
        retry_after_seconds: u64,
    },
    /// A text message that cannot be counted now (`503`).
    NotNow {
        /// What the caller is told.
        message: &'static str,
    },
}

/// What a request let through carries on with: the count its contact gets back when the request
/// ends with nothing sent.
#[derive(Debug)]
#[must_use = "a request that ends with nothing sent gives its contact's count back"]
pub struct SubscriberMessagePermit {
    /// The key the contact was counted under, unless it went uncounted.
    contact_count: Option<String>,
}

/// Which count refused a message (`PublicMessageRateLimitScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Client,
    ClientTextMessages,
    Contact,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::ClientTextMessages => "client-text-messages",
            Self::Contact => "contact",
        }
    }
}

/// What the status pages' messages are counted by.
#[derive(Debug, Clone)]
pub struct SubscriberMessageLimits {
    store: Arc<dyn RateLimitStore>,
    config: SubscriberMessageLimitConfig,
    unavailable_logged_at: Arc<Mutex<Option<Instant>>>,
}

impl SubscriberMessageLimits {
    /// Messages counted in `store`, to the limits `config` sets.
    pub fn new(store: Arc<dyn RateLimitStore>, config: SubscriberMessageLimitConfig) -> Self {
        Self {
            store,
            config,
            unavailable_logged_at: Arc::default(),
        }
    }

    /// For a route about to send a message of `kind` to `contact`, asked for from `client_ip`
    /// (`None` when it cannot be told: those callers share one count): counts it, and hands
    /// back the permit when it may go on (`assertMaySend`).
    pub async fn assert_may_send(
        &self,
        client_ip: Option<&str>,
        kind: SubscriberMessageKind,
        contact: &SubscriberMessageContact,
    ) -> Result<SubscriberMessagePermit, SubscriberMessageRefusal> {
        let client = client_ip
            .map(str::trim)
            .filter(|ip| !ip.is_empty())
            .map_or_else(
                || "unknown".to_string(),
                |ip| sanitize_key_segment(ip, false),
            );
        let now_ms = self.store.now_ms();
        let name = kind.as_str();
        match self.count(&client, kind, contact, now_ms).await {
            Ok(Ok(contact_count)) => Ok(SubscriberMessagePermit {
                contact_count: Some(contact_count),
            }),
            Ok(Err(refusal)) => {
                // Once a window: a caller that keeps asking would bury the rest of the log.
                if refusal.is_first_refusal_in_window {
                    let scope = refusal.scope.as_str();
                    let network = refusal.ipv6_network_64.as_deref();
                    tracing::warn!(
                        network,
                        "PublicMessageRateLimit: refused {name} from {client} ({scope})"
                    );
                }
                let (message, window) = match refusal.scope {
                    Scope::Client => (
                        kind.client_refusal().to_string(),
                        self.config.client_window_seconds,
                    ),
                    Scope::ClientTextMessages => (
                        kind.client_text_message_refusal().to_string(),
                        self.config.client_window_seconds,
                    ),
                    Scope::Contact => (
                        kind.contact_refusal(contact.channel.contact_name()),
                        self.config.contact_window_seconds,
                    ),
                };
                Err(SubscriberMessageRefusal::TooMany {
                    message,
                    retry_after_seconds: seconds_until_window_end(now_ms, window),
                })
            }
            Err(error) => {
                let is_text_message = contact.channel == SubscriberMessageChannel::TextMessage;
                if self.is_unavailable_unlogged() {
                    let outcome = if is_text_message { "refused" } else { "sent uncounted" };
                    tracing::warn!(%error, "PublicMessageRateLimit: counter failed for {name}, {outcome}");
                }
                if is_text_message {
                    return Err(SubscriberMessageRefusal::NotNow {
                        message: kind.text_message_not_now(),
                    });
                }
                Ok(SubscriberMessagePermit {
                    contact_count: None,
                })
            }
        }
    }

    /// Counts a message: the client's counts, then - only once those let it through - the
    /// contact's. The key the contact was counted under, or the refusal.
    async fn count(
        &self,
        client: &str,
        kind: SubscriberMessageKind,
        contact: &SubscriberMessageContact,
        now_ms: u64,
    ) -> Result<Result<String, CounterRefusal<Scope>>, RateLimitStoreError> {
        let store = &*self.store;
        let (per_client, per_contact) = self.config.limits_of(kind);
        let name = kind.as_str();
        let window_index = window_index_for(now_ms, self.config.client_window_seconds);
        let spec = |scope, limit, name: &str| ClientCounterSpec {
            scope,
            limit,
            ipv6_network_limit: None,
            key_prefix: format!("{KEY_PREFIX}{name}:c:"),
            window_index,
        };
        // The text messages first: when both counts are over, the tighter one is what the
        // caller is told about.
        let mut client_counts = Vec::new();
        if contact.channel == SubscriberMessageChannel::TextMessage {
            let limit = self.config.text_messages_per_client;
            client_counts.push(spec(Scope::ClientTextMessages, limit, "text"));
        }
        client_counts.push(spec(Scope::Client, per_client, name));
        let ttl = self
            .config
            .client_window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        let refusal = count_client_request(store, client, ttl, &[], &client_counts).await?;
        if let Some(refusal) = refusal {
            return Ok(Err(refusal));
        }
        let window_index = window_index_for(now_ms, self.config.contact_window_seconds);
        let contact_count = FixedCounterSpec {
            scope: Scope::Contact,
            key: format!("{KEY_PREFIX}{name}:k:{}:{window_index}", contact.key()),
            limit: per_contact,
        };
        let counts = std::slice::from_ref(&contact_count);
        let ttl = self.contact_ttl_seconds();
        let refusal = count_client_request(store, client, ttl, counts, &[]).await?;
        Ok(refusal.map_or(Ok(contact_count.key), Err))
    }

    /// Gives the contact its count back, for a request that ended with nothing sent. A failure
    /// is logged and goes no further.
    pub async fn give_back(&self, permit: SubscriberMessagePermit) {
        let Some(key) = permit.contact_count else {
            return;
        };
        let ttl = self.contact_ttl_seconds();
        if let Err(error) = self.store.decrement_by(&key, 1, ttl).await {
            if self.is_unavailable_unlogged() {
                tracing::warn!(%error, "PublicMessageRateLimit: could not give a count back");
            }
        }
    }

    fn contact_ttl_seconds(&self) -> u64 {
        self.config
            .contact_window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER)
    }

    /// Whether a lost count has gone unlogged for a minute; if so, it counts as logged now.
    fn is_unavailable_unlogged(&self) -> bool {
        let mut logged_at = self
            .unavailable_logged_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let is_recent = logged_at.is_some_and(|at| at.elapsed() < UNAVAILABLE_LOG_INTERVAL);
        if !is_recent {
            *logged_at = Some(Instant::now());
        }
        !is_recent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rate_limit::{DistinctRefusal, InMemoryRateLimitStore, ManualClock};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A store nothing can be counted in.
    #[derive(Debug)]
    struct Unreachable;

    #[async_trait::async_trait]
    impl RateLimitStore for Unreachable {
        fn now_ms(&self) -> u64 {
            0
        }
        async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("away".to_string()))
        }
        async fn increment_by(
            &self,
            _key: &str,
            _by: u64,
            _ttl: u64,
        ) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("away".to_string()))
        }
        async fn decrement_by(
            &self,
            _key: &str,
            _by: u64,
            _ttl: u64,
        ) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("away".to_string()))
        }
        async fn check_and_add_distinct(
            &self,
            _address_key: &str,
            _network_key: Option<&str>,
            _value: Option<&str>,
            _address_limit: u64,
            _network_limit: u64,
            _ttl: u64,
        ) -> Result<DistinctRefusal, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("away".to_string()))
        }
        async fn claim_once(
            &self,
            _key: &str,
            _value: &str,
            _ttl: u64,
        ) -> Result<bool, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("away".to_string()))
        }
    }

    #[test]
    fn a_contact_is_one_however_it_is_written() -> TestResult {
        let key = |contact: Option<SubscriberMessageContact>| contact.map(|contact| contact.key());
        let email = SubscriberMessageContact::email;
        let ada = key(email("ada@example.com"));
        assert!(ada.as_ref().is_some_and(|key| key.len() == 32));
        assert_eq!(key(email(" Ada+news@Example.com ")), ada);
        assert_ne!(key(email("a.da@example.com")), ada);
        assert_eq!(mailbox_of("A.D.A+x@googlemail.com").as_deref(), Some("ada@gmail.com"));
        for not_one in [
            "a@x.com,b@y.com",
            "Ada <ada@example.com>",
            "x:a@x.com",
            "\"a b\"@x.com",
            "a@x.com.",
            "ada",
            "ada@localhost",
            "",
        ] {
            assert_eq!(mailbox_of(not_one), None, "{not_one}");
        }
        assert_eq!(mailbox_of(&format!("{}@x.com", "a".repeat(250))), None);

        for number in ["+1 415 555 0100", "14155550100", "0014155550100", "1-415-555-0100"] {
            assert_eq!(phone_line(number), "14155550100", "{number}");
        }
        for url in [
            "https://Hooks.Example.com:443/a%62c?x=%7e%2f#top",
            "https://user:secret@hooks.example.com/abc?x=~%2F",
        ] {
            assert_eq!(webhook_address(url), "https://hooks.example.com/abc?x=~%2F", "{url}");
        }
        assert_eq!(webhook_address("http://h.test:8080/%zz%"), "http://h.test:8080/%zz%");
        assert_eq!(webhook_address(" Not a URL "), "not a url");
        let channel = SubscriberMessageChannel::Slack;
        let named = |page, name| SubscriberMessageContact::workspace(channel, page, name).key();
        assert_eq!(named("PAGE", " Acme "), named("page", "acme"));
        assert_ne!(named("page", "acme"), named("other", "acme"));
        Ok(())
    }

    /// `limits` for a page whose visitors may have few of everything.
    fn tight(clock: &Arc<ManualClock>) -> SubscriberMessageLimits {
        let store = InMemoryRateLimitStore::with_clock(Arc::<ManualClock>::clone(clock));
        let config = SubscriberMessageLimitConfig {
            client_window_seconds: 900,
            contact_window_seconds: 3600,
            text_messages_per_client: 1,
            sign_ups: (3, 2),
            manage_links: (3, 1),
        };
        SubscriberMessageLimits::new(Arc::new(store), config)
    }

    fn refusal(
        outcome: Result<SubscriberMessagePermit, SubscriberMessageRefusal>,
    ) -> Option<SubscriberMessageRefusal> {
        outcome.err()
    }

    #[tokio::test]
    async fn a_contact_and_a_client_are_sent_so_much() -> TestResult {
        let clock = Arc::new(ManualClock::new(3_600_000));
        let limits = tight(&clock);
        let sign_up = SubscriberMessageKind::SignUp;
        let ada = SubscriberMessageContact::email("ada@example.com").ok_or("no mailbox")?;
        let bea = SubscriberMessageContact::email("bea@example.com").ok_or("no mailbox")?;
        let ask = |client, contact| limits.assert_may_send(Some(client), sign_up, contact);

        // One that sent nothing gives the contact its count back, the client none.
        let permit = ask("203.0.113.1", &ada).await;
        let permit = permit.map_err(|refused| format!("{refused:?}"))?;
        limits.give_back(permit).await;
        assert_eq!(refusal(ask("203.0.113.1", &ada).await), None);
        assert_eq!(refusal(ask("203.0.113.1", &ada).await), None);
        assert_eq!(
            refusal(ask("203.0.113.1", &bea).await),
            Some(SubscriberMessageRefusal::TooMany {
                message:
                    "Too many sign-ups from your network. Please wait a few minutes and try again."
                        .to_string(),
                retry_after_seconds: 900,
            })
        );
        assert_eq!(
            refusal(ask("203.0.113.2", &ada).await),
            Some(SubscriberMessageRefusal::TooMany {
                message:
                    "Too many sign-ups for this email address in the last hour. Please try again later."
                        .to_string(),
                retry_after_seconds: 3600,
            })
        );
        assert_eq!(refusal(ask("203.0.113.2", &bea).await), None);
        // A manage link has counts of its own.
        let link = SubscriberMessageKind::ManageLink;
        let asked = limits.assert_may_send(Some("203.0.113.2"), link, &ada).await;
        assert_eq!(refusal(asked), None);
        let asked = limits.assert_may_send(None, link, &ada).await;
        assert!(matches!(
            refusal(asked),
            Some(SubscriberMessageRefusal::TooMany { message, .. })
                if message == "Too many links asked for this email address in the last hour. Please use the latest one, or try again later."
        ));
        clock.advance_ms(3_600_000);
        assert_eq!(refusal(ask("203.0.113.1", &ada).await), None);
        Ok(())
    }

    #[tokio::test]
    async fn text_messages_have_a_count_of_their_own_and_none_goes_out_uncounted() -> TestResult {
        let limits = tight(&Arc::new(ManualClock::new(0)));
        let sign_up = SubscriberMessageKind::SignUp;
        let phone = SubscriberMessageContact::phone("+1 415 555 0100");
        let other = SubscriberMessageContact::phone("+1 415 555 0101");
        let client = Some("203.0.113.1");
        assert_eq!(refusal(limits.assert_may_send(client, sign_up, &phone).await), None);
        let link = SubscriberMessageKind::ManageLink;
        assert!(matches!(
            refusal(limits.assert_may_send(client, link, &other).await),
            Some(SubscriberMessageRefusal::TooMany { message, retry_after_seconds: 900 })
                if message == "Too many links asked for by text message from your network. Please wait a few minutes and try again."
        ));

        let store = Arc::new(Unreachable);
        let away = SubscriberMessageLimits::new(store, SubscriberMessageLimitConfig::default());
        assert_eq!(
            refusal(away.assert_may_send(client, sign_up, &phone).await),
            Some(SubscriberMessageRefusal::NotNow {
                message: "Sign-ups by text message cannot be accepted right now. Please try again in a few minutes.",
            })
        );
        assert_eq!(
            refusal(away.assert_may_send(client, link, &phone).await),
            Some(SubscriberMessageRefusal::NotNow {
                message: "Links cannot be sent by text message right now. Please try again in a few minutes.",
            })
        );
        let ada = SubscriberMessageContact::email("ada@example.com").ok_or("no mailbox")?;
        let permit = away.assert_may_send(client, sign_up, &ada).await;
        away.give_back(permit.map_err(|refused| format!("{refused:?}"))?)
            .await;
        Ok(())
    }

    #[test]
    fn the_limits_are_nodes_and_its_settings() {
        let defaults = SubscriberMessageLimitConfig::default();
        assert_eq!(defaults.client_window_seconds, 900);
        assert_eq!(defaults.contact_window_seconds, 3600);
        assert_eq!(defaults.text_messages_per_client, 10);
        assert_eq!((defaults.sign_ups, defaults.manage_links), ((60, 10), (30, 5)));
        let env = EnvSource::from_pairs([
            ("PUBLIC_MESSAGE_RATE_LIMIT_TEXT_MESSAGES_PER_IP", "2"),
            ("PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_SIGN_UPS_PER_IP", "7"),
            ("PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_MANAGE_LINKS_PER_CONTACT", "0"),
        ]);
        let set = SubscriberMessageLimitConfig::from_env(&env);
        assert_eq!(set.text_messages_per_client, 2);
        assert_eq!((set.sign_ups, set.manage_links), ((7, 10), (30, 5)));
    }
}
