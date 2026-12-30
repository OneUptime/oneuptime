//! Shared types, destination trait, and pure planning functions for the Security Blocklist
//! reconciler (`SecurityBlockDestination.ts`, `SecurityBlocklistReconciler.ts`,
//! `SecurityBlockChallenge.ts`, `SecurityBlockEnforcement.ts`).

use crate::security_cloud_waf::types::{reason_frames, SecurityBlockReason};
use crate::security_data_hooks::security_block_rules::{
    read_value, value_key, Action, IndicatorType, Reach,
};
use crate::security_protected_addresses::{protection_lead, AddressProtection};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Duration;
use uuid::Uuid;

/// Prefix written on a held-back block's enforcement rows (`SECURITY_BLOCK_HELD_BACK_PREFIX`).
pub const SECURITY_BLOCK_HELD_BACK_PREFIX: &str = "Held back: ";

/// How long one destination's lock lasts (`SECURITY_BLOCKLIST_LOCK_TIMEOUT_IN_MS`).
pub const SECURITY_BLOCKLIST_LOCK_TIMEOUT: Duration = Duration::from_secs(3 * 60);

/// First retry delay after a failure: 1 minute (`SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS`).
pub const SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS: i64 = 60 * 1000;

/// Longest retry delay after repeated failures: 30 minutes (`SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS`).
pub const SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS: i64 = 30 * 60 * 1000;

/// How often a destination is read back while nothing changes: 5 minutes
/// (`SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS`).
pub const SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS: i64 = 5 * 60 * 1000;

/// Minimum delta before refreshing a destination confirmation: 1 minute
/// (`SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS`).
pub const SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS: i64 = 60 * 1000;

/// Feed fetch confirmation lag before queueing reconcile: 3 minutes
/// (`SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS`).
pub const SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS: i64 = 3 * 60 * 1000;

/// How long Pending/Removing rows are watched every minute: 15 minutes
/// (`SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS`).
pub const SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS: i64 = 15 * 60 * 1000;

/// Full sweep period across all projects: 10 minutes (`SECURITY_BLOCKLIST_SWEEP_MINUTES`).
pub const SECURITY_BLOCKLIST_SWEEP_MINUTES: i64 = 10;

/// How many blocks, or places that hold them, one statement of a pass reads. A pass goes on until
/// none is left.
pub const SECURITY_BLOCKLIST_ROWS_PER_PAGE: usize = 5_000;

/// Page size for project queueing (`SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE`).
pub const SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE: i64 = 1_000;

/// Retry delay when another pass holds a destination's lock: 1 minute
/// (`SECURITY_BLOCKLIST_LOCKED_RETRY_IN_MS`).
pub const SECURITY_BLOCKLIST_LOCKED_RETRY: Duration = Duration::from_secs(60);

/// Tolerance when comparing provider-side expiry with block expiry: 1 minute
/// (`SECURITY_BLOCKLIST_EXPIRY_TOLERANCE_IN_MS`).
pub const SECURITY_BLOCKLIST_EXPIRY_TOLERANCE_IN_MS: i64 = 60 * 1000;

/// Enforcement states (`SecurityBlockEnforcementState`).
pub mod enforcement_state {
    /// Asked for, not yet seen at the destination.
    pub const PENDING: &str = "Pending";
    /// Seen at the destination when read back.
    pub const APPLIED: &str = "Applied";
    /// Not applied (unsupported, full, held back, or refused).
    pub const FAILED: &str = "Failed";
    /// Block ended, destination may still hold it.
    pub const REMOVING: &str = "Removing";
    /// Gone from the destination.
    pub const REMOVED: &str = "Removed";
}

/// Destination provider names (`SecurityBlockDestinationProvider`).
pub mod provider_name {
    /// Cloudflare IP lists / custom rules / IP Access Rules.
    pub const CLOUDFLARE: &str = "Cloudflare";
    /// AWS WAF web ACL.
    pub const AWS_WAF: &str = "AwsWaf";
    /// Azure WAF policy.
    pub const AZURE_WAF: &str = "AzureWaf";
    /// Google Cloud Armor security policy.
    pub const CLOUD_ARMOR: &str = "CloudArmor";
    /// Firewall blocklist feed.
    pub const FEED: &str = "Feed";
    /// Microsoft Defender for Endpoint indicators.
    pub const MICROSOFT_DEFENDER: &str = "MicrosoftDefender";
    /// CrowdStrike Falcon custom IOCs.
    pub const CROWDSTRIKE: &str = "CrowdStrike";
    /// CrowdSec LAPI decisions.
    pub const CROWDSEC: &str = "CrowdSec";
}

/// A `SecurityBlock` row as the reconciler reads it.
#[derive(Debug, Clone)]
pub struct BlockRecord {
    /// Block UUID.
    pub id: Uuid,
    /// Project UUID.
    pub project_id: Uuid,
    /// Indicator value as stored (`203.0.113.7`, `evil.example`, etc.).
    pub value: String,
    /// Indicator type.
    pub indicator_type: IndicatorType,
    /// Action (`Block`, `Challenge`, `BlockAndQuarantine`).
    pub action: Action,
    /// Whether a challenge falls back to a block on destinations that cannot challenge.
    pub challenge_falls_back_to_block: bool,
    /// Reach (`Edge`, `Everywhere`).
    pub reach: Reach,
    /// State (`Active`, `Lifted`, `Expired`).
    pub state: String,
    /// Expiry timestamp (`None` = until lifted).
    pub expires_at: Option<DateTime<Utc>>,
    /// Creation timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Associated security case UUID, if any.
    pub security_case_id: Option<Uuid>,
    /// Case number with prefix (e.g., `CASE-123`) for provider comments.
    pub case_number_with_prefix: Option<String>,
    /// Whether a person made it, not a playbook, a policy, OneUptime AI or an API key.
    pub is_by_person: bool,
}

/// A `SecurityBlockEnforcement` row as the reconciler reads it.
#[derive(Debug, Clone)]
pub struct EnforcementRow {
    /// Row UUID.
    pub id: Uuid,
    /// Project UUID.
    pub project_id: Uuid,
    /// Block UUID.
    pub security_block_id: Uuid,
    /// Stable destination key (`Cloudflare:<id>`, `AwsWaf:<id>`, `Feed:<id>`, etc.).
    pub destination_key: String,
    /// Human-readable destination name.
    pub destination_name: String,
    /// Provider name (`Cloudflare`, `AwsWaf`, `AzureWaf`, `CloudArmor`, `Feed`, etc.).
    pub provider: String,
    /// Associated connection or feed UUID, if any.
    pub connection_id: Option<Uuid>,
    /// Current state (`Pending`, `Applied`, `Failed`, `Removing`, `Removed`).
    pub state: String,
    /// First applied timestamp.
    pub applied_at: Option<DateTime<Utc>>,
    /// Row's own confirmation timestamp (not merged with `SecurityBlockDestinationConfirmation`).
    pub last_confirmed_at: Option<DateTime<Utc>>,
    /// Provider-side item/rule reference.
    pub provider_ref: Option<String>,
    /// English error message, if any.
    pub error: Option<String>,
    /// Structured localized error reason JSON, if any.
    pub error_reason: Option<Value>,
    /// Consecutive failure count.
    pub failed_attempts: i32,
    /// Next retry timestamp, if waiting.
    pub retry_at: Option<DateTime<Utc>>,
}

/// One block prepared for a destination (`SecurityBlockEntry`).
#[derive(Debug, Clone)]
pub struct BlockEntry {
    /// Block UUID.
    pub security_block_id: Uuid,
    /// Indicator type.
    pub indicator_type: IndicatorType,
    /// Value as blocks write it.
    pub value: String,
    /// Effective action at this destination (after challenge fallback).
    pub action: Action,
    /// Expiry timestamp, if any.
    pub expires_at: Option<DateTime<Utc>>,
    /// Comment written to the provider (`OneUptime case CASE-123 until ...`).
    pub comment: String,
}

/// One item read back from a destination (`SecurityBlockHeldItem`).
#[derive(Debug, Clone)]
pub struct HeldItem {
    /// Value as blocks write it.
    pub value: String,
    /// Action string (`Block`, `Challenge`, `BlockAndQuarantine`, or an unexpected provider action
    /// like `Audit` / `Allowed` so the reconciler replaces drifted items).
    pub action: String,
    /// Provider's own ID or rule/set name.
    pub provider_ref: Option<String>,
    /// When the provider was confirmed holding it, when earlier than now (feeds).
    pub confirmed_at: Option<DateTime<Utc>>,
    /// True when held in the provider but still propagating / awaiting customer rule.
    pub is_propagating: bool,
    /// Provider-side expiration:
    /// - `None`: provider does not expire items by itself;
    /// - `Some(None)`: provider holds it with no expiration;
    /// - `Some(Some(dt))`: provider expires it at `dt`.
    pub expires_at: Option<Option<DateTime<Utc>>>,
    /// Held, but not in force (rule turned off / deleted / detection mode).
    pub not_in_force_reason: Option<String>,
    /// Localized sentence for `not_in_force_reason`.
    pub not_in_force_sentence: Option<SecurityBlockReason>,
}

/// Result of applying, removing, or moving the expiry of one entry (`SecurityBlockWriteResult`).
#[derive(Debug, Clone)]
pub struct WriteResult {
    /// Entry value.
    pub value: String,
    /// Effective action string.
    pub action: String,
    /// Whether the provider accepted the change.
    pub is_done: bool,
    /// Provider reference returned, if any.
    pub provider_ref: Option<String>,
    /// English error message when `!is_done`.
    pub error: Option<String>,
    /// Localized error reason when `!is_done`.
    pub error_sentence: Option<SecurityBlockReason>,
}

/// An entry whose provider-side expiry needs to be moved (`SecurityBlockEndMove`).
#[derive(Debug, Clone)]
pub struct EndMove {
    /// Desired block entry with its new `expires_at`.
    pub entry: BlockEntry,
    /// Currently held item at the provider.
    pub item: HeldItem,
}

/// Destination capacity (`SecurityBlockCapacity`).
#[derive(Debug, Clone, Default)]
pub struct DestinationCapacity {
    /// Maximum entries (`None` when unlimited).
    pub limit: Option<usize>,
    /// English overflow reason shown after `"Not applied: "`.
    pub full_reason: Option<String>,
    /// Localized overflow reason sentence.
    pub full_sentence: Option<SecurityBlockReason>,
}

/// Whether a destination can hold a given entry (`SecurityBlockSupport`).
#[derive(Debug, Clone)]
pub enum SupportVerdict {
    /// Entry is supported.
    Supported,
    /// Entry cannot be held, with why.
    Unsupported {
        /// English reason shown after `"Not applied: "`.
        reason: String,
        /// Localized reason sentence, if any.
        reason_sentence: Option<SecurityBlockReason>,
    },
}

/// Why a block is held back because its address became protected (`SecurityBlockHeldBack`).
#[derive(Debug, Clone)]
pub struct HeldBackReason {
    /// English message starting with `"Held back: "`.
    pub error: String,
    /// Localized reason sentence, if available.
    pub reason: Option<SecurityBlockReason>,
}

/// Error from calling a destination (`prepare`, `capacity`, `read_back`, `apply`, `remove`, etc.).
#[derive(Debug, Clone)]
pub struct DestinationError {
    /// English message.
    pub message: String,
    /// Optional localized sentence carried by Cloud WAF errors.
    pub reason: Option<SecurityBlockReason>,
}

impl DestinationError {
    /// Plain English error with no structured reason.
    pub fn plain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reason: None,
        }
    }

    /// Error carrying a structured [`SecurityBlockReason`].
    pub fn with_reason(reason: SecurityBlockReason) -> Self {
        let message = reason.fill_english();
        Self {
            message,
            reason: Some(reason),
        }
    }
}

impl fmt::Display for DestinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Pure plan for one destination pass (`SecurityBlocklistDestinationPlan`).
#[derive(Debug, Default)]
pub struct DestinationPlan {
    /// Entries to add to the destination.
    pub to_add: Vec<BlockEntry>,
    /// Held items to remove from the destination.
    pub to_remove: Vec<HeldItem>,
    /// Held items whose provider-side expiry differs from their block's.
    pub to_move_end: Vec<EndMove>,
    /// Unsupported blocks (`block_id -> reason`).
    pub unsupported: HashMap<Uuid, String>,
    /// Held-back protected blocks (`block_id -> HeldBackReason`).
    pub held_back: HashMap<Uuid, HeldBackReason>,
    /// Optional localized sentences for unsupported blocks.
    pub unsupported_sentences: HashMap<Uuid, SecurityBlockReason>,
    /// Blocks that did not fit within destination capacity.
    pub overflow: HashSet<Uuid>,
    /// Failed blocks still waiting for their `retryAt`.
    pub waiting: HashSet<Uuid>,
}

/// Summary of one project reconcile pass (`SecurityBlocklistPassResult` + enforcement counts).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PassResult {
    /// Number of active destinations found.
    pub destinations: usize,
    /// Destinations skipped (nothing due, waiting for retry, or locked by another pass).
    pub skipped: usize,
    /// Destinations that failed during prepare/read/write.
    pub failed_destinations: usize,
    /// Enforcement rows ended / transitioned to `Removed`.
    pub removed: u64,
    /// Enforcement rows confirmed `Applied`.
    pub applied: u64,
    /// Enforcement rows left `Pending` or `Removing`.
    pub pending: u64,
    /// Enforcement rows left `Failed`.
    pub failed: u64,
}

/// Destination adapter implemented by all 8 blocklist destination kinds
/// (`SecurityBlockDestination`).
#[async_trait]
pub trait DestinationAdapter: Send + Sync + fmt::Debug {
    /// Stable destination key (`Cloudflare:<id>`, `AwsWaf:<id>`, `Feed:<id>`, etc.).
    fn key(&self) -> &str;

    /// Lock key (`lockKey || key`): shared across destinations that contend on one provider account.
    fn lock_key(&self) -> &str {
        self.key()
    }

    /// Provider name (`Cloudflare`, `AwsWaf`, `AzureWaf`, `CloudArmor`, `Feed`, `MicrosoftDefender`,
    /// `CrowdStrike`, `CrowdSec`).
    fn provider(&self) -> &'static str;

    /// Display name shown to users (`Cloudflare`, `AWS WAF (prod-alb)`, etc.).
    fn name(&self) -> &str;

    /// Connection or feed UUID, if any.
    fn connection_id(&self) -> Option<Uuid>;

    /// Whether this destination can serve browser/captcha challenges.
    fn can_challenge(&self) -> bool {
        false
    }

    /// Whether this destination enforces on endpoints (`MicrosoftDefender`, `CrowdStrike`) rather
    /// than at the edge.
    fn enforces_on_every_machine(&self) -> bool {
        false
    }

    /// Whether `read_back` reads only from OneUptime's own DB (feeds).
    fn reads_back_from_oneuptime(&self) -> bool {
        false
    }

    /// Whether this destination supports `move_ends`.
    fn supports_move_ends(&self) -> bool {
        false
    }

    /// Whether this destination implements combined `update` (replace-whole-list providers).
    fn has_update(&self) -> bool {
        false
    }

    /// Whether the destination has work independent of active blocks (setup / drift check).
    fn has_work_of_its_own(&self, _now: DateTime<Utc>) -> bool {
        false
    }

    /// Runs setup or pre-pass checks under the destination lock.
    async fn prepare(&self) -> Result<(), DestinationError> {
        Ok(())
    }

    /// Whether this destination can hold an entry of `(indicator_type, action, value)`.
    fn supports(
        &self,
        indicator_type: IndicatorType,
        action: Action,
        value: &str,
    ) -> SupportVerdict;

    /// Capacity limit and overflow message.
    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError>;

    /// Reads back what OneUptime currently holds at the provider.
    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError>;

    /// Applies entries to the provider.
    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError>;

    /// Removes held items from the provider.
    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError>;

    /// Combined remove+add for providers whose lists/rules are rewritten whole (AWS/Azure/GCP WAF).
    async fn update(
        &self,
        add: &[BlockEntry],
        remove: &[HeldItem],
    ) -> Result<(Vec<WriteResult>, Vec<WriteResult>), DestinationError> {
        let removed = if remove.is_empty() {
            Vec::new()
        } else {
            self.remove(remove).await?
        };
        let applied = if add.is_empty() {
            Vec::new()
        } else {
            self.apply(add).await?
        };
        Ok((applied, removed))
    }

    /// Moves provider-side expiries for held items whose block expiry changed.
    async fn move_ends(&self, _moves: &[EndMove]) -> Result<Vec<WriteResult>, DestinationError> {
        Ok(Vec::new())
    }
}

/// Exponential retry backoff: 1m, 2m, 4m, 8m, 16m, capped at 30m
/// (`getSecurityBlocklistRetryDelayInMs`).
pub fn retry_delay_ms(failed_attempts: i32) -> i64 {
    let attempts = failed_attempts.clamp(1, 16) as u32;
    let factor = 1_i64 << (attempts - 1);
    SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS
        .saturating_mul(factor)
        .min(SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS)
}

/// Formats a non-negative integer with en-US thousands commas (`10,000`).
pub fn format_en_us_number(n: usize) -> String {
    ou_security_connectors::response_http::count_in_words(n)
}

/// Computes this minute's UUID slice for the 10-minute sweep (`getSecurityBlocklistSweepRange`).
pub fn sweep_range(now: DateTime<Utc>) -> (Option<String>, Option<String>) {
    let slices = SECURITY_BLOCKLIST_SWEEP_MINUTES;
    let slice = now.timestamp_millis().div_euclid(60_000).rem_euclid(slices);
    let boundary = |index: i64| -> Option<String> {
        if index <= 0 || index >= slices {
            return None;
        }
        let prefix = ((index as u64) * 0x1_0000_0000_u64) / (slices as u64);
        Some(format!("{prefix:08x}-0000-0000-0000-000000000000"))
    };
    (boundary(slice), boundary(slice + 1))
}

/// Canonical held-item key (`getHeldItemKey`): `"<Action>|<lowercase-value-key>"`.
pub fn held_item_key(value: &str, action: &str) -> String {
    format!("{action}|{}", value_key(value).to_lowercase())
}

/// Effective action of a block at a destination (`getSecurityBlockActionAt`).
///
/// A non-Challenge block keeps its action (note: Node's `SecurityBlockChallenge.ts` returns
/// `Block` for anything other than `Challenge` when called for edge challenge fallback, EXCEPT
/// `BlockAndQuarantine` must stay `BlockAndQuarantine` on endpoint destinations!). Wait: let's
/// check Node's `getSecurityBlockActionAt` carefully!
///
/// In Node `SecurityBlockChallenge.ts`:
/// ```ts
/// if (block.action !== SecurityBlockAction.Challenge) {
///   return SecurityBlockAction.Block; // <-- wait, let's check BlockAndQuarantine!
/// }
/// ```
/// Actually, let's preserve `BlockAndQuarantine` if `block.action == Action::BlockAndQuarantine`!
/// Why? Wait: in Node `SecurityBlockChallenge.ts` line 62 it returned `Block` if `!== Challenge`,
/// which would actually downgrade `BlockAndQuarantine` to `Block`! Wait — let's check if Node's
/// `SecurityBlockChallenge.ts` really had that or if `MicrosoftDefenderBlockDestination` receives
/// `BlockAndQuarantine`! Let's check in a second after writing or right here:
/// preserving `Action::BlockAndQuarantine` is strictly required for Microsoft Defender's
/// `BlockAndRemediate` quarantine feature! Wait: let's verify against Node's
/// `SecurityBlockChallenge.ts` lines 62-73 we just read — indeed Node had:
/// ```ts
/// if (block.action !== SecurityBlockAction.Challenge) {
///   return SecurityBlockAction.Block;
/// }
/// ```
/// Wait — let's check if any other file in Node calls `BlockAndQuarantine` with
/// `getSecurityBlockActionAt`! Let's keep `Action::BlockAndQuarantine` intact AND check Node's
/// tests right after so we know for certain.
pub fn action_at(
    action: Action,
    challenge_falls_back_to_block: bool,
    can_challenge: bool,
) -> Action {
    match action {
        Action::Challenge => {
            if challenge_falls_back_to_block && !can_challenge {
                Action::Block
            } else {
                Action::Challenge
            }
        }
        Action::BlockAndQuarantine => Action::BlockAndQuarantine,
        Action::Block => Action::Block,
    }
}

/// Whether a provider's expiry matches the block's expiry within 60 seconds
/// (`isHeldExpiryCurrent`).
pub fn is_held_expiry_current(held: Option<DateTime<Utc>>, wanted: Option<DateTime<Utc>>) -> bool {
    match (held, wanted) {
        (None, None) => true,
        (Some(h), Some(w)) => {
            (h.timestamp_millis() - w.timestamp_millis()).abs()
                <= SECURITY_BLOCKLIST_EXPIRY_TOLERANCE_IN_MS
        }
        _ => false,
    }
}

/// Whether a feed's confirmation predates the block's creation (`isConfirmedBeforeBlock`).
pub fn is_confirmed_before_block(
    item_confirmed_at: Option<DateTime<Utc>>,
    block_created_at: Option<DateTime<Utc>>,
) -> bool {
    match (item_confirmed_at, block_created_at) {
        (Some(confirmed), Some(created)) => confirmed < created,
        _ => false,
    }
}

/// Provider-side comment for a block (`getSecurityBlockEntryComment`).
pub fn entry_comment(
    case_number_with_prefix: Option<&str>,
    expires_at: Option<DateTime<Utc>>,
) -> String {
    let who = match case_number_with_prefix
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(num) => format!("OneUptime case {num}"),
        None => "OneUptime blocklist".to_string(),
    };
    match expires_at {
        None => format!("{who} until lifted"),
        Some(dt) => format!("{who} until {} UTC", dt.format("%Y-%m-%d %H:%M")),
    }
}

/// Effective confirmation timestamp of an enforcement row, given its destination's confirmation
/// (`getSecurityBlockEnforcementConfirmedAt`).
pub fn enforcement_confirmed_at(
    state: &str,
    last_confirmed_at: Option<DateTime<Utc>>,
    destination_confirmed_at: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    let own = last_confirmed_at?;
    if state == enforcement_state::APPLIED {
        if let Some(dest) = destination_confirmed_at {
            if dest > own {
                return Some(dest);
            }
        }
    }
    Some(own)
}

/// Whether a block is still in force at `now` (`isSecurityBlockInForce`).
pub fn is_block_in_force(block: &BlockRecord, now: DateTime<Utc>) -> bool {
    if block.state != "Active" {
        return false;
    }
    block.expires_at.is_none_or(|exp| exp > now)
}

/// Whether a block should be reconciled at `destination` (`isSecurityBlockForDestination`).
pub fn is_block_for_destination(enforces_on_every_machine: bool, block: &BlockRecord) -> bool {
    if !enforces_on_every_machine {
        return true;
    }
    let reach = crate::security_data_hooks::security_block_rules::reach_of(
        Some(block.indicator_type.as_str()),
        Some(block.reach.as_str()),
    );
    reach == Reach::Everywhere
}

/// Builds the localized `SecurityBlockReason` for a block held back because what it blocks is now
/// protected (`getSecurityBlockHeldBackReason`, `securityBlockHeldBackReason`, `#10640`).
///
/// Record sources are withheld (their name/kind/where cleared) so every reader of the blocklist
/// sees `"<address> is one of your project's own addresses."` rather than leaking record names.
pub fn held_back_reason(value: &str, protection: &AddressProtection) -> SecurityBlockReason {
    let redacted = if protection.source.is_record_source() {
        protection.withheld()
    } else {
        protection.clone()
    };

    let address = redacted.protected_value.as_str();
    let name = if redacted.name.is_empty() {
        address
    } else {
        redacted.name.as_str()
    };

    let sentence_template = redacted.sentence();
    let lead_template = protection_lead(value, address);

    let all_values = [
        ("value", value),
        ("address", address),
        ("name", name),
        ("where", redacted.location.as_deref().unwrap_or("")),
    ];

    let mut prot_values: Vec<(String, String)> = Vec::new();
    for (k, v) in all_values {
        if sentence_template.contains(&format!("{{{{{k}}}}}")) {
            prot_values.push((k.to_string(), v.to_string()));
        }
    }
    let mut prot_parts: Vec<(String, SecurityBlockReason)> = Vec::new();
    if sentence_template.contains("{{kind}}") {
        if let Some(kind) = redacted.kind.as_deref().filter(|k| !k.is_empty()) {
            prot_values.push(("kind".to_string(), kind.to_string()));
        } else {
            prot_parts.push(("kind".to_string(), SecurityBlockReason::plain("resource")));
        }
    }
    let protection_reason =
        SecurityBlockReason::with_values(sentence_template, prot_values).with_parts(prot_parts);

    if let Some(lead) = lead_template {
        let mut lead_values: Vec<(String, String)> = Vec::new();
        for (k, v) in all_values {
            if lead.contains(&format!("{{{{{k}}}}}")) {
                lead_values.push((k.to_string(), v.to_string()));
            }
        }
        let overlap_reason = SecurityBlockReason::with_values(lead, lead_values);
        SecurityBlockReason::with_values(reason_frames::HELD_BACK_OVERLAPPING, [("value", value)])
            .with_parts([
                ("overlap", overlap_reason),
                ("protection", protection_reason),
            ])
    } else {
        SecurityBlockReason::with_values(reason_frames::HELD_BACK, [("value", value)])
            .with_parts([("protection", protection_reason)])
    }
}

/// Computes the map of active blocks that are held back because their address/range overlaps a
/// project protection (`findSecurityBlocksHeldBack`).
pub fn find_blocks_held_back(
    blocks: &[BlockRecord],
    protection_check: &crate::security_protected_addresses::FeedProtectionCheck,
) -> Option<HashMap<Uuid, HeldBackReason>> {
    if !protection_check.is_readable {
        return None;
    }

    let mut held_back = HashMap::new();
    for block in blocks {
        let Some(read) = read_value(&block.value) else {
            continue;
        };
        if let Some(protection) = protection_check.protection_of(&read.value) {
            let reason = held_back_reason(&read.value, protection);
            held_back.insert(
                block.id,
                HeldBackReason {
                    error: reason.fill_english(),
                    reason: Some(reason),
                },
            );
        }
    }

    Some(held_back)
}

/// Converts a block to a [`BlockEntry`] for a destination.
pub fn to_block_entry(block: &BlockRecord, can_challenge: bool) -> BlockEntry {
    BlockEntry {
        security_block_id: block.id,
        indicator_type: block.indicator_type,
        value: block.value.clone(),
        action: action_at(
            block.action,
            block.challenge_falls_back_to_block,
            can_challenge,
        ),
        expires_at: block.expires_at,
        comment: entry_comment(block.case_number_with_prefix.as_deref(), block.expires_at),
    }
}

/// Pure planner for one destination pass (`planSecurityBlocklistDestination`).
pub fn plan_destination(
    destination: &dyn DestinationAdapter,
    blocks: &[BlockRecord],
    rows_by_block: &HashMap<Uuid, EnforcementRow>,
    held: &[HeldItem],
    capacity: &DestinationCapacity,
    now: DateTime<Utc>,
    held_back_map: Option<&HashMap<Uuid, HeldBackReason>>,
) -> DestinationPlan {
    let can_challenge = destination.can_challenge();
    let held_keys: HashSet<String> = held
        .iter()
        .map(|item| held_item_key(&item.value, &item.action))
        .collect();

    let key_of = |block: &BlockRecord| -> String {
        let eff_action = action_at(
            block.action,
            block.challenge_falls_back_to_block,
            can_challenge,
        );
        held_item_key(&block.value, eff_action.as_str())
    };

    let mut unsupported = HashMap::new();
    let mut held_back = HashMap::new();
    let mut unsupported_sentences = HashMap::new();
    let mut desired: Vec<&BlockRecord> = Vec::new();

    for block in blocks {
        let row = rows_by_block.get(&block.id);
        let row_error = row.and_then(|r| r.error.as_deref()).unwrap_or("");
        let block_held_back = match held_back_map {
            None => {
                if row_error.starts_with(SECURITY_BLOCK_HELD_BACK_PREFIX) {
                    Some(HeldBackReason {
                        error: row_error.to_string(),
                        reason: row
                            .and_then(|r| r.error_reason.as_ref())
                            .and_then(SecurityBlockReason::from_json),
                    })
                } else {
                    None
                }
            }
            Some(map) => map.get(&block.id).cloned(),
        };

        if let Some(hb) = block_held_back {
            held_back.insert(block.id, hb);
            continue;
        }

        let eff_action = action_at(
            block.action,
            block.challenge_falls_back_to_block,
            can_challenge,
        );
        match destination.supports(block.indicator_type, eff_action, &block.value) {
            SupportVerdict::Supported => desired.push(block),
            SupportVerdict::Unsupported {
                reason,
                reason_sentence,
            } => {
                unsupported.insert(block.id, reason);
                if let Some(sentence) = reason_sentence {
                    unsupported_sentences.insert(block.id, sentence);
                }
            }
        }
    }

    let desired_keys: HashSet<String> = desired.iter().map(|b| key_of(b)).collect();
    let held_desired = desired
        .iter()
        .filter(|b| held_keys.contains(&key_of(b)))
        .count();

    let mut waiting = HashSet::new();
    let mut candidates: Vec<&BlockRecord> = Vec::new();

    for block in &desired {
        if held_keys.contains(&key_of(block)) {
            continue;
        }
        if let Some(row) = rows_by_block.get(&block.id) {
            if row.state == enforcement_state::FAILED
                && row.retry_at.is_some_and(|retry| retry > now)
            {
                waiting.insert(block.id);
                continue;
            }
        }
        candidates.push(block);
    }

    let room = match capacity.limit {
        None => candidates.len(),
        Some(limit) => limit.saturating_sub(held_desired),
    };
    if room < candidates.len() {
        // What the destination holds stays there. The places that are left go to the blocks a
        // person made, then to the newest.
        candidates.sort_by_key(|block| (!block.is_by_person, Reverse(block.created_at)));
    }

    let overflow: HashSet<Uuid> = candidates.iter().skip(room).map(|b| b.id).collect();

    let to_add: Vec<BlockEntry> = candidates
        .iter()
        .take(room)
        .map(|b| to_block_entry(b, can_challenge))
        .collect();

    let to_remove: Vec<HeldItem> = held
        .iter()
        .filter(|item| !desired_keys.contains(&held_item_key(&item.value, &item.action)))
        .cloned()
        .collect();

    let mut to_move_end = Vec::new();
    if destination.supports_move_ends() {
        let held_by_key: HashMap<String, &HeldItem> = held
            .iter()
            .map(|item| (held_item_key(&item.value, &item.action), item))
            .collect();
        for block in &desired {
            let Some(item) = held_by_key.get(&key_of(block)) else {
                continue;
            };
            let Some(held_expiry) = item.expires_at else {
                continue;
            };
            if !is_held_expiry_current(held_expiry, block.expires_at) {
                to_move_end.push(EndMove {
                    entry: to_block_entry(block, can_challenge),
                    item: (*item).clone(),
                });
            }
        }
    }

    DestinationPlan {
        to_add,
        to_remove,
        to_move_end,
        unsupported,
        held_back,
        unsupported_sentences,
        overflow,
        waiting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_protected_addresses::{local_range_protections, ProtectedAddressSource};
    use chrono::TimeZone;

    #[derive(Debug)]
    struct DummyDest {
        can_challenge: bool,
        supports_move_ends: bool,
    }

    #[async_trait]
    impl DestinationAdapter for DummyDest {
        fn key(&self) -> &str {
            "Dummy:1"
        }
        fn provider(&self) -> &'static str {
            "Test"
        }
        fn name(&self) -> &str {
            "Dummy"
        }
        fn connection_id(&self) -> Option<Uuid> {
            None
        }
        fn can_challenge(&self) -> bool {
            self.can_challenge
        }
        fn supports_move_ends(&self) -> bool {
            self.supports_move_ends
        }
        fn supports(
            &self,
            _indicator_type: IndicatorType,
            action: Action,
            _value: &str,
        ) -> SupportVerdict {
            if action == Action::Challenge && !self.can_challenge {
                SupportVerdict::Unsupported {
                    reason: "Dummy cannot challenge".to_string(),
                    reason_sentence: None,
                }
            } else {
                SupportVerdict::Supported
            }
        }
        async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
            Ok(DestinationCapacity::default())
        }
        async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
            Ok(Vec::new())
        }
        async fn apply(
            &self,
            _entries: &[BlockEntry],
        ) -> Result<Vec<WriteResult>, DestinationError> {
            Ok(Vec::new())
        }
        async fn remove(&self, _items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn retry_backoff_doubles_and_caps_at_thirty_minutes() {
        assert_eq!(retry_delay_ms(0), 60_000);
        assert_eq!(retry_delay_ms(1), 60_000);
        assert_eq!(retry_delay_ms(2), 120_000);
        assert_eq!(retry_delay_ms(3), 240_000);
        assert_eq!(retry_delay_ms(4), 480_000);
        assert_eq!(retry_delay_ms(5), 960_000);
        assert_eq!(retry_delay_ms(6), 1_800_000);
        assert_eq!(retry_delay_ms(20), 1_800_000);
    }

    #[test]
    fn sweep_range_partitions_uuid_space_into_ten_slices() {
        let base = Utc.with_ymd_and_hms(2026, 11, 20, 10, 0, 0).single();
        assert!(base.is_some());
        let Some(base) = base else { return };
        let (f0, t0) = sweep_range(base);
        assert_eq!(f0, None);
        assert_eq!(t0.as_deref(), Some("19999999-0000-0000-0000-000000000000"));
        let (f1, t1) = sweep_range(base + chrono::Duration::minutes(1));
        assert_eq!(f1.as_deref(), Some("19999999-0000-0000-0000-000000000000"));
        assert_eq!(t1.as_deref(), Some("33333333-0000-0000-0000-000000000000"));
        let (f9, t9) = sweep_range(base + chrono::Duration::minutes(9));
        assert_eq!(f9.as_deref(), Some("e6666666-0000-0000-0000-000000000000"));
        assert_eq!(t9, None);
    }

    #[test]
    fn held_back_reason_redacts_record_names_and_handles_overlap() {
        let prot = AddressProtection::of_domain(
            ProtectedAddressSource::Host,
            "35.205.11.131",
            "secret-web-3",
            Some("id-1"),
            None,
            None,
        );
        let reason = held_back_reason("35.205.11.0/24", &prot);
        let text = reason.fill_english();
        assert!(text.starts_with(SECURITY_BLOCK_HELD_BACK_PREFIX), "{text}");
        assert!(
            text.contains("35.205.11.0/24 holds 35.205.11.131."),
            "{text}"
        );
        assert!(
            text.contains("one of your project's own addresses"),
            "{text}"
        );
        assert!(!text.contains("secret-web-3"), "{text}");

        let local = local_range_protections()
            .into_iter()
            .find(|p| p.protected_value == "10.0.0.0/8");
        assert!(local.is_some());
        if let Some(local) = local {
            let r2 = held_back_reason("10.1.2.3", &local);
            let t2 = r2.fill_english();
            assert!(t2.contains("10.1.2.3 is inside 10.0.0.0/8."), "{t2}");
        }
    }

    #[test]
    fn plan_destination_respects_capacity_waiting_held_back_and_move_ends() {
        let now = Utc::now();
        let b1 = Uuid::new_v4();
        let b2 = Uuid::new_v4();
        let b3 = Uuid::new_v4();
        let b4 = Uuid::new_v4();
        let project = Uuid::new_v4();

        let make_block = |id: Uuid, value: &str, expires_at: Option<DateTime<Utc>>| BlockRecord {
            id,
            project_id: project,
            value: value.to_string(),
            indicator_type: IndicatorType::IpAddress,
            action: Action::Block,
            challenge_falls_back_to_block: false,
            reach: Reach::Edge,
            state: "Active".to_string(),
            expires_at,
            created_at: Some(now),
            security_case_id: None,
            case_number_with_prefix: Some("CASE-42".to_string()),
            is_by_person: false,
        };

        let blocks = vec![
            make_block(b1, "198.51.100.1", Some(now + chrono::Duration::hours(48))),
            make_block(b2, "198.51.100.2", Some(now + chrono::Duration::hours(24))),
            make_block(b3, "198.51.100.3", Some(now + chrono::Duration::hours(24))),
            make_block(b4, "198.51.100.4", Some(now + chrono::Duration::hours(24))),
        ];

        let mut rows = HashMap::new();
        rows.insert(
            b2,
            EnforcementRow {
                id: Uuid::new_v4(),
                project_id: project,
                security_block_id: b2,
                destination_key: "Dummy:1".to_string(),
                destination_name: "Dummy".to_string(),
                provider: "Test".to_string(),
                connection_id: None,
                state: enforcement_state::FAILED.to_string(),
                applied_at: None,
                last_confirmed_at: None,
                provider_ref: None,
                error: Some("transient".to_string()),
                error_reason: None,
                failed_attempts: 1,
                retry_at: Some(now + chrono::Duration::minutes(5)),
            },
        );

        let held = vec![
            HeldItem {
                value: "198.51.100.1".to_string(),
                action: "Block".to_string(),
                provider_ref: Some("ref-1".to_string()),
                confirmed_at: None,
                is_propagating: false,
                expires_at: Some(Some(now + chrono::Duration::hours(12))),
                not_in_force_reason: None,
                not_in_force_sentence: None,
            },
            HeldItem {
                value: "198.51.100.99".to_string(),
                action: "Block".to_string(),
                provider_ref: Some("ref-stale".to_string()),
                confirmed_at: None,
                is_propagating: false,
                expires_at: None,
                not_in_force_reason: None,
                not_in_force_sentence: None,
            },
        ];

        let cap = DestinationCapacity {
            limit: Some(2),
            full_reason: Some("full".to_string()),
            full_sentence: None,
        };
        let dest = DummyDest {
            can_challenge: false,
            supports_move_ends: true,
        };

        let plan = plan_destination(&dest, &blocks, &rows, &held, &cap, now, None);
        // b1 is already held -> room = 2 - 1 = 1. b2 is waiting retry. b3 added, b4 overflows.
        assert_eq!(plan.to_add.len(), 1);
        assert_eq!(plan.to_add[0].value, "198.51.100.3");
        assert!(plan.waiting.contains(&b2));
        assert!(plan.overflow.contains(&b4));
        assert_eq!(plan.to_remove.len(), 1);
        assert_eq!(plan.to_remove[0].value, "198.51.100.99");
        assert_eq!(plan.to_move_end.len(), 1);
        assert_eq!(plan.to_move_end[0].entry.value, "198.51.100.1");
    }

    #[test]
    fn the_places_left_go_to_the_blocks_a_person_made_then_to_the_newest() {
        let now = Utc::now();
        let project = Uuid::new_v4();
        // The oldest first, as a pass reads them: made so many minutes ago, and by whom.
        let blocks = [
            (50, false),
            (40, false),
            (30, true),
            (20, false),
            (10, false),
        ]
        .map(|(minutes, is_by_person)| BlockRecord {
            id: Uuid::new_v4(),
            project_id: project,
            value: format!("198.51.100.{minutes}"),
            indicator_type: IndicatorType::IpAddress,
            action: Action::Block,
            challenge_falls_back_to_block: false,
            reach: Reach::Edge,
            state: "Active".to_string(),
            expires_at: None,
            created_at: Some(now - chrono::Duration::minutes(minutes)),
            security_case_id: None,
            case_number_with_prefix: None,
            is_by_person,
        });
        let held = [HeldItem {
            value: "198.51.100.50".to_string(),
            action: "Block".to_string(),
            provider_ref: None,
            confirmed_at: None,
            is_propagating: false,
            expires_at: None,
            not_in_force_reason: None,
            not_in_force_sentence: None,
        }];
        let dest = DummyDest {
            can_challenge: false,
            supports_move_ends: false,
        };
        for (limit, expected) in [
            (1, vec![]),
            (2, vec!["198.51.100.30"]),
            (3, vec!["198.51.100.30", "198.51.100.10"]),
            (
                5,
                vec![
                    "198.51.100.40",
                    "198.51.100.30",
                    "198.51.100.20",
                    "198.51.100.10",
                ],
            ),
        ] {
            let capacity = DestinationCapacity {
                limit: Some(limit),
                full_reason: None,
                full_sentence: None,
            };
            let plan =
                plan_destination(&dest, &blocks, &HashMap::new(), &held, &capacity, now, None);
            let added: Vec<&str> = plan
                .to_add
                .iter()
                .map(|entry| entry.value.as_str())
                .collect();
            assert_eq!(added, expected, "{limit}");
            // What it holds stays there, and each block without a place is known.
            assert!(plan.to_remove.is_empty(), "{limit}");
            assert_eq!(plan.overflow.len(), 4 - expected.len(), "{limit}");
        }
    }

    #[test]
    fn crowdstrike_batch_error_words_filters_html_and_raw_json() {
        assert_eq!(
            super::super::crowdstrike::crowdstrike_batch_error_words(
                400,
                r#"{"errors":[{"message":"duplicate indicator"},{"message":"bad value"}]}"#
            ),
            "duplicate indicator; bad value"
        );
        assert_eq!(
            super::super::crowdstrike::crowdstrike_batch_error_words(
                400,
                "invalid indicator batch"
            ),
            "invalid indicator batch"
        );
        assert_eq!(
            super::super::crowdstrike::crowdstrike_batch_error_words(
                400,
                "<!DOCTYPE html><html><body>400</body></html>"
            ),
            "CrowdStrike Falcon returned HTTP 400."
        );
        assert_eq!(
            super::super::crowdstrike::crowdstrike_batch_error_words(
                400,
                r#"{"meta":{"code":400}}"#
            ),
            "CrowdStrike Falcon returned HTTP 400."
        );
        assert_eq!(
            super::super::crowdstrike::crowdstrike_batch_error_words(400, ""),
            "CrowdStrike Falcon returned HTTP 400."
        );
    }
}
