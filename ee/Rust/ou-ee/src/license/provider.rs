//! Cached enterprise license provider, seat arithmetic, rate limiting, and enforcement helpers.

use super::*;
use crate::background_read::BackgroundRead;
use async_trait::async_trait;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_auth::message_limits::{MessageKind, MessageLimitConfig, MessageLimits};
use ou_cache::{CacheBackend, DistributedLock};
use ou_config::EnvSource;
use ou_security::{
    build_rate_limit_response, count_client_request, sanitize_key_segment,
    seconds_until_window_end, window_index_for, CacheRateLimitStore, ClientCounterSpec,
    ClientIpResolver, RateLimitDecision, RateLimitStore, RATE_LIMIT_TTL_MULTIPLIER,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::convert::Infallible;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::watch;

// ============================================================================
// Cached LicenseProvider with Monotonic Sequence & Last-Good Fallback
// ============================================================================

/// Async loader supplying `LicenseInputs` from config/DB.
#[async_trait]
pub trait LicenseInputsLoader: Send + Sync + fmt::Debug {
    /// Reads fresh license inputs (returns `Err` on transient DB outage).
    async fn load_inputs(&self) -> Result<LicenseInputs, String>;

    /// Optional self-hosted cloud marketplace license snapshot computed from
    /// `GlobalConfig.enterpriseMarketplaceBilling` when `ENTERPRISE_MARKETPLACE` is set.
    fn marketplace_snapshot(&self, _now: DateTime<Utc>) -> Option<LicenseSnapshot> {
        None
    }
}

/// Static/in-memory `LicenseInputsLoader` useful for standalone deployments and tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug)]
pub struct InMemoryLicenseInputsLoader {
    inputs: RwLock<Result<LicenseInputs, String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryLicenseInputsLoader {
    /// Creates a loader returning `inputs`.
    pub fn new(inputs: LicenseInputs) -> Self {
        Self {
            inputs: RwLock::new(Ok(inputs)),
        }
    }

    /// Replaces the returned inputs (or injects an error to test last-good retention).
    pub fn set_result(&self, next: Result<LicenseInputs, String>) {
        *self.inputs.write() = next;
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl LicenseInputsLoader for InMemoryLicenseInputsLoader {
    async fn load_inputs(&self) -> Result<LicenseInputs, String> {
        self.inputs.read().clone()
    }
}

struct InFlightLoad {
    seq: u64,
    done: watch::Receiver<bool>,
}

#[derive(Default)]
struct LicenseProviderCache {
    inputs: Option<LicenseInputs>,
    inputs_loaded_at_ms: i64,
    next_retry_at_ms: i64,
    snapshot: Option<LicenseSnapshot>,
    load_sequence: u64,
    invalidated_through_sequence: u64,
    in_flight: Option<InFlightLoad>,
}

/// Thread-safe cached Enterprise license provider implementing:
/// - `60s` input caching (`5s` retry on DB error, retaining last good inputs),
/// - `1s` boundary-capped snapshot reuse (millisecond-exact expiry/grace transitions),
/// - In-flight read coalescing so concurrent callers share one `load_inputs` call,
/// - Monotonic sequence invalidation so stale overlapping reads never overwrite newer writes.
pub struct LicenseProvider {
    loader: Arc<dyn LicenseInputsLoader>,
    key_ring: TrustedLicenseKeyRing,
    is_billing_enabled: AtomicBool,
    marketplace_override: RwLock<Option<LicenseSnapshot>>,
    cache: Arc<RwLock<LicenseProviderCache>>,
    background_read: BackgroundRead,
}

impl fmt::Debug for LicenseProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseProvider")
            .field(
                "has_marketplace_override",
                &self.marketplace_override.read().is_some(),
            )
            .field("is_billing_enabled", &self.is_billing_enabled())
            .finish()
    }
}

impl LicenseProvider {
    /// Creates a new `LicenseProvider` with the given `loader` and `key_ring`.
    pub fn new(loader: Arc<dyn LicenseInputsLoader>, key_ring: TrustedLicenseKeyRing) -> Self {
        Self {
            loader,
            key_ring,
            is_billing_enabled: AtomicBool::new(false),
            marketplace_override: RwLock::new(None),
            cache: Arc::new(RwLock::new(LicenseProviderCache::default())),
            background_read: BackgroundRead::default(),
        }
    }

    /// Configures whether SaaS billing mode (`IS_BILLING_ENABLED=true`) is active.
    /// On OneUptime Cloud, Enterprise features are governed by per-project Stripe plans
    /// rather than offline self-hosted Ed25519 license tokens.
    pub fn with_billing_enabled(self, enabled: bool) -> Self {
        self.is_billing_enabled.store(enabled, Ordering::Relaxed);
        self
    }

    /// Updates whether SaaS billing mode (`IS_BILLING_ENABLED=true`) is active.
    pub fn set_billing_enabled(&self, enabled: bool) {
        self.is_billing_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Returns whether SaaS billing mode (`IS_BILLING_ENABLED=true`) is active.
    pub fn is_billing_enabled(&self) -> bool {
        self.is_billing_enabled.load(Ordering::Relaxed)
    }

    /// Installs or clears a self-hosted marketplace license classification snapshot.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_marketplace_snapshot(&self, snapshot: Option<LicenseSnapshot>) {
        *self.marketplace_override.write() = snapshot;
        self.invalidate();
    }

    /// Returns the trusted Ed25519 public key ring used by this provider.
    pub fn key_ring(&self) -> &TrustedLicenseKeyRing {
        &self.key_ring
    }

    /// Returns the last computed snapshot without blocking or hitting the loader.
    pub fn cached_snapshot(&self) -> Option<LicenseSnapshot> {
        self.cache.read().snapshot.clone()
    }

    /// Invalidates cached inputs and snapshot, bumping the monotonic invalidation sequence.
    pub fn invalidate(&self) {
        let mut guard = self.cache.write();
        guard.load_sequence = guard.load_sequence.saturating_add(1);
        guard.invalidated_through_sequence = guard.load_sequence;
        guard.inputs_loaded_at_ms = 0;
        guard.next_retry_at_ms = 0;
        guard.snapshot = None;
    }

    /// Returns the effective `LicenseSnapshot` at `now`, applying `pick_better_license`
    /// when a self-hosted marketplace snapshot is also present.
    pub async fn get_snapshot(&self, now: DateTime<Utc>) -> LicenseSnapshot {
        let now_ms = now.timestamp_millis();

        // Fast path: reusable boundary-capped snapshot
        {
            let guard = self.cache.read();
            if let Some(ref snap) = guard.snapshot {
                if now_ms < snap.valid_until_ms
                    && now_ms - guard.inputs_loaded_at_ms < LICENSE_INPUTS_CACHE_TTL_MS
                {
                    return snap.clone();
                }
            }
        }

        let (wait_for, seq) = {
            let mut guard = self.cache.write();
            let inputs_stale = guard.inputs.is_none()
                || now_ms - guard.inputs_loaded_at_ms >= LICENSE_INPUTS_CACHE_TTL_MS;
            if !inputs_stale || now_ms < guard.next_retry_at_ms {
                (None, guard.load_sequence)
            } else if let Some(in_flight) = guard.in_flight.as_ref().filter(|load| {
                load.seq > guard.invalidated_through_sequence && load.done.has_changed().is_ok()
            }) {
                (Some(in_flight.done.clone()), in_flight.seq)
            } else {
                guard.load_sequence = guard.load_sequence.saturating_add(1);
                let seq = guard.load_sequence;
                let (tx, rx) = watch::channel(false);
                guard.in_flight = Some(InFlightLoad {
                    seq,
                    done: rx.clone(),
                });
                let loader = Arc::clone(&self.loader);
                let cache = Arc::clone(&self.cache);
                ou_runtime::requests::spawn(async move {
                    let result = loader.load_inputs().await;
                    let mut guard = cache.write();
                    match result {
                        Ok(fresh) => {
                            if seq > guard.invalidated_through_sequence {
                                guard.inputs = Some(fresh);
                                guard.inputs_loaded_at_ms = now_ms;
                                guard.next_retry_at_ms = 0;
                            }
                        }
                        Err(_) => {
                            // Retain last good inputs; back off 5s before retrying.
                            if seq > guard.invalidated_through_sequence {
                                guard.next_retry_at_ms =
                                    now_ms + LICENSE_INPUTS_RETRY_AFTER_FAILURE_MS;
                            }
                        }
                    }
                    if guard.in_flight.as_ref().is_some_and(|load| load.seq == seq) {
                        guard.in_flight = None;
                    }
                    tx.send_replace(true);
                });
                (Some(rx), seq)
            }
        };

        if let Some(mut done) = wait_for {
            let _ = done.wait_for(|finished| *finished).await;
        }

        let inputs = self.cache.read().inputs.clone();
        let effective = self.classify(inputs.as_ref(), now);

        let mut guard = self.cache.write();
        if seq >= guard.invalidated_through_sequence {
            guard.snapshot = Some(effective.clone());
        }
        effective
    }

    /// What `inputs` entitle this installation to at `now`: the better of the license token's
    /// terms and its cloud marketplace's (`LicenseInputsUtil.classifyWithMarketplace`).
    fn classify(&self, inputs: Option<&LicenseInputs>, now: DateTime<Utc>) -> LicenseSnapshot {
        let token = match inputs {
            Some(inputs) => classify_license(inputs, &self.key_ring, now),
            None => LicenseSnapshot {
                status: LicenseStatus::Missing,
                verification: LicenseVerification::None,
                source: LicenseTokenSource::None,
                reason: Some("inputs-unavailable".to_string()),
                message: None,
                company_name: None,
                user_limit: None,
                is_evaluation: false,
                features: BTreeSet::new(),
                expires_at: None,
                grace_ends_at: None,
                can_be_white_labelled: false,
                environment: None,
                valid_until_ms: now.timestamp_millis() + LICENSE_SNAPSHOT_REUSE_MS,
            },
        };
        let marketplace = self
            .marketplace_override
            .read()
            .clone()
            .or_else(|| self.loader.marketplace_snapshot(now));
        match marketplace {
            Some(marketplace) => pick_better_license(token, marketplace),
            None => token,
        }
    }

    /// Runtime fail-open feature check.
    /// Always returns `true` when SaaS billing mode (`IS_BILLING_ENABLED=true`) is active.
    pub async fn is_feature_active(&self, feature: EnterpriseFeature, now: DateTime<Utc>) -> bool {
        self.is_billing_enabled() || self.get_snapshot(now).await.is_feature_active(feature)
    }

    /// Configuration-write fail-closed feature check.
    /// Always returns `true` when SaaS billing mode (`IS_BILLING_ENABLED=true`) is active.
    pub async fn can_configure_feature(
        &self,
        feature: EnterpriseFeature,
        now: DateTime<Utc>,
    ) -> bool {
        self.is_billing_enabled() || self.get_snapshot(now).await.can_configure_feature(feature)
    }

    /// Fail-closed custom-branding entitlement check.
    pub async fn is_white_label_allowed(
        &self,
        is_billing_enabled: bool,
        now: DateTime<Utc>,
    ) -> bool {
        self.get_snapshot(now)
            .await
            .is_white_label_allowed(is_billing_enabled)
    }

    /// Whether the license held right now allows custom branding, for a page or an email that waits
    /// for no database (`isWhiteLabelAllowed` on `getCachedClassification`): no until the license
    /// is first read. Once what was read is old, it is read again in the background.
    pub fn is_white_label_allowed_cached(
        self: &Arc<Self>,
        is_billing_enabled: bool,
        now: DateTime<Utc>,
    ) -> bool {
        if is_billing_enabled {
            return false;
        }
        let now_ms = now.timestamp_millis();
        let (is_due, snapshot, inputs) = {
            let held = self.cache.read();
            let snapshot = held.snapshot.as_ref();
            (
                now_ms - held.inputs_loaded_at_ms >= LICENSE_INPUTS_CACHE_TTL_MS
                    && now_ms >= held.next_retry_at_ms,
                snapshot
                    .filter(|snapshot| now_ms < snapshot.valid_until_ms)
                    .cloned(),
                held.inputs.clone(),
            )
        };
        if is_due {
            let provider = Arc::clone(self);
            self.background_read.start(async move {
                provider.get_snapshot(now).await;
            });
        }
        snapshot
            .or_else(|| inputs.map(|inputs| self.classify(Some(&inputs), now)))
            .is_some_and(|license| license.is_white_label_allowed(is_billing_enabled))
    }
}

/// `MarketplaceLicense.pickBetter`: the self-hosted marketplace license
/// replaces the token's only when it ranks strictly higher
/// (`LicenseRanking.compare`), so a tie keeps the token and the terms only a
/// token carries (a seat limit, a verified token's white-label right).
///
/// Status ranks first. On equal status verification decides, and a
/// marketplace license is never verified (`verification: "none"`), whatever
/// its snapshot says: it overtakes only a token as unverified as itself, the
/// unlicensed trial, and then only while both are usable and its entitlement
/// ends later.
pub fn pick_better_license(
    token: LicenseSnapshot,
    marketplace: LicenseSnapshot,
) -> LicenseSnapshot {
    let marketplace_wins = match marketplace.status.rank().cmp(&token.status.rank()) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            token.verification == LicenseVerification::None
                && token.status.is_usable()
                && marketplace.status.is_usable()
                && matches!(
                    (effective_end(&marketplace), effective_end(&token)),
                    (Some(marketplace_end), Some(token_end)) if marketplace_end > token_end
                )
        }
    };
    if marketplace_wins {
        marketplace
    } else {
        token
    }
}

/// When a usable license stops entitling the installation (`effectiveEndsAt`):
/// the end of its grace or trial when it has one, else its expiry.
fn effective_end(snapshot: &LicenseSnapshot) -> Option<DateTime<Utc>> {
    snapshot.grace_ends_at.or(snapshot.expires_at)
}

// ============================================================================
// Under-Enforcing Enterprise Seat Limit Arithmetic
// ============================================================================

/// Per-instance usage record reported by the license server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedInstanceUsage {
    /// Instance identifier.
    pub instance_id: String,
    /// User count reported by this instance.
    pub user_count: Option<u64>,
    /// Whether this instance counts toward the shared seat pool (`Some(false)` = excluded).
    pub is_counted_towards_usage: Option<bool>,
}

/// Result of evaluating Enterprise seat limits for a new user addition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatCheckResult {
    /// Whether seat enforcement is active.
    pub enforced: bool,
    /// Computed seats currently in use.
    pub seats_in_use: u64,
    /// Configured seat ceiling (`None` if unenforced).
    pub user_limit: Option<u64>,
    /// Whether at least one seat remains for a new user.
    pub has_seat_for_new_user: bool,
    /// Decomposed seats used by other instances (if determinable).
    pub other_instance_seats: Option<u64>,
}

/// Computes under-enforcing Enterprise seat usage across single or multi-instance clusters.
pub fn evaluate_seat_limit(
    is_billing_enabled: bool,
    snapshot: &LicenseSnapshot,
    this_instance_id: &str,
    local_live_users: u64,
    aggregated_user_count: Option<u64>,
    instances: &[ReportedInstanceUsage],
) -> SeatCheckResult {
    let enforceable_status = matches!(snapshot.status, LicenseStatus::Valid | LicenseStatus::Grace);
    let Some(limit) = snapshot.user_limit.filter(|&l| l > 0) else {
        return SeatCheckResult {
            enforced: false,
            seats_in_use: local_live_users,
            user_limit: None,
            has_seat_for_new_user: true,
            other_instance_seats: None,
        };
    };
    if is_billing_enabled || !enforceable_status {
        return SeatCheckResult {
            enforced: false,
            seats_in_use: local_live_users,
            user_limit: Some(limit),
            has_seat_for_new_user: true,
            other_instance_seats: None,
        };
    }

    let other_instance_seats = aggregated_user_count.and_then(|agg| {
        let own = instances
            .iter()
            .find(|i| i.instance_id == this_instance_id)?;
        if own.is_counted_towards_usage == Some(false) {
            return None;
        }
        let own_reported = own.user_count?;
        Some(agg.saturating_sub(own_reported))
    });

    let seats_in_use = match other_instance_seats {
        Some(other) => other.saturating_add(local_live_users),
        None => local_live_users.max(aggregated_user_count.unwrap_or(0)),
    };

    SeatCheckResult {
        enforced: true,
        seats_in_use,
        user_limit: Some(limit),
        has_seat_for_new_user: seats_in_use < limit,
        other_instance_seats,
    }
}

/// Formats an integer with US-style comma grouping (matches JavaScript `toLocaleString()`).
pub fn format_u64_commas(value: u64) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats Node's exact `EnterpriseLicenseSeatsUtil.getSeatLimitReachedMessage`.
pub fn format_seat_limit_reached_message(seats_in_use: u64, user_limit: u64) -> String {
    format!(
        "This OneUptime installation has reached the {}-user limit of its enterprise license ({} in use). New users cannot be invited, signed up or provisioned until a seat is freed up or the license is expanded. Contact sales@oneuptime.com to add seats, then use \"Refresh license\" on Settings > License in the Admin Dashboard to apply the new limit.",
        format_u64_commas(user_limit),
        format_u64_commas(seats_in_use),
    )
}

/// Ranks `candidate` against `current` for the never-downgrade rule (`LicenseRanking.mayReplace`).
///
/// Mirrors Node's `ee/Server/License/LicenseRanking.ts`:
/// - Status rank first: `Valid (4) > Grace|Trial (3) > Expired (2) > Missing (1) > Invalid (0)`.
/// - Verification rank second: `Verified (2) > UnverifiedLegacy (1) > None (0)`.
/// - Effective end date is compared ONLY when BOTH sides are usable AND
///   `(same_token || candidate.status == LicenseStatus::Trial)` (i.e. same license restated
///   or falling back to the installation's own unlicensed trial). A different license token
///   that legitimately ends sooner (e.g. a plan change or corrected term) is accepted!
pub fn license_may_replace(
    current: &LicenseSnapshot,
    candidate: &LicenseSnapshot,
    same_token: bool,
) -> bool {
    let rank_status = |s: LicenseStatus| -> u8 {
        match s {
            LicenseStatus::Valid => 4,
            LicenseStatus::Grace | LicenseStatus::Trial => 3,
            LicenseStatus::Expired => 2,
            LicenseStatus::Missing => 1,
            LicenseStatus::Invalid => 0,
        }
    };
    let rank_ver = |v: LicenseVerification| -> u8 {
        match v {
            LicenseVerification::Verified => 2,
            LicenseVerification::UnverifiedLegacy => 1,
            LicenseVerification::None => 0,
        }
    };
    match rank_status(candidate.status).cmp(&rank_status(current.status)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            match rank_ver(candidate.verification).cmp(&rank_ver(current.verification)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => {
                    let compare_effective_end =
                        same_token || candidate.status == LicenseStatus::Trial;
                    if !compare_effective_end
                        || !candidate.status.is_usable()
                        || !current.status.is_usable()
                    {
                        return true;
                    }
                    match (effective_end(candidate), effective_end(current)) {
                        (Some(cand_end), Some(curr_end)) => cand_end >= curr_end,
                        _ => true,
                    }
                }
            }
        }
    }
}

/// Computes the full 64-hex-character SHA-256 digest of `secret`
/// (Node's `LicensePageLinks.hashToken`).
pub fn sha256_hex(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// Converts a diagnostic reason code from [`LicenseSnapshot`] into Node's human-readable
/// administrator sentence.
pub fn license_reason_message(reason: Option<&str>, status: LicenseStatus) -> Option<String> {
    let text = match reason {
        Some("declarative-read-error") => {
            "The declared Enterprise license token could not be read from ENTERPRISE_LICENSE_TOKEN_FILE."
        }
        Some("instance-mismatch") => {
            "This Enterprise license token is bound to a different OneUptime installation."
        }
        Some("bad-signature") => "The Enterprise license token signature is invalid.",
        Some("bad-claims") => "The Enterprise license token claims are invalid.",
        Some("unsupported-algorithm") => {
            "The Enterprise license token uses an unsupported signing algorithm."
        }
        Some("malformed") => "The Enterprise license token is malformed.",
        Some("unverified-not-accepted") => {
            "This Enterprise license token cannot be verified by this release. Refresh the license or enable ACCEPT_UNVERIFIED_LEGACY_LICENSES."
        }
        Some("unverified") => {
            "This installation is using an unverified legacy Enterprise license. Refresh the license to upgrade to a signed token."
        }
        Some("unverified-without-expiry-unlicensed") => {
            "This installation's legacy Enterprise license has no recorded expiry date."
        }
        Some(other) => other,
        None => match status {
            LicenseStatus::Valid => return None,
            LicenseStatus::Grace => {
                "Your OneUptime Enterprise license has expired and is currently in its 30-day grace period."
            }
            LicenseStatus::Trial => {
                "No OneUptime Enterprise license is installed. Your 14-day evaluation period is active."
            }
            LicenseStatus::Expired => {
                "Your OneUptime Enterprise license and grace period have expired."
            }
            LicenseStatus::Missing => "No OneUptime Enterprise license is installed.",
            LicenseStatus::Invalid => "The installed OneUptime Enterprise license is not valid.",
        },
    };
    Some(text.to_string())
}

// ============================================================================
// EnterpriseLicenseUsageUtil (exact port of Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage.ts)
// ============================================================================

/// Number of complete days without communication before an instance stops counting toward seats.
pub const INSTANCE_USAGE_FRESHNESS_DAYS: i64 = 7;

/// Maximum email hashes accepted from a single installation (`maxEmailHashesPerInstance`).
pub const MAX_EMAIL_HASHES_PER_INSTANCE: usize = 200_000;

/// Maximum master-admin emails accepted from a single installation (`maxMasterAdminEmailsPerInstance`).
pub const MAX_MASTER_ADMIN_EMAILS_PER_INSTANCE: usize = 50;

/// Default days before expiry to begin sending expiry reminders (`defaultExpiryReminderDays`).
pub const DEFAULT_EXPIRY_REMINDER_DAYS: i64 = 45;

/// How long after a reminder stage falls due it is still eligible to send (`STAGE_CATCH_UP_HOURS`).
pub const STAGE_CATCH_UP_HOURS: i64 = 36;

/// Source of the effective user count (`EnterpriseLicenseUserCountSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LicenseUserCountSource {
    /// Count aggregated from per-instance reports (`"Instance"`).
    Instance,
    /// Count from legacy license-wide heartbeat (`"Legacy"`).
    Legacy,
}

impl LicenseUserCountSource {
    /// Canonical database string stored in `"EnterpriseLicense"."userCountSource"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Instance => "Instance",
            Self::Legacy => "Legacy",
        }
    }

    /// Parses a stored `"userCountSource"` string.
    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw.map(str::trim) {
            Some("Instance") => Some(Self::Instance),
            Some("Legacy") => Some(Self::Legacy),
            _ => None,
        }
    }
}

/// Pure usage record for one `EnterpriseLicenseInstance` (`EnterpriseLicenseInstanceUsage`).
#[derive(Debug, Clone, Default)]
pub struct LicenseInstanceUsageRecord {
    /// Row creation timestamp (registration fallback when `last_reported_at` is `None`).
    pub created_at: Option<DateTime<Utc>>,
    /// Reported total user count for this instance.
    pub user_count: Option<u64>,
    /// Reported SHA-256 user email hashes.
    pub user_email_hashes: Vec<String>,
    /// Last usage report timestamp.
    pub last_reported_at: Option<DateTime<Utc>>,
}

/// Inputs to [`compute_effective_user_count`] (`EffectiveEnterpriseLicenseUserCountOptions`).
#[derive(Debug, Clone)]
pub struct EffectiveLicenseUsageInput<'a> {
    /// All non-deleted instances of the license.
    pub instances: &'a [LicenseInstanceUsageRecord],
    /// `"EnterpriseLicense"."currentUserCount"`.
    pub stored_user_count: Option<u64>,
    /// `"EnterpriseLicense"."userCountUpdatedAt"`.
    pub stored_user_count_updated_at: Option<DateTime<Utc>>,
    /// `"EnterpriseLicense"."userCountSource"`.
    pub stored_user_count_source: Option<LicenseUserCountSource>,
    /// `"EnterpriseLicense"."legacyUserCount"`.
    pub legacy_user_count: Option<u64>,
    /// `"EnterpriseLicense"."legacyUserCountUpdatedAt"`.
    pub legacy_user_count_updated_at: Option<DateTime<Utc>>,
    /// Reference timestamp.
    pub now: DateTime<Utc>,
}

/// Normalizes a client-provided list of SHA-256 user email hashes (`sanitizeUserEmailHashes`).
pub fn sanitize_user_email_hashes(raw: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw {
        if out.len() >= MAX_EMAIL_HASHES_PER_INSTANCE {
            break;
        }
        let normalized = item.trim().to_ascii_lowercase();
        if normalized.len() == 64
            && normalized
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && seen.insert(normalized.clone())
        {
            out.push(normalized);
        }
    }
    out
}

/// Normalizes a client-provided list of master-admin emails (`sanitizeMasterAdminEmails`).
pub fn sanitize_master_admin_emails(raw: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw {
        if out.len() >= MAX_MASTER_ADMIN_EMAILS_PER_INSTANCE {
            break;
        }
        let normalized = item.trim().to_ascii_lowercase();
        let valid_shape = !normalized.is_empty()
            && normalized.len() <= 320
            && !normalized.chars().any(char::is_whitespace)
            && normalized.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.contains('@')
                    && domain
                        .split_once('.')
                        .is_some_and(|(h, tld)| !h.is_empty() && !tld.is_empty())
            });
        if valid_shape && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

/// Returns the instance's last communication time (`lastReportedAt || createdAt`).
pub fn instance_last_communicated_at(inst: &LicenseInstanceUsageRecord) -> Option<DateTime<Utc>> {
    inst.last_reported_at.or(inst.created_at)
}

/// Returns `true` iff `ts` is strictly within the 7-day freshness window (`ts > now - 7d`).
pub fn is_timestamp_within_usage_window(ts: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    let Some(t) = ts else {
        return false;
    };
    let stale_before = now - ChronoDuration::days(INSTANCE_USAGE_FRESHNESS_DAYS);
    t > stale_before
}

/// Returns `true` iff `inst` counts toward license usage at `now` (`isInstanceCountedTowardsUsage`).
pub fn is_instance_counted_towards_usage(
    inst: &LicenseInstanceUsageRecord,
    now: DateTime<Utc>,
) -> bool {
    is_timestamp_within_usage_window(instance_last_communicated_at(inst), now)
}

/// Computes deduplicated active user count across active instances (`getUniqueUserCount`):
/// - Deduplicates `user_email_hashes` across active instances that reported them.
/// - Adds overflow (`user_count - hashes.len()`) when an instance capped its hash list.
/// - Adds `user_count` directly for active instances that reported no hashes.
pub fn compute_unique_active_users(
    instances: &[LicenseInstanceUsageRecord],
    now: DateTime<Utc>,
) -> u64 {
    let mut unique_hashes: BTreeSet<&str> = BTreeSet::new();
    let mut users_without_hashes = 0u64;
    for inst in instances {
        if !is_instance_counted_towards_usage(inst, now) {
            continue;
        }
        if !inst.user_email_hashes.is_empty() {
            for h in &inst.user_email_hashes {
                unique_hashes.insert(h.as_str());
            }
            if let Some(count) = inst.user_count {
                let hash_len = inst.user_email_hashes.len() as u64;
                users_without_hashes =
                    users_without_hashes.saturating_add(count.saturating_sub(hash_len));
            }
        } else if let Some(count) = inst.user_count {
            users_without_hashes = users_without_hashes.saturating_add(count);
        }
    }
    (unique_hashes.len() as u64).saturating_add(users_without_hashes)
}

/// Computes `(effective_user_count, source)` matching `EnterpriseLicenseUsageUtil.getEffectiveUserCountAndSource`.
pub fn compute_effective_user_count(
    input: &EffectiveLicenseUsageInput<'_>,
) -> (Option<u64>, Option<LicenseUserCountSource>) {
    let has_active_reported = input
        .instances
        .iter()
        .any(|i| i.last_reported_at.is_some() && is_instance_counted_towards_usage(i, input.now));
    if has_active_reported {
        return (
            Some(compute_unique_active_users(input.instances, input.now)),
            Some(LicenseUserCountSource::Instance),
        );
    }

    if is_timestamp_within_usage_window(input.legacy_user_count_updated_at, input.now) {
        return (
            input.legacy_user_count,
            Some(LicenseUserCountSource::Legacy),
        );
    }

    let has_reported_ever = input.instances.iter().any(|i| i.last_reported_at.is_some());
    let has_recent_registration = input
        .instances
        .iter()
        .any(|i| i.last_reported_at.is_none() && is_instance_counted_towards_usage(i, input.now));
    let has_recent_legacy_report =
        is_timestamp_within_usage_window(input.stored_user_count_updated_at, input.now);
    let is_explicit_legacy_fallback = input.stored_user_count_source
        == Some(LicenseUserCountSource::Legacy)
        && input.legacy_user_count_updated_at.is_none()
        && has_recent_legacy_report;
    let can_use_compat_fallback = input.stored_user_count_source
        != Some(LicenseUserCountSource::Instance)
        && input.legacy_user_count_updated_at.is_none()
        && !has_reported_ever;

    if is_explicit_legacy_fallback
        || (can_use_compat_fallback && (has_recent_registration || has_recent_legacy_report))
    {
        return (
            input.stored_user_count,
            Some(LicenseUserCountSource::Legacy),
        );
    }

    if input.instances.is_empty()
        && input.stored_user_count.is_none()
        && input.stored_user_count_updated_at.is_none()
        && input.legacy_user_count.is_none()
        && input.legacy_user_count_updated_at.is_none()
        && input.stored_user_count_source.is_none()
    {
        return (None, None);
    }

    let inactive_source = input.stored_user_count_source.or_else(|| {
        if has_reported_ever {
            Some(LicenseUserCountSource::Instance)
        } else if input.legacy_user_count_updated_at.is_some() {
            Some(LicenseUserCountSource::Legacy)
        } else {
            None
        }
    });
    (Some(0), inactive_source)
}

// ============================================================================
// ExpiryReminderSchedule (exact port of ExpiryReminderSchedule.ts)
// ============================================================================

/// Expiry reminder lifecycle stages (`EnterpriseLicenseReminderStage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnterpriseLicenseReminderStage {
    /// Start of the reminder period (45 days by default).
    FirstNotice,
    /// 14 days before expiry.
    TwoWeeks,
    /// 7 days before expiry.
    OneWeek,
    /// 1 day before expiry.
    OneDay,
    /// On expiry (grace period begins).
    Expired,
    /// 7 days before the 30-day grace period ends.
    GraceEnding,
    /// When the 30-day grace period ends.
    GraceEnded,
}

impl EnterpriseLicenseReminderStage {
    /// Canonical string stored in `"EnterpriseLicenseActivity"."reminderStage"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirstNotice => "FirstNotice",
            Self::TwoWeeks => "TwoWeeks",
            Self::OneWeek => "OneWeek",
            Self::OneDay => "OneDay",
            Self::Expired => "Expired",
            Self::GraceEnding => "GraceEnding",
            Self::GraceEnded => "GraceEnded",
        }
    }
}

/// Computes every reminder stage and its due timestamp for `expires_at` (`getReminderStages`).
pub fn get_reminder_stages(
    expires_at: DateTime<Utc>,
    reminder_days: i64,
) -> Vec<(EnterpriseLicenseReminderStage, DateTime<Utc>)> {
    let reminder_days = reminder_days.max(0);
    let grace_ends_at = expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let before = [
        (EnterpriseLicenseReminderStage::FirstNotice, reminder_days),
        (EnterpriseLicenseReminderStage::TwoWeeks, 14),
        (EnterpriseLicenseReminderStage::OneWeek, 7),
        (EnterpriseLicenseReminderStage::OneDay, 1),
    ];
    let mut stages = Vec::with_capacity(7);
    for (stage, days) in before {
        if days <= 0 || days > reminder_days {
            continue;
        }
        if stage == EnterpriseLicenseReminderStage::FirstNotice && matches!(days, 14 | 7 | 1) {
            continue;
        }
        stages.push((stage, expires_at - ChronoDuration::days(days)));
    }
    stages.push((EnterpriseLicenseReminderStage::Expired, expires_at));
    stages.push((
        EnterpriseLicenseReminderStage::GraceEnding,
        grace_ends_at - ChronoDuration::days(7),
    ));
    stages.push((EnterpriseLicenseReminderStage::GraceEnded, grace_ends_at));
    stages
}

/// Returns the latest reminder stage due at `now` within the 36-hour catch-up window (`getDueReminder`).
pub fn get_due_reminder(
    expires_at: DateTime<Utc>,
    reminder_days: i64,
    now: DateTime<Utc>,
) -> Option<(EnterpriseLicenseReminderStage, DateTime<Utc>)> {
    let latest = get_reminder_stages(expires_at, reminder_days)
        .into_iter()
        .rfind(|(_, due_at)| *due_at <= now)?;
    if (now - latest.1) >= ChronoDuration::hours(STAGE_CATCH_UP_HOURS) {
        return None;
    }
    Some(latest)
}

/// The key a reminder is claimed with, once for its stage and the day the license runs out
/// (`getReminderDedupKey`). The reminders that Node sent are kept under it.
pub fn reminder_dedup_key(
    stage: EnterpriseLicenseReminderStage,
    expires_at: DateTime<Utc>,
) -> String {
    format!(
        "ExpiryReminder:{}:{}",
        stage.as_str(),
        expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    )
}

// ============================================================================
// License Server Rate Limiter (Fail-Open on Cache Outage)
// ============================================================================

/// A license-server route group `LicenseServerRateLimit.ts` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseServerRateLimitBucket {
    /// `POST /enterprise-license/validate`: activation and refresh.
    Validate,
    /// `POST /enterprise-license/report-user-count`: the daily usage report.
    ReportUserCount,
    /// The license page's routes that take a link's token, counted by the token.
    LicensePage,
}

impl LicenseServerRateLimitBucket {
    /// The bucket's name in its counter keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Validate => "validate",
            Self::ReportUserCount => "report-user-count",
            Self::LicensePage => "license-page",
        }
    }

    /// Node's window and limits for the bucket (`BUCKET_DEFAULTS`).
    pub fn default_config(self) -> LicenseServerRateLimitConfig {
        let (per_license_key_limit, per_ip_limit) = match self {
            Self::Validate => (30, 120),
            Self::ReportUserCount => (150, 300),
            Self::LicensePage => (60, 120),
        };
        LicenseServerRateLimitConfig {
            window_seconds: 15 * 60,
            per_license_key_limit,
            per_ip_limit,
        }
    }

    /// The prefix of the bucket's environment variables (`envPrefix`).
    fn env_prefix(self) -> &'static str {
        match self {
            Self::Validate => "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT",
            Self::ReportUserCount => "ENTERPRISE_LICENSE_REPORT_USER_COUNT_RATE_LIMIT",
            Self::LicensePage => "ENTERPRISE_LICENSE_PAGE_RATE_LIMIT",
        }
    }
}

/// One bucket's window and limits (`LicenseServerRateLimitBucketConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LicenseServerRateLimitConfig {
    /// Seconds in each fixed window.
    pub window_seconds: u64,
    /// Requests one license key (or link token) may make from one address in a window.
    pub per_license_key_limit: u64,
    /// Requests one address may make in a window, whatever key they name.
    pub per_ip_limit: u64,
}

impl LicenseServerRateLimitConfig {
    /// `bucket`'s window and limits as Node's `getBucketConfig` reads them from `env`:
    /// `<prefix>_WINDOW_SECONDS`, `<prefix>_PER_LICENSE_KEY_PER_WINDOW` and
    /// `<prefix>_PER_IP_PER_WINDOW`, each a whole number of at least 1
    /// (`parseIntEnvVar`); anything else is logged and the default kept.
    pub fn from_env(bucket: LicenseServerRateLimitBucket, env: &EnvSource) -> Self {
        let defaults = bucket.default_config();
        let prefix = bucket.env_prefix();
        let read = |suffix: &str, default: u64| {
            let mut warnings = Vec::new();
            let key = format!("{prefix}_{suffix}");
            let default_value = i64::try_from(default).unwrap_or(i64::MAX);
            let value = env.parse_int(&key, default_value, Some(1), None, &mut warnings);
            for warning in warnings {
                tracing::warn!(key = %warning.key, "{}", warning.message);
            }
            u64::try_from(value).unwrap_or(default)
        };
        Self {
            window_seconds: read("WINDOW_SECONDS", defaults.window_seconds),
            per_license_key_limit: read(
                "PER_LICENSE_KEY_PER_WINDOW",
                defaults.per_license_key_limit,
            ),
            per_ip_limit: read("PER_IP_PER_WINDOW", defaults.per_ip_limit),
        }
    }
}

/// Which counter refused a request (`LicenseServerRateLimitScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseServerRateLimitScope {
    /// One license key, from one client address.
    LicenseKey,
    /// One client address, across every license key.
    Ip,
}

// A refusal is counted under Node's name of the counter that refused it.
ou_security::rate_limit_scope_names!(LicenseServerRateLimitScope { LicenseKey => "license-key", Ip => "ip" });

/// Fixed-window limiter for the license server's anonymous routes, counted as
/// `LicenseServerRateLimit.ts` counts them, through ou-security's port of
/// `ClientRateLimitCounter`: a counter per (key, client address) and one per client
/// address, both incremented on every request, and for an IPv6 client both again for
/// its `/64`, with room for ten addresses. Its keys are Node's:
/// `license-server:rl:<bucket>:k:<sha256 of the key, 32 hex | none>:<client>:<window>`
/// and `license-server:rl:<bucket>:i:<client>:<window>`. Each increment is atomic
/// (the store's lock), and a store that fails lets the request through, as Node's
/// limiter fails open.
///
/// The client is read from `X-Forwarded-For` as `resolveTrustedClientIp` reads it:
/// the entry the outermost of `TRUSTED_PROXY_HOPS` proxies wrote (1 unless set),
/// never one the caller wrote, so a forged header buys no fresh budget; the socket
/// peer when the header holds fewer entries (or with `TRUSTED_PROXY_HOPS` 0).
pub struct LicenseServerRateLimiter {
    store: Arc<dyn RateLimitStore>,
    configs: [LicenseServerRateLimitConfig; 3],
    client_ip: ClientIpResolver,
    message_limits: MessageLimits,
}

impl fmt::Debug for LicenseServerRateLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseServerRateLimiter")
            .field("configs", &self.configs)
            .field("client_ip", &self.client_ip)
            .finish()
    }
}

impl LicenseServerRateLimiter {
    /// A limiter counting in `backend`, with Node's limits and every bucket's window
    /// `window_secs` long (Node's default is 900).
    #[cfg(any(test, feature = "testkit"))]
    pub fn new<B>(backend: Arc<B>, window_secs: u64) -> Self
    where
        B: CacheBackend + DistributedLock + 'static,
    {
        Self::from_store(Arc::new(CacheRateLimitStore::new(backend)), window_secs)
    }

    /// The limiter Node's license server runs: counting in `backend`, each bucket's
    /// window and limits read from `env` as Node reads them
    /// ([`LicenseServerRateLimitConfig::from_env`]), and the client read through
    /// `TRUSTED_PROXY_HOPS` proxies as `env` sets it.
    pub fn from_env<B>(backend: Arc<B>, env: &EnvSource) -> Self
    where
        B: CacheBackend + DistributedLock + 'static,
    {
        let config = |bucket| LicenseServerRateLimitConfig::from_env(bucket, env);
        let store: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(backend));
        let client_ip = ClientIpResolver::from_env(env);
        let message_limits = MessageLimits::new(
            Arc::clone(&store),
            MessageLimitConfig::from_env(env),
            ClientIpResolver::from_env(env),
        );
        Self {
            store,
            configs: [
                config(LicenseServerRateLimitBucket::Validate),
                config(LicenseServerRateLimitBucket::ReportUserCount),
                config(LicenseServerRateLimitBucket::LicensePage),
            ],
            client_ip,
            message_limits,
        }
    }

    /// A limiter counting in `store`, with Node's limits and every bucket's window
    /// `window_secs` long.
    #[cfg(any(test, feature = "testkit"))]
    pub fn from_store(store: Arc<dyn RateLimitStore>, window_secs: u64) -> Self {
        let config = |bucket: LicenseServerRateLimitBucket| LicenseServerRateLimitConfig {
            window_seconds: window_secs.max(1),
            ..bucket.default_config()
        };
        let message_limits = MessageLimits::new(
            Arc::clone(&store),
            MessageLimitConfig::default(),
            ClientIpResolver::default(),
        );
        Self {
            store,
            configs: [
                config(LicenseServerRateLimitBucket::Validate),
                config(LicenseServerRateLimitBucket::ReportUserCount),
                config(LicenseServerRateLimitBucket::LicensePage),
            ],
            client_ip: ClientIpResolver::default(),
            message_limits,
        }
    }

    /// The client address a request is counted against, as
    /// `resolveTrustedClientIp` reads it from `headers` and the socket `peer`.
    pub fn resolve_client_ip(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> Option<String> {
        self.client_ip.resolve(headers, peer)
    }

    /// The window and limits `bucket` is counted with.
    pub fn config(&self, bucket: LicenseServerRateLimitBucket) -> LicenseServerRateLimitConfig {
        self.configs[bucket as usize]
    }

    /// Computes a 32-hex-char SHA-256 hash of a key/token for rate-limit keys.
    pub fn hash_key(secret: &str) -> String {
        let digest = Sha256::digest(secret.as_bytes());
        hex::encode(&digest[..16])
    }

    /// Counts a request to `bucket` that names `credential` (the license key, or the
    /// link's token), from `client_ip` as resolved: `None` when the request has no
    /// readable address, all of which share Node's `unknown` bucket. The key is
    /// counted trimmed, and a request naming none (or a blank one) shares the `none`
    /// key bucket, as `resolveLicenseKeyHash` counts it.
    pub async fn consume(
        &self,
        bucket: LicenseServerRateLimitBucket,
        credential: Option<&str>,
        client_ip: Option<&str>,
    ) -> RateLimitDecision<LicenseServerRateLimitScope> {
        let config = self.config(bucket);
        let now_ms = self.store.now_ms();
        let window_index = window_index_for(now_ms, config.window_seconds);
        let client = client_ip.map_or_else(
            || "unknown".to_string(),
            |ip| sanitize_key_segment(ip, false),
        );
        let credential = credential
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map_or_else(|| "none".to_string(), Self::hash_key);
        let name = bucket.as_str();
        let counters = [
            ClientCounterSpec {
                scope: LicenseServerRateLimitScope::LicenseKey,
                limit: config.per_license_key_limit,
                ipv6_network_limit: None,
                key_prefix: format!("license-server:rl:{name}:k:{credential}:"),
                window_index,
            },
            ClientCounterSpec {
                scope: LicenseServerRateLimitScope::Ip,
                limit: config.per_ip_limit,
                ipv6_network_limit: None,
                key_prefix: format!("license-server:rl:{name}:i:"),
                window_index,
            },
        ];
        let ttl_seconds = config
            .window_seconds
            .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
        match count_client_request(self.store.as_ref(), &client, ttl_seconds, &[], &counters).await
        {
            Ok(None) => RateLimitDecision::Allowed,
            Ok(Some(refusal)) => {
                if refusal.is_first_refusal_in_window {
                    tracing::warn!(
                        bucket = name,
                        client = %client,
                        network = ?refusal.ipv6_network_64,
                        "LicenseServerRateLimit: rejecting requests over the limit"
                    );
                }
                RateLimitDecision::RateLimited {
                    scope: refusal.scope,
                    retry_after_seconds: seconds_until_window_end(now_ms, config.window_seconds),
                    ipv6_network_64: refusal.ipv6_network_64,
                    is_first_rejection_in_window: refusal.is_first_refusal_in_window,
                }
            }
            Err(_) => RateLimitDecision::CounterUnavailable,
        }
    }

    /// Counts a request to email a fresh Enterprise license page link to `email`
    /// under Node's `PublicMessageRateLimit` (`EnterpriseLicensePageLink`: 20 per IP
    /// per 15 min, 5 per email address per hour), returning Node's 429 + `Retry-After`
    /// response when over either limit.
    pub(crate) async fn license_page_link_email_refusal(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        email: &str,
    ) -> Option<Response> {
        let client = self.client_ip.resolve(headers, peer).map_or_else(
            || "unknown".to_string(),
            |ip| sanitize_key_segment(&ip, false),
        );
        let Err(error) = self
            .message_limits
            .assert_may_send(&client, MessageKind::EnterpriseLicensePageLink, email)
            .await
        else {
            return None;
        };
        let mut response = error.into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Some(response)
    }
}

/// The transport peer's address, when the server is served with connect info:
/// the client `resolveTrustedClientIp` falls back to when `X-Forwarded-For` holds
/// fewer entries than the trusted proxies write (all of it, with
/// `TRUSTED_PROXY_HOPS` 0).
pub(crate) struct ClientPeer(pub(crate) Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientPeer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        Ok(Self(peer.map(|ConnectInfo(address)| address.ip())))
    }
}

/// What the license server answers a request over its limits with, as
/// `LicenseServerRateLimit` throws it (`TooManyRequestsException`).
pub const LICENSE_SERVER_RATE_LIMIT_MESSAGE: &str =
    "Too many license requests from this address. Please try again later.";

/// Counts a license-server request as `LicenseServerRateLimit.getMiddleware` does:
/// `Some` refusal when it is over a limit, Node's 429 with `Retry-After` (the
/// seconds left in the window) and `{"message"}`; a store that fails lets it through.
pub(crate) async fn license_server_rate_refusal(
    limiter: &LicenseServerRateLimiter,
    bucket: LicenseServerRateLimitBucket,
    credential: Option<&str>,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
) -> Option<Response> {
    let client_ip = limiter.resolve_client_ip(headers, peer);
    match limiter
        .consume(bucket, credential, client_ip.as_deref())
        .await
    {
        RateLimitDecision::RateLimited {
            retry_after_seconds,
            ..
        } => Some(build_rate_limit_response(
            StatusCode::TOO_MANY_REQUESTS,
            LICENSE_SERVER_RATE_LIMIT_MESSAGE,
            Some(retry_after_seconds),
        )),
        RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => None,
    }
}

pub(crate) fn no_store_json(status: StatusCode, body: serde_json::Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (status, headers, Json(body)).into_response()
}

/// An installation's instance id as `parseInstanceId` reads it: trimmed and
/// lower-cased, and only in the hyphenated form `GlobalConfig.instanceId`
/// takes, so a token is bound to exactly the id the installation compares.
pub(crate) fn parse_instance_id(raw: &str) -> Option<String> {
    let id = raw.trim_matches(is_js_whitespace).to_ascii_lowercase();
    let well_formed = id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    well_formed.then_some(id)
}

/// Whether a license may still be handed a token: at least one whole second
/// of it is left (`LicenseSigner.getLiveExpiry`).
pub(crate) fn is_license_live(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    expires_at.signed_duration_since(now) >= ChronoDuration::seconds(1)
}

/// What `LicenseSigner.signOfflineToken` refuses a license that is not live with.
pub(crate) const OFFLINE_TOKEN_EXPIRED_ERROR: &str =
    "This license has expired or has no expiry date. Renew it before issuing an offline license token.";

/// What `LicenseSigner.getOfflineUnavailableMessage` answers when this server
/// has no signing key: the legacy token cannot be verified offline.
pub(crate) const OFFLINE_TOKEN_UNAVAILABLE_ERROR: &str = "Offline license tokens need EdDSA license signing, which is not configured on this server: ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY is not set. Set ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY to an Ed25519 key that this release trusts.";
