//! The blocklist's rules, as Node's `Common/Types/SecurityBlocklist/SecurityBlock.ts` and
//! `SecurityBlockHolders.ts` hold them: the kinds of value, actions, reaches, states and sources
//! a block has, how a value is written, how wide a range may be, how long a block lasts, which
//! active block already covers a value, and the server's refusals in Node's words.

use super::network_address_block::{self as address_block, AddressFamily, NetworkAddressBlock};
use super::security_block_indicator::{
    self as indicator, HashKind, IndicatorProblem, SECURITY_BLOCK_URL_MAX_LENGTH,
};
use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::js;

/// What a block holds (`SecurityBlockIndicatorType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorType {
    /// One address.
    IpAddress,
    /// A range of addresses.
    IpRange,
    /// A domain.
    Domain,
    /// A URL.
    Url,
    /// A file by its SHA-256 hash.
    FileSha256,
    /// A file by its SHA-1 hash.
    FileSha1,
    /// A file by its MD5 hash.
    FileMd5,
    /// A whole network by its autonomous system number.
    Asn,
}

impl IndicatorType {
    /// The kind as a block keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IpAddress => "IpAddress",
            Self::IpRange => "IpRange",
            Self::Domain => "Domain",
            Self::Url => "Url",
            Self::FileSha256 => "FileSha256",
            Self::FileSha1 => "FileSha1",
            Self::FileMd5 => "FileMd5",
            Self::Asn => "Asn",
        }
    }

    /// Every kind (`SECURITY_BLOCK_INDICATOR_TYPES`).
    pub const ALL: [Self; 8] = [
        Self::IpAddress,
        Self::IpRange,
        Self::Domain,
        Self::Url,
        Self::FileSha256,
        Self::FileSha1,
        Self::FileMd5,
        Self::Asn,
    ];

    /// The kind a block keeps as `name`, if any.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// What a destination does with what a block matches (`SecurityBlockAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Turns it away.
    Block,
    /// Asks for a challenge a person passes and a script does not.
    Challenge,
    /// Blocks a file and quarantines the copies it finds.
    BlockAndQuarantine,
}

impl Action {
    /// The action as a block keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Block => "Block",
            Self::Challenge => "Challenge",
            Self::BlockAndQuarantine => "BlockAndQuarantine",
        }
    }

    /// The action a block keeps as `name`, if any (`isSecurityBlockAction`).
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Block, Self::Challenge, Self::BlockAndQuarantine]
            .into_iter()
            .find(|action| action.as_str() == name)
    }
}

/// Where a block is enforced (`SecurityBlockReach`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// At the edge in front of the app.
    Edge,
    /// On every machine too.
    Everywhere,
}

impl Reach {
    /// The reach as a block keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Edge => "Edge",
            Self::Everywhere => "Everywhere",
        }
    }

    /// Whether a block keeps `name` as a reach (`isSecurityBlockReach`).
    pub fn is_reach(name: &str) -> bool {
        name == Self::Edge.as_str() || name == Self::Everywhere.as_str()
    }
}

/// Where a block stands: `Active` until someone lifts it or its time is up.
pub const STATE_ACTIVE: &str = "Active";
/// A block someone lifted.
pub const STATE_LIFTED: &str = "Lifted";
/// A block whose time was up.
pub const STATE_EXPIRED: &str = "Expired";

/// Who or what made a block (`SecurityBlockSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A person on the Blocklist page.
    Person,
    /// A playbook's step.
    Playbook,
    /// An automatic response policy.
    AutomaticResponse,
    /// OneUptime AI.
    OneUptimeAi,
    /// An API key.
    Api,
}

impl Source {
    /// The source as a block keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Person => "Person",
            Self::Playbook => "Playbook",
            Self::AutomaticResponse => "AutomaticResponse",
            Self::OneUptimeAi => "OneUptimeAi",
            Self::Api => "Api",
        }
    }

    /// The source a block keeps as `name`, if any (`isSecurityBlockSource`).
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Person,
            Self::Playbook,
            Self::AutomaticResponse,
            Self::OneUptimeAi,
            Self::Api,
        ]
        .into_iter()
        .find(|source| source.as_str() == name)
    }
}

/// Whether a block's kind is an address or a range (`isSecurityBlockAddressType`).
pub fn is_address_type(kind: Option<&str>) -> bool {
    matches!(kind, Some("IpAddress" | "IpRange"))
}

/// Whether a block's kind is an address, a range or a network by its ASN
/// (`isSecurityBlockNetworkType`).
pub fn is_network_type(kind: Option<&str>) -> bool {
    matches!(kind, Some("IpAddress" | "IpRange" | "Asn"))
}

/// Whether a block's kind is a file's hash (`isSecurityBlockFileType`).
pub fn is_file_type(kind: Option<&str>) -> bool {
    matches!(kind, Some("FileSha256" | "FileSha1" | "FileMd5"))
}

/// Where a block of this kind is enforced: an address where asked - at the edge unless asked
/// for everywhere - a network by its ASN at the edge, anything else everywhere
/// (`getSecurityBlockReach`).
pub fn reach_of(kind: Option<&str>, reach: Option<&str>) -> Reach {
    if kind == Some(IndicatorType::Asn.as_str()) {
        return Reach::Edge;
    }
    if !is_address_type(kind) {
        return Reach::Everywhere;
    }
    if reach == Some(Reach::Everywhere.as_str()) {
        Reach::Everywhere
    } else {
        Reach::Edge
    }
}

/// Whether a block made to reach `held` already does what one to reach `wanted` would: a block
/// everywhere is a block at the edge too, never the other way round
/// (`doesSecurityBlockReachCover`).
pub fn does_reach_cover(held: Option<&str>, wanted: Reach) -> bool {
    held == Some(Reach::Everywhere.as_str()) || wanted != Reach::Everywhere
}

/// The kind of a file block, by its hash's (`getSecurityBlockFileType`).
pub const fn file_type(kind: HashKind) -> IndicatorType {
    match kind {
        HashKind::Md5 => IndicatorType::FileMd5,
        HashKind::Sha1 => IndicatorType::FileSha1,
        HashKind::Sha256 => IndicatorType::FileSha256,
    }
}

/// An hour, in milliseconds.
const HOUR_IN_MS: i64 = 60 * 60 * 1000;
/// A day, in milliseconds.
const DAY_IN_MS: i64 = 24 * HOUR_IN_MS;

/// The length a block gets when nobody says: a day (`SECURITY_BLOCK_DURATION_IN_MS.OneDay`).
pub const DEFAULT_DURATION_IN_MS: i64 = DAY_IN_MS;

/// The lengths a block is made for (`SecurityBlockDuration`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockDuration {
    /// 1 hour.
    OneHour,
    /// 24 hours.
    OneDay,
    /// 7 days.
    SevenDays,
    /// 30 days.
    ThirtyDays,
    /// Until someone lifts it (`expiresAt = null`).
    UntilLifted,
}

impl BlockDuration {
    /// The default length when nobody says (`SECURITY_BLOCK_DEFAULT_DURATION`).
    pub const DEFAULT: Self = Self::OneDay;

    /// The duration as a block or step stores it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneHour => "OneHour",
            Self::OneDay => "OneDay",
            Self::SevenDays => "SevenDays",
            Self::ThirtyDays => "ThirtyDays",
            Self::UntilLifted => "UntilLifted",
        }
    }

    /// Parses a stored duration name (`isSecurityBlockDuration`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "OneHour" => Some(Self::OneHour),
            "OneDay" => Some(Self::OneDay),
            "SevenDays" => Some(Self::SevenDays),
            "ThirtyDays" => Some(Self::ThirtyDays),
            "UntilLifted" => Some(Self::UntilLifted),
            _ => None,
        }
    }

    /// When a block made at `from` for this duration ends: `None` when it stays until lifted
    /// (`getSecurityBlockExpiry`).
    pub fn expiry_from(self, from: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let ms = match self {
            Self::OneHour => HOUR_IN_MS,
            Self::OneDay => DAY_IN_MS,
            Self::SevenDays => 7 * DAY_IN_MS,
            Self::ThirtyDays => 30 * DAY_IN_MS,
            Self::UntilLifted => return None,
        };
        Some(from + Duration::milliseconds(ms))
    }
}

/// Refusal when a value is neither an IPv4/IPv6 address nor a CIDR range
/// (`SECURITY_BLOCK_MESSAGES.notAnAddress`).
pub const NOT_AN_ADDRESS_MESSAGE: &str = "Enter an IPv4 or IPv6 address, such as 203.0.113.7, or a range written as an address and a length, such as 203.0.113.0/24.";

/// How long a destination confirmation holds (`SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS`).
pub const CONFIRMATION_MAX_AGE_IN_MS: i64 = 10 * 60 * 1000;

/// An enforcement row as the summaries read it (`SecurityBlockEnforcementShape`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementShape {
    /// `Pending`, `Applied`, `Failed`, `Removing`, `Removed`.
    pub state: Option<String>,
    /// Destination name as people read it.
    pub destination_name: Option<String>,
    /// When it was last confirmed holding.
    pub last_confirmed_at: Option<DateTime<Utc>>,
    /// Error reason when not applied.
    pub error: Option<String>,
}

/// One destination where a block is not currently held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotEnforcedAt {
    /// Destination name.
    pub name: String,
    /// Why, when known.
    pub reason: Option<String>,
}

/// A block's enforcement in one line's worth (`SecurityBlockEnforcementSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnforcementSummary {
    /// Whether at least one destination holds it now.
    pub is_enforced: bool,
    /// The destinations that hold it now, by name.
    pub enforced_at: Vec<String>,
    /// The destinations asked to hold it that do not, by name, with why when known.
    pub not_enforced_at: Vec<NotEnforcedAt>,
}

/// Whether one destination holds the block now (`isSecurityBlockEnforcementHolding`): `Applied`
/// and confirmed within [`CONFIRMATION_MAX_AGE_IN_MS`].
pub fn is_enforcement_holding(enforcement: &EnforcementShape, now: DateTime<Utc>) -> bool {
    if enforcement.state.as_deref() != Some("Applied") {
        return false;
    }
    enforcement
        .last_confirmed_at
        .is_some_and(|at| (now - at).num_milliseconds() <= CONFIRMATION_MAX_AGE_IN_MS)
}

/// Summarizes where a block holds and where it does not (`getSecurityBlockEnforcementSummary`).
pub fn enforcement_summary(
    enforcements: &[EnforcementShape],
    now: DateTime<Utc>,
) -> EnforcementSummary {
    let mut enforced_at = Vec::new();
    let mut not_enforced_at = Vec::new();
    for enforcement in enforcements {
        if matches!(enforcement.state.as_deref(), Some("Removed" | "Removing")) {
            continue;
        }
        let name = enforcement
            .destination_name
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();
        if is_enforcement_holding(enforcement, now) {
            enforced_at.push(name);
            continue;
        }
        let reason = enforcement
            .error
            .as_deref()
            .filter(|err| !err.is_empty())
            .map(String::from);
        not_enforced_at.push(NotEnforcedAt { name, reason });
    }
    EnforcementSummary {
        is_enforced: !enforced_at.is_empty(),
        enforced_at,
        not_enforced_at,
    }
}

/// The longest a block that expires may be made or extended for, from now: a year
/// (`SECURITY_BLOCK_LONGEST_EXPIRY_IN_MS`).
pub const LONGEST_EXPIRY_IN_MS: i64 = 366 * DAY_IN_MS;

/// How far in the past an expiry may be and still be read as now
/// (`SECURITY_BLOCK_EXPIRY_CLOCK_SLACK_IN_MS`).
pub const EXPIRY_CLOCK_SLACK_IN_MS: i64 = 60 * 1000;

/// The longest value a block holds (`SECURITY_BLOCK_VALUE_MAX_LENGTH`).
pub const VALUE_MAX_LENGTH: usize = 500;

/// The longest reason, and lift reason, a block keeps (`SECURITY_BLOCK_REASON_MAX_LENGTH`).
pub const REASON_MAX_LENGTH: usize = 500;

/// How long a block was meant to last, as the timeline says it ("24 hours"): hours under two
/// days, days after; `None` for a block with no end (`describeSecurityBlockLength`).
pub fn describe_length(from: DateTime<Utc>, until: Option<DateTime<Utc>>) -> Option<String> {
    let length = (until? - from).num_milliseconds();
    if length <= 0 {
        return Some("a moment".to_string());
    }
    // Lengths are whole milliseconds well inside an f64's exact range, and whole hours and
    // days of them well inside an i64's.
    let hours = js::round(length as f64 / HOUR_IN_MS as f64).max(1.0) as i64;
    if hours < 48 {
        return Some(if hours == 1 {
            "1 hour".to_string()
        } else {
            format!("{hours} hours")
        });
    }
    // Two days at least: Node's "1 day" never comes, as 47.5 hours already rounds to 48.
    let days = js::round(length as f64 / DAY_IN_MS as f64) as i64;
    Some(format!("{days} days"))
}

/// How wide a range a block may cover from anyone: a /24 of IPv4, a /48 of IPv6
/// (`getSecurityBlockLargestPrefix`).
pub const fn largest_prefix(family: AddressFamily) -> u32 {
    match family {
        AddressFamily::V4 => 24,
        AddressFamily::V6 => 48,
    }
}

/// The widest anyone may block: a /8 of IPv4, a /16 of IPv6 (`getSecurityBlockWidestPrefix`).
pub const fn widest_prefix(family: AddressFamily) -> u32 {
    match family {
        AddressFamily::V4 => 8,
        AddressFamily::V6 => 16,
    }
}

/// Anything a block holds, as it is kept (`SecurityBlockIndicatorValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorValue {
    /// What it is.
    pub indicator_type: IndicatorType,
    /// As it is kept.
    pub value: String,
    /// An address or a range: what it covers.
    pub block: Option<NetworkAddressBlock>,
    /// A domain, or a URL's host when that is a domain.
    pub domain: Option<String>,
    /// A URL's host when that is an address.
    pub address: Option<String>,
}

impl IndicatorValue {
    fn of(indicator_type: IndicatorType, value: String) -> Self {
        Self {
            indicator_type,
            value,
            block: None,
            domain: None,
            address: None,
        }
    }
}

/// An address or a range as blocks write it, or `None` (`readSecurityBlockValue`).
pub fn read_value(value: &str) -> Option<IndicatorValue> {
    let block = address_block::parse(value)?;
    let kind = if address_block::is_single_address(&block) {
        IndicatorType::IpAddress
    } else {
        IndicatorType::IpRange
    };
    Some(IndicatorValue {
        value: block.text.clone(),
        block: Some(block),
        ..IndicatorValue::of(kind, String::new())
    })
}

/// The highest autonomous system number there is (`SECURITY_BLOCK_ASN_MAX`).
const ASN_MAX: u64 = 4_294_967_295;

/// A network by its ASN as blocks write it - "AS" and the number, however it was typed - or
/// `None` (`readSecurityBlockAsn`).
pub fn read_asn(value: &str) -> Option<String> {
    let text = js::trim(value);
    let length = js::length(text);
    if !(3..=16).contains(&length) {
        return None;
    }
    let start = js::slice(text, 2);
    if start.to_uppercase() != "AS" {
        return None;
    }
    read_asn_number(js::trim(&text[start.len()..]))
}

/// An ASN written as digits alone in the way blocks write one ("AS14061"); `None` for anything
/// else, AS0 and a number past 32 bits (`readSecurityAsnNumber`).
pub fn read_asn_number(value: &str) -> Option<String> {
    let digits = js::trim(value);
    if digits.is_empty() || digits.len() > 10 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = digits.parse::<u64>().ok()?;
    (1..=ASN_MAX)
        .contains(&number)
        .then(|| format!("AS{number}"))
}

/// What a value is and how it is kept, whatever it is, or `None` when it is none of them: an
/// address or a range first, then a network by its ASN, a file's hash, a URL and a domain
/// (`readSecurityBlockIndicator`).
pub fn read_indicator(value: &str) -> Option<IndicatorValue> {
    if js::trim(value).is_empty() {
        return None;
    }
    if let Some(address) = read_value(value) {
        return Some(address);
    }
    if let Some(asn) = read_asn(value) {
        return Some(IndicatorValue::of(IndicatorType::Asn, asn));
    }
    if let Some(hash) = indicator::read_hash(value) {
        return Some(IndicatorValue::of(file_type(hash.kind), hash.hash));
    }
    if let Some(url) = indicator::read_url(value) {
        if js::length(&url.url) > SECURITY_BLOCK_URL_MAX_LENGTH {
            return None;
        }
        let mut read = IndicatorValue::of(IndicatorType::Url, url.url);
        if url.is_address_host {
            read.address = Some(url.host);
        } else {
            read.domain = Some(url.host);
        }
        return Some(read);
    }
    let domain = indicator::read_domain(value)?;
    Some(IndicatorValue {
        domain: Some(domain.clone()),
        ..IndicatorValue::of(IndicatorType::Domain, domain)
    })
}

/// A value as blocks write it - the key blocks are compared by - or, for text that is none of
/// them, the text trimmed and lower cased (`getSecurityBlockValueKey`).
pub fn value_key(value: &str) -> String {
    read_indicator(value).map_or_else(|| js::trim(value).to_lowercase(), |read| read.value)
}

/// A sentence's `{{key}}`s filled, one key after another (`fillSecurityBlockSentence`).
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    values
        .iter()
        .fold(template.to_string(), |text, (key, value)| {
            text.replace(&format!("{{{{{key}}}}}"), value)
        })
}

/// An empty value (`SECURITY_BLOCK_MESSAGES.enterValue`).
pub const ENTER_VALUE_MESSAGE: &str = "Enter the address, domain, URL or file hash to block.";
/// None of the values a block takes (`notAValue`).
pub const NOT_A_VALUE_MESSAGE: &str = "Enter an IP address or a range, such as 203.0.113.7 or 203.0.113.0/24, a domain such as evil.example, a URL that starts with http:// or https://, or a file's MD5, SHA-1 or SHA-256 hash.";
/// A domain with a wildcard (`wildcardDomain`).
pub const WILDCARD_DOMAIN_MESSAGE: &str = "Enter the domain without *, such as evil.example. Microsoft Defender blocks the names under a domain along with it.";
/// A SHA-512 digest (`unsupportedHash`).
pub const UNSUPPORTED_HASH_MESSAGE: &str = "OneUptime blocks a file by its MD5, SHA-1 or SHA-256 hash, which Microsoft Defender and CrowdStrike match files by. Enter one of those.";
/// A URL of another scheme (`urlScheme`).
pub const URL_SCHEME_MESSAGE: &str =
    "Enter a URL that starts with http:// or https://, or block its domain.";
/// A block kept until lifted, asked for by someone who may not (`untilLiftedTakesAdmin`).
pub const UNTIL_LIFTED_TAKES_ADMIN_MESSAGE: &str = "Only a Security Admin, a Project Admin or a Project Owner can keep a block until someone lifts it. Choose how long it lasts instead.";
/// An expiry in the past (`expiryInThePast`).
pub const EXPIRY_IN_THE_PAST_MESSAGE: &str =
    "The block would end before it starts. Choose when it ends, from now.";
/// An expiry more than a year away (`expiryTooFar`).
pub const EXPIRY_TOO_FAR_MESSAGE: &str = "A block that expires lasts a year at most. Choose an earlier end, or keep it until someone lifts it.";
/// A reason past the longest a block keeps (`reasonTooLong`).
pub const REASON_TOO_LONG_MESSAGE: &str = "A reason is at most 500 characters.";
/// A change of state that is no lift (`liftOnly`).
pub const LIFT_ONLY_MESSAGE: &str =
    "A block ends when someone lifts it or when it expires. To lift it, set its state to Lifted.";
/// A change of what a block blocks (`valueNeverChanges`).
pub const VALUE_NEVER_CHANGES_MESSAGE: &str =
    "What a block blocks never changes. Lift this block and block the other value instead.";
/// A change of a block's action (`actionNeverChanges`).
pub const ACTION_NEVER_CHANGES_MESSAGE: &str = "A block's action never changes. Lift this block and block the value again with the other action.";
/// A change of where a block is enforced (`reachNeverChanges`).
pub const REACH_NEVER_CHANGES_MESSAGE: &str = "Where a block is enforced never changes. Block the address again everywhere: the block at the edge stays until it ends.";
/// An action that is none of a block's (`chooseAction`).
pub const CHOOSE_ACTION_MESSAGE: &str = "Choose Block, Challenge or Block and Quarantine.";
/// A reach that is none of a block's (`SecurityBlockService.normalize`).
pub const CHOOSE_REACH_MESSAGE: &str =
    "Choose where the block is enforced: Edge, or Everywhere for every machine too.";
/// A challenge of what is no address (`challengeOnlyAddresses`).
pub const CHALLENGE_ONLY_ADDRESSES_MESSAGE: &str = "Only an address or a range can be challenged: a challenge is a page a person passes in a browser. Block the domain, URL or file instead.";
/// A challenge everywhere (`challengeOnlyAtTheEdge`).
pub const CHALLENGE_ONLY_AT_THE_EDGE_MESSAGE: &str = "A challenge is answered in a browser at the edge, so an address blocked on every machine is blocked, never challenged. Choose Block.";
/// A quarantine of what is no file (`quarantineOnlyFiles`).
pub const QUARANTINE_ONLY_FILES_MESSAGE: &str =
    "Only a file can be quarantined. Block the address, domain or URL instead.";
/// A delete of a block (`notDeletable`).
pub const NOT_DELETABLE_MESSAGE: &str = "Blocks are kept, so a case and the next block of the address can say it was blocked before. Lift the block instead.";
/// A block with no project (`SecurityBlockService.normalize`).
pub const NEEDS_A_PROJECT_MESSAGE: &str = "A block needs a project.";

/// A URL past the longest a block holds (`urlTooLong`).
pub fn url_too_long_message(max: &str) -> String {
    fill(
        "A URL on the blocklist is at most {{max}} characters. Block a shorter URL, or its domain.",
        &[("max", max)],
    )
}

/// A range wider than the largest, from someone who may not (`tooWide`).
pub fn too_wide_message(value: &str, largest: &str) -> String {
    fill(
        "{{value}} is wider than a {{largest}}, which would block whole networks. Block single addresses or a narrower range, or ask a Security Admin to block it.",
        &[("value", value), ("largest", largest)],
    )
}

/// A range wider than anyone may block (`widerThanAnyone`).
pub fn wider_than_anyone_message(value: &str, widest: &str) -> String {
    fill(
        "{{value}} is wider than a {{widest}}, the widest range OneUptime blocks. Block a narrower range.",
        &[("value", value), ("widest", widest)],
    )
}

/// A change of a block that has ended (`notActive`).
pub fn not_active_message(value: &str, state: &str) -> String {
    if state == STATE_EXPIRED {
        format!("The block on {value} has expired, so it cannot be changed. Block {value} again to block it once more.")
    } else {
        format!("The block on {value} was lifted, so it cannot be changed. Block {value} again to block it once more.")
    }
}

/// A value an active block covers already, naming the range that covers it when it is another
/// (`alreadyBlocked`).
pub fn already_blocked_message(value: &str, by: &str) -> String {
    if by == value {
        fill("{{value}} is already blocked.", &[("value", value)])
    } else {
        fill(
            "{{value}} is already blocked: {{by}} covers it.",
            &[("value", value), ("by", by)],
        )
    }
}

/// What would protect a value could not be read: of an address whether it is the project's
/// own, of anything else whether it is protected (`checkFailed`).
pub fn check_failed_message(value: &str) -> String {
    let template = if read_value(value).is_some() {
        "OneUptime could not check whether {{value}} is one of your own addresses, so it did not block it. Try again in a minute."
    } else {
        "OneUptime could not check whether {{value}} is protected, so it did not block it. Try again in a minute."
    };
    fill(template, &[("value", value)])
}

/// A whole network, for someone who may not block past the largest range (`asnTakesAdmin`).
pub fn asn_takes_admin_message(value: &str) -> String {
    fill(
        "{{value}} is a whole network, and blocking or challenging it reaches everyone it serves. Only a Security Admin, a Project Admin or a Project Owner can do it.",
        &[("value", value)],
    )
}

/// A whole network, whose addresses OneUptime cannot check (`asnUnchecked`).
pub fn asn_unchecked_message(value: &str) -> String {
    fill(
        "OneUptime cannot tell whether {{value}} holds your own servers or your users, so it did not block it. Challenge it from Campaigns, where a Security Admin can do it knowingly.",
        &[("value", value)],
    )
}

/// What is wrong with blocking a value of this kind with this action where it is enforced, or
/// `None`: a challenge is for an address, a range or a network at the edge, and quarantine for a
/// file (`getSecurityBlockActionProblem`).
pub fn action_problem(kind: IndicatorType, action: Action, reach: Reach) -> Option<&'static str> {
    match action {
        Action::Challenge if !is_network_type(Some(kind.as_str())) => {
            Some(CHALLENGE_ONLY_ADDRESSES_MESSAGE)
        }
        Action::Challenge if reach == Reach::Everywhere => Some(CHALLENGE_ONLY_AT_THE_EDGE_MESSAGE),
        Action::BlockAndQuarantine if !is_file_type(Some(kind.as_str())) => {
            Some(QUARANTINE_ONLY_FILES_MESSAGE)
        }
        _ => None,
    }
}

/// A value someone wants to block, as it would be kept, or what is wrong with it in Node's words
/// (`getSecurityBlockValueProblem`, with the value it read): missing; none of the values a block
/// takes, and why when that is worth saying; a network by its ASN, or a range wider than the
/// largest, from someone who may not (`may_block_wide_ranges`); a range wider than the widest.
pub fn checked_value(
    value: Option<&str>,
    may_block_wide_ranges: bool,
) -> Result<IndicatorValue, String> {
    let text = value.map_or("", js::trim);
    if text.is_empty() {
        return Err(ENTER_VALUE_MESSAGE.to_string());
    }
    // Twice the longest value: a URL a little long is told so, a page of text is not a value.
    if js::length(text) > VALUE_MAX_LENGTH * 2 {
        return Err(NOT_A_VALUE_MESSAGE.to_string());
    }
    match indicator::indicator_problem(text) {
        Some(IndicatorProblem::Wildcard) => return Err(WILDCARD_DOMAIN_MESSAGE.to_string()),
        Some(IndicatorProblem::UnsupportedHash) => return Err(UNSUPPORTED_HASH_MESSAGE.to_string()),
        Some(IndicatorProblem::UrlTooLong) => {
            return Err(url_too_long_message(
                &SECURITY_BLOCK_URL_MAX_LENGTH.to_string(),
            ))
        }
        Some(IndicatorProblem::UrlScheme) => return Err(URL_SCHEME_MESSAGE.to_string()),
        None => {}
    }
    let read = read_indicator(text).ok_or_else(|| NOT_A_VALUE_MESSAGE.to_string())?;
    // A whole network by its ASN is wider than any range.
    if read.indicator_type == IndicatorType::Asn && !may_block_wide_ranges {
        return Err(asn_takes_admin_message(&read.value));
    }
    if let Some(block) = &read.block {
        let widest = widest_prefix(block.family);
        if block.prefix_length < widest {
            return Err(wider_than_anyone_message(
                &read.value,
                &format!("/{widest}"),
            ));
        }
        let largest = largest_prefix(block.family);
        if block.prefix_length < largest && !may_block_wide_ranges {
            return Err(too_wide_message(&read.value, &format!("/{largest}")));
        }
    }
    Ok(read)
}

/// What is wrong with an expiry a request sent, or `None`: in the past beyond a browser's clock
/// running behind, or more than a year away; `None` for `expires_at` is a date that could not be
/// read, which Node's `getTime()` gives as `NaN` (`getSecurityBlockExpiryProblem`).
pub fn expiry_problem(
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<&'static str> {
    let Some(at) = expires_at else {
        return Some(EXPIRY_IN_THE_PAST_MESSAGE);
    };
    if at <= now - Duration::milliseconds(EXPIRY_CLOCK_SLACK_IN_MS) {
        return Some(EXPIRY_IN_THE_PAST_MESSAGE);
    }
    (at > now + Duration::milliseconds(LONGEST_EXPIRY_IN_MS)).then_some(EXPIRY_TOO_FAR_MESSAGE)
}

/// A block as the covering rule reads it (`SecurityBlockCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Its value.
    pub value: String,
    /// Where it is enforced; a block written before reach was kept is at the edge.
    pub reach: Option<String>,
}

/// Which of the active blocks already covers a value, if any: one of the same value, else - for
/// an address - the narrowest range that holds it, only where it is enforced
/// (`findCoveringSecurityBlock`).
pub fn find_covering(
    value: &IndicatorValue,
    candidates: &[Candidate],
    reach: Reach,
) -> Option<usize> {
    let mut best = None;
    let mut best_prefix = None;
    for (index, candidate) in candidates.iter().enumerate() {
        if !does_reach_cover(candidate.reach.as_deref(), reach) {
            continue;
        }
        let Some(block) = &value.block else {
            if value_key(&candidate.value) == value.value {
                return Some(index);
            }
            continue;
        };
        let Some(range) = address_block::parse(&candidate.value) else {
            continue;
        };
        if range.text == value.value {
            return Some(index);
        }
        if best_prefix.is_none_or(|prefix| range.prefix_length > prefix)
            && address_block::contains_block(&range, block)
        {
            best = Some(index);
            best_prefix = Some(range.prefix_length);
        }
    }
    best
}

/// Whether a block is still in force at `now`: `Active`, and not past its expiry; `expires_at`
/// is `None` for no end, `Some(None)` for one that could not be read (`isSecurityBlockInForce`).
pub fn is_in_force(
    state: Option<&str>,
    expires_at: Option<Option<DateTime<Utc>>>,
    now: DateTime<Utc>,
) -> bool {
    if state != Some(STATE_ACTIVE) {
        return false;
    }
    match expires_at {
        None => true,
        Some(at) => at.is_some_and(|at| at > now),
    }
}

/// Whether a destination is asked to hold a block: one that is not an endpoint product holds
/// every block; an endpoint product only a block everywhere (`isSecurityBlockForDestination`).
pub fn is_for_destination(
    enforces_on_every_machine: bool,
    kind: Option<&str>,
    reach: Option<&str>,
) -> bool {
    !enforces_on_every_machine || reach_of(kind, reach) == Reach::Everywhere
}

/// Why a block of this kind is refused when nothing the project connected could hold it, in
/// Node's words; `None` for an address at the edge (`getSecurityBlockUnheldMessage`).
pub fn unheld_message(kind: IndicatorType, action: Action, reach: Reach) -> Option<&'static str> {
    Some(match kind {
        IndicatorType::Asn => "Nothing you have connected blocks or challenges a network by its ASN. Turn on Block Addresses on your Cloudflare connection, or challenge one of the network's ranges instead.",
        IndicatorType::IpAddress | IndicatorType::IpRange => {
            if reach != Reach::Everywhere {
                return None;
            }
            "Nothing you have connected blocks an address on every machine. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection, or block the address at the edge."
        }
        IndicatorType::FileSha256 | IndicatorType::FileSha1 | IndicatorType::FileMd5
            if action == Action::BlockAndQuarantine =>
        {
            "Nothing you have connected quarantines files. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection, or block the file without quarantining it."
        }
        IndicatorType::FileSha1 => "Nothing you have connected blocks a file by its SHA-1 hash. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection, or block the file by its SHA-256 or MD5 hash.",
        IndicatorType::FileSha256 | IndicatorType::FileMd5 => "Nothing you have connected blocks files. Turn on blocking on your Microsoft Defender XDR or CrowdStrike Falcon connection.",
        IndicatorType::Url => "Nothing you have connected blocks URLs. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection.",
        IndicatorType::Domain => "Nothing you have connected blocks domains. Turn on Block domains, addresses and files with Defender on your Microsoft Defender XDR connection.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn read(value: &str) -> Result<IndicatorValue, String> {
        read_indicator(value).ok_or(format!("{value} is a value"))
    }

    fn candidates(values: &[&str]) -> Vec<Candidate> {
        values
            .iter()
            .map(|value| Candidate {
                value: (*value).to_string(),
                reach: None,
            })
            .collect()
    }

    #[test]
    fn every_kind_action_reach_and_source_is_named_as_node_names_it() {
        for kind in IndicatorType::ALL {
            assert_eq!(IndicatorType::from_name(kind.as_str()), Some(kind));
        }
        assert_eq!(IndicatorType::from_name("Hostname"), None);
        for action in [Action::Block, Action::Challenge, Action::BlockAndQuarantine] {
            assert_eq!(Action::from_name(action.as_str()), Some(action));
        }
        assert_eq!(Action::from_name("Ban"), None);
        assert!(Reach::is_reach("Edge") && Reach::is_reach("Everywhere"));
        assert!(!Reach::is_reach("Machines"));
        for source in [
            Source::Person,
            Source::Playbook,
            Source::AutomaticResponse,
            Source::OneUptimeAi,
            Source::Api,
        ] {
            assert_eq!(Source::from_name(source.as_str()), Some(source));
        }
        assert_eq!(Source::from_name("Robot"), None);
        assert!(is_address_type(Some("IpRange")) && !is_address_type(Some("Domain")));
        assert!(!is_address_type(None));
        assert!(is_file_type(Some("FileMd5")) && !is_file_type(Some("Url")));
        assert_eq!(file_type(HashKind::Md5), IndicatorType::FileMd5);
        assert_eq!(file_type(HashKind::Sha1), IndicatorType::FileSha1);
        assert_eq!(file_type(HashKind::Sha256), IndicatorType::FileSha256);
    }

    #[test]
    fn an_address_where_asked_a_network_at_the_edge_anything_else_everywhere() {
        assert_eq!(reach_of(Some("IpAddress"), None), Reach::Edge);
        assert_eq!(
            reach_of(Some("IpRange"), Some("Everywhere")),
            Reach::Everywhere
        );
        assert_eq!(reach_of(Some("IpAddress"), Some("Machines")), Reach::Edge);
        assert_eq!(reach_of(Some("Asn"), Some("Everywhere")), Reach::Edge);
        assert_eq!(reach_of(Some("Domain"), Some("Edge")), Reach::Everywhere);
        assert_eq!(reach_of(None, None), Reach::Everywhere);
        assert!(does_reach_cover(Some("Everywhere"), Reach::Everywhere));
        assert!(does_reach_cover(None, Reach::Edge));
        assert!(!does_reach_cover(Some("Edge"), Reach::Everywhere));
        assert!(is_for_destination(false, Some("IpAddress"), None));
        assert!(!is_for_destination(true, Some("IpAddress"), Some("Edge")));
        assert!(is_for_destination(true, Some("Url"), None));
    }

    #[test]
    fn each_value_is_kept_one_way() -> Result<(), String> {
        assert_eq!(read(" 35.205.11.131 ")?.value, "35.205.11.131");
        assert_eq!(read("2001:DB8:0:0:0:0:0:7")?.value, "2001:db8::7");
        assert_eq!(
            read("2001:DB8::7")?.indicator_type,
            IndicatorType::IpAddress
        );
        assert_eq!(read("::ffff:35.205.11.131")?.value, "35.205.11.131");
        let range = read("35.205.11.77/24")?;
        assert_eq!(range.value, "35.205.11.0/24");
        assert_eq!(range.indicator_type, IndicatorType::IpRange);
        assert_eq!(read("2001:DB8:0:1::5/48")?.value, "2001:db8::/48");
        assert_eq!(
            read("as14061")?,
            IndicatorValue::of(IndicatorType::Asn, "AS14061".into())
        );
        assert_eq!(read("AS 014061")?.value, "AS14061");
        assert_eq!(read("aſ14061")?.value, "AS14061");
        assert_eq!(read("AS4294967295")?.value, "AS4294967295");
        for refused in [
            "AS0",
            "AS4294967296",
            "AS",
            "14061",
            "AS-1",
            "AS12345678901234",
            "ASx1",
        ] {
            assert_eq!(read_asn(refused), None, "{refused}");
        }
        assert_eq!(read_asn_number("12345678901"), None);
        let hash = read("44D88612FEA8A8F36DE82E1278ABB02F")?;
        assert_eq!(hash.indicator_type, IndicatorType::FileMd5);
        assert_eq!(hash.value, "44d88612fea8a8f36de82e1278abb02f");
        let url = read("HTTPS://Evil.Example/Login")?;
        assert_eq!(url.indicator_type, IndicatorType::Url);
        assert_eq!(url.value, "https://evil.example/Login");
        assert_eq!(url.domain.as_deref(), Some("evil.example"));
        let address_url = read("http://198.51.100.7/x")?;
        assert_eq!(address_url.address.as_deref(), Some("198.51.100.7"));
        assert_eq!(address_url.domain, None);
        let domain = read("Evil.Example.")?;
        assert_eq!(domain.indicator_type, IndicatorType::Domain);
        assert_eq!(domain.domain.as_deref(), Some("evil.example"));
        let long = format!("https://evil.example/{}", "a".repeat(500));
        assert_eq!(read_indicator(&long), None);
        assert_eq!(read_indicator("  "), None);
        assert_eq!(read_indicator("not a thing"), None);
        assert_eq!(value_key(" Evil.Example "), "evil.example");
        assert_eq!(value_key(" Not A Thing "), "not a thing");
        Ok(())
    }

    #[test]
    fn what_is_wrong_with_a_value_is_said_in_nodes_words() {
        let problem = |value: &str, may: bool| checked_value(Some(value), may).err();
        assert_eq!(
            checked_value(None, false).err().as_deref(),
            Some(ENTER_VALUE_MESSAGE)
        );
        assert_eq!(problem("  ", false).as_deref(), Some(ENTER_VALUE_MESSAGE));
        assert_eq!(
            problem("not a value", true).as_deref(),
            Some(NOT_A_VALUE_MESSAGE)
        );
        assert_eq!(
            problem(&"1".repeat(1001), true).as_deref(),
            Some(NOT_A_VALUE_MESSAGE)
        );
        for value in [
            "evil.example.com",
            "https://evil.example/login",
            "44d88612fea8a8f36de82e1278abb02f",
            "3395856ce81f2b7382dee72602f798b642f14140",
            "275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f",
            "35.205.11.0/24",
            "2001:db8::/48",
        ] {
            assert_eq!(problem(value, false), None, "{value}");
        }
        assert_eq!(
            problem("*.evil.example", false).as_deref(),
            Some(WILDCARD_DOMAIN_MESSAGE)
        );
        assert_eq!(
            problem(&"ab".repeat(64), false).as_deref(),
            Some(UNSUPPORTED_HASH_MESSAGE)
        );
        assert_eq!(
            problem(&format!("https://evil.example/{}", "a".repeat(500)), false).as_deref(),
            Some("A URL on the blocklist is at most 500 characters. Block a shorter URL, or its domain.")
        );
        assert_eq!(
            problem("ftp://evil.example/payload", false).as_deref(),
            Some(URL_SCHEME_MESSAGE)
        );
        assert_eq!(
            problem("34.0.0.0/7", true).as_deref(),
            Some("34.0.0.0/7 is wider than a /8, the widest range OneUptime blocks. Block a narrower range.")
        );
        assert_eq!(
            problem("2001::/15", true).as_deref(),
            Some("2000::/15 is wider than a /16, the widest range OneUptime blocks. Block a narrower range.")
        );
        assert_eq!(
            problem("35.205.0.0/16", false).as_deref(),
            Some("35.205.0.0/16 is wider than a /24, which would block whole networks. Block single addresses or a narrower range, or ask a Security Admin to block it.")
        );
        assert_eq!(
            problem("2001:db8::/47", false).as_deref(),
            Some("2001:db8::/47 is wider than a /48, which would block whole networks. Block single addresses or a narrower range, or ask a Security Admin to block it.")
        );
        assert_eq!(problem("35.0.0.0/8", true), None);
        assert_eq!(problem("2001::/16", true), None);
        assert_eq!(
            problem("AS14061", false).as_deref(),
            Some("AS14061 is a whole network, and blocking or challenging it reaches everyone it serves. Only a Security Admin, a Project Admin or a Project Owner can do it.")
        );
        assert_eq!(problem("AS14061", true), None);
    }

    #[test]
    fn a_challenge_is_for_a_network_at_the_edge_and_quarantine_for_a_file() {
        use IndicatorType::{Asn, Domain, FileSha256, IpAddress};
        assert_eq!(
            action_problem(Domain, Action::Challenge, Reach::Everywhere),
            Some(CHALLENGE_ONLY_ADDRESSES_MESSAGE)
        );
        assert_eq!(
            action_problem(IpAddress, Action::Challenge, Reach::Everywhere),
            Some(CHALLENGE_ONLY_AT_THE_EDGE_MESSAGE)
        );
        assert_eq!(action_problem(Asn, Action::Challenge, Reach::Edge), None);
        assert_eq!(
            action_problem(IpAddress, Action::BlockAndQuarantine, Reach::Edge),
            Some(QUARANTINE_ONLY_FILES_MESSAGE)
        );
        assert_eq!(
            action_problem(FileSha256, Action::BlockAndQuarantine, Reach::Everywhere),
            None
        );
        assert_eq!(
            action_problem(Domain, Action::Block, Reach::Everywhere),
            None
        );
    }

    #[test]
    fn an_expiry_is_from_now_to_a_year_away() {
        let now = now();
        let at = |ms: i64| Some(now + Duration::milliseconds(ms));
        assert_eq!(
            expiry_problem(at(-EXPIRY_CLOCK_SLACK_IN_MS), now),
            Some(EXPIRY_IN_THE_PAST_MESSAGE)
        );
        assert_eq!(
            expiry_problem(at(-EXPIRY_CLOCK_SLACK_IN_MS + 1000), now),
            None
        );
        assert_eq!(expiry_problem(None, now), Some(EXPIRY_IN_THE_PAST_MESSAGE));
        assert_eq!(expiry_problem(at(LONGEST_EXPIRY_IN_MS), now), None);
        assert_eq!(
            expiry_problem(at(LONGEST_EXPIRY_IN_MS + 1), now),
            Some(EXPIRY_TOO_FAR_MESSAGE)
        );
        assert_eq!(expiry_problem(at(30 * DAY_IN_MS), now), None);
    }

    #[test]
    fn a_length_is_said_in_hours_then_days() {
        let now = now();
        let length = |ms: i64| describe_length(now, Some(now + Duration::milliseconds(ms)));
        assert_eq!(length(HOUR_IN_MS).as_deref(), Some("1 hour"));
        assert_eq!(length(60 * 1000).as_deref(), Some("1 hour"));
        assert_eq!(length(24 * HOUR_IN_MS).as_deref(), Some("24 hours"));
        assert_eq!(length(48 * HOUR_IN_MS).as_deref(), Some("2 days"));
        assert_eq!(length(36 * HOUR_IN_MS + 1).as_deref(), Some("36 hours"));
        assert_eq!(length(7 * DAY_IN_MS).as_deref(), Some("7 days"));
        assert_eq!(length(30 * DAY_IN_MS).as_deref(), Some("30 days"));
        assert_eq!(describe_length(now, None), None);
        assert_eq!(length(0).as_deref(), Some("a moment"));
    }

    #[test]
    fn the_block_that_covers_a_value_is_the_same_value_or_the_narrowest_range() -> Result<(), String>
    {
        let blocks = candidates(&[
            "35.205.0.0/16",
            "35.205.11.0/24",
            "203.0.113.7",
            "2001:db8::/48",
            "not an address",
        ]);
        let covering = |value: &str| -> Result<Option<usize>, String> {
            Ok(find_covering(&read(value)?, &blocks, Reach::Edge))
        };
        assert_eq!(covering("203.0.113.7/32")?, Some(2));
        assert_eq!(covering("35.205.11.9/24")?, Some(1));
        assert_eq!(covering("35.205.11.131")?, Some(1));
        assert_eq!(covering("35.205.40.1")?, Some(0));
        assert_eq!(covering("35.205.11.128/25")?, Some(1));
        assert_eq!(covering("2001:db8::99")?, Some(3));
        assert_eq!(covering("35.204.0.0/15")?, None);
        assert_eq!(covering("198.51.100.4")?, None);
        assert_eq!(
            find_covering(
                &read("35.205.11.131")?,
                &candidates(&["::/16", "2001:db8::/48"]),
                Reach::Edge
            ),
            None
        );
        let domains = candidates(&["Evil.Example", "203.0.113.0/24"]);
        assert_eq!(
            find_covering(&read("evil.example")?, &domains, Reach::Everywhere),
            None
        );
        let everywhere = vec![Candidate {
            value: "evil.example".into(),
            reach: Some("Everywhere".into()),
        }];
        assert_eq!(
            find_covering(&read("evil.example")?, &everywhere, Reach::Everywhere),
            Some(0)
        );
        assert_eq!(
            find_covering(&read("other.example")?, &everywhere, Reach::Everywhere),
            None
        );
        Ok(())
    }

    #[test]
    fn an_active_block_is_in_force_until_its_expiry() {
        let now = now();
        let later = now + Duration::hours(1);
        let earlier = now - Duration::hours(1);
        assert!(is_in_force(Some("Active"), None, now));
        assert!(is_in_force(Some("Active"), Some(Some(later)), now));
        assert!(!is_in_force(Some("Active"), Some(Some(earlier)), now));
        assert!(!is_in_force(Some("Active"), Some(None), now));
        assert!(!is_in_force(Some("Lifted"), None, now));
        assert!(!is_in_force(None, None, now));
    }

    #[test]
    fn the_sentences_are_filled_in_english() {
        assert_eq!(
            already_blocked_message("35.205.11.131", "35.205.11.131"),
            "35.205.11.131 is already blocked."
        );
        assert_eq!(
            already_blocked_message("35.205.11.131", "35.205.11.0/24"),
            "35.205.11.131 is already blocked: 35.205.11.0/24 covers it."
        );
        assert_eq!(
            check_failed_message("35.205.11.131"),
            "OneUptime could not check whether 35.205.11.131 is one of your own addresses, so it did not block it. Try again in a minute."
        );
        assert_eq!(
            check_failed_message("evil.example"),
            "OneUptime could not check whether evil.example is protected, so it did not block it. Try again in a minute."
        );
        assert_eq!(
            asn_unchecked_message("AS14061"),
            "OneUptime cannot tell whether AS14061 holds your own servers or your users, so it did not block it. Challenge it from Campaigns, where a Security Admin can do it knowingly."
        );
        assert_eq!(
            not_active_message("35.205.11.131", "Expired"),
            "The block on 35.205.11.131 has expired, so it cannot be changed. Block 35.205.11.131 again to block it once more."
        );
        assert_eq!(
            not_active_message("35.205.11.131", "Lifted"),
            "The block on 35.205.11.131 was lifted, so it cannot be changed. Block 35.205.11.131 again to block it once more."
        );
    }

    #[test]
    fn what_nothing_connected_could_hold_says_what_to_turn_on() {
        use IndicatorType::{Asn, Domain, FileMd5, FileSha1, FileSha256, IpAddress, IpRange, Url};
        let unheld = |kind, action, reach| unheld_message(kind, action, reach).unwrap_or_default();
        assert!(unheld(Asn, Action::Challenge, Reach::Edge).contains("network by its ASN"));
        assert_eq!(unheld_message(IpAddress, Action::Block, Reach::Edge), None);
        assert!(unheld(IpRange, Action::Block, Reach::Everywhere)
            .contains("an address on every machine"));
        assert!(
            unheld(FileSha1, Action::BlockAndQuarantine, Reach::Everywhere)
                .contains("quarantines files")
        );
        assert!(unheld(FileSha1, Action::Block, Reach::Everywhere).contains("SHA-1 hash"));
        assert!(unheld(FileSha256, Action::Block, Reach::Everywhere)
            .starts_with("Nothing you have connected blocks files."));
        assert!(unheld(FileMd5, Action::Block, Reach::Everywhere)
            .starts_with("Nothing you have connected blocks files."));
        assert!(unheld(Url, Action::Block, Reach::Everywhere).contains("blocks URLs"));
        assert!(unheld(Domain, Action::Block, Reach::Everywhere).contains("blocks domains"));
    }
}
