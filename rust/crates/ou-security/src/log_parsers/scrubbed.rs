//! An address or a user a scrub rule hid (`ScrubbedAddress.ts`, `ScrubbedUser.ts`).
//!
//! The scan reads logs after ingest's scrub rules ran, so where a rule hid an address or a
//! user the line holds what the rule left: `[REDACTED]`, a mask, or a Hash rule's token. An
//! event names no address there, and no user for Redact or a mask (a token stays the user);
//! its attributes say a scrub rule hid it, with what the rule left, so the scan can look a
//! token up in its vault.

use serde_json::{Map, Value};

use super::js::{is_ascii_digits, js_len, js_lower, js_trim};
use super::log_line::cut_text;
use crate::normalized_event::NormalizedEvent;

/// What a scrub rule leaves in place of what it hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubbedAddressKind {
    /// Redact: `[REDACTED]`.
    Redacted,
    /// Mask: no digit of the address, its shape at most.
    Masked,
    /// Hash: the rule's token for the address.
    Hashed,
}

impl ScrubbedAddressKind {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            ScrubbedAddressKind::Redacted => "redacted",
            ScrubbedAddressKind::Masked => "masked",
            ScrubbedAddressKind::Hashed => "hashed",
        }
    }
}

/// Where in a record a scrub rule hid the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubbedAddressPlace {
    /// A log line's text.
    LogBody,
    /// A log record's attributes.
    LogAttributes,
    /// A span's attributes.
    SpanAttributes,
}

impl ScrubbedAddressPlace {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            ScrubbedAddressPlace::LogBody => "log-body",
            ScrubbedAddressPlace::LogAttributes => "log-attributes",
            ScrubbedAddressPlace::SpanAttributes => "span-attributes",
        }
    }

    fn from_str(text: &str) -> Option<Self> {
        match text {
            "log-body" => Some(ScrubbedAddressPlace::LogBody),
            "log-attributes" => Some(ScrubbedAddressPlace::LogAttributes),
            "span-attributes" => Some(ScrubbedAddressPlace::SpanAttributes),
            _ => None,
        }
    }
}

/// The rules of a place's record (`ScrubbedAddressSignal`): log rules for a log line, trace
/// rules for a span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubbedAddressSignal {
    /// Log scrub rules.
    Log,
    /// Trace scrub rules.
    Trace,
}

impl ScrubbedAddressSignal {
    /// Node's value (`"log"` or `"trace"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Trace => "trace",
        }
    }
}

/// `getSignalOfScrubbedAddressPlace`.
pub fn get_signal_of_scrubbed_address_place(place: ScrubbedAddressPlace) -> ScrubbedAddressSignal {
    if place == ScrubbedAddressPlace::SpanAttributes {
        ScrubbedAddressSignal::Trace
    } else {
        ScrubbedAddressSignal::Log
    }
}

/// What a rule left where an address was, in the one spelling the scan resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubbedAddress {
    /// Which kind of rule left it.
    pub kind: ScrubbedAddressKind,
    /// What it left: `[REDACTED]`, the mask, or the token.
    pub value: String,
}

/// Which of an event's addresses a rule hid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubbedAddressRole {
    /// `principalIp`.
    Principal,
    /// `targetIp`.
    Target,
}

/// Both address roles, in Node's order (`SCRUBBED_ADDRESS_ROLES`).
pub const SCRUBBED_ADDRESS_ROLES: [ScrubbedAddressRole; 2] =
    [ScrubbedAddressRole::Principal, ScrubbedAddressRole::Target];

/// The attributes one address's marker is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrubbedAddressMarkerKeys {
    /// That a scrub rule hid it.
    pub hidden: &'static str,
    /// What the rule left.
    pub scrubbed: &'static str,
    /// Where in the record.
    pub scrubbed_in: &'static str,
    /// The project's rule that explains it, by its id.
    pub rule_id: &'static str,
    /// And by its name.
    pub rule: &'static str,
}

/// `SCRUBBED_ADDRESS_ATTRIBUTES`: the principal's are the request attributes, the target's its own.
pub fn scrubbed_address_attributes(role: ScrubbedAddressRole) -> ScrubbedAddressMarkerKeys {
    match role {
        ScrubbedAddressRole::Principal => ScrubbedAddressMarkerKeys {
            hidden: "oneuptime.request.client_address_hidden",
            scrubbed: "oneuptime.request.client_address_scrubbed",
            scrubbed_in: "oneuptime.request.client_address_scrubbed_in",
            rule_id: "oneuptime.request.client_address_scrub_rule_id",
            rule: "oneuptime.request.client_address_scrub_rule",
        },
        ScrubbedAddressRole::Target => ScrubbedAddressMarkerKeys {
            hidden: "oneuptime.target_address_hidden",
            scrubbed: "oneuptime.target_address_scrubbed",
            scrubbed_in: "oneuptime.target_address_scrubbed_in",
            rule_id: "oneuptime.target_address_scrub_rule_id",
            rule: "oneuptime.target_address_scrub_rule",
        },
    }
}

/// The value of the marker's "hidden" attribute.
pub const CLIENT_ADDRESS_HIDDEN_BY_SCRUB_RULE: &str = "scrub-rule";

/// What Redact leaves.
pub const SCRUB_REDACTED_VALUE: &str = "[REDACTED]";

/// The longest text read as an address a rule hid.
pub const MAX_SCRUBBED_ADDRESS_LENGTH: usize = 128;

const MASK_CHARACTERS: &str = "*.:0123456789abcdefABCDEF";

const IPV4_MAPPED_PREFIX: &str = "::ffff:";

const SCRUB_HASH_TOKEN_PREFIX: &str = "[HASHED:";

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

/// Whether a token of `hex_length` lowercase hex characters starts at `start`.
fn is_hash_token_at(text: &str, start: usize, hex_length: usize) -> bool {
    let bytes = text.as_bytes();
    let hex_start = start + SCRUB_HASH_TOKEN_PREFIX.len();
    let hex_end = hex_start + hex_length;

    bytes.get(start..hex_start) == Some(SCRUB_HASH_TOKEN_PREFIX.as_bytes())
        && bytes.get(hex_end) == Some(&b']')
        && bytes
            .get(hex_start..hex_end)
            .is_some_and(|hex| hex.iter().copied().all(is_lower_hex))
}

/// `isScrubHashToken`: the whole text is a Hash rule's token, of 16 hex characters or the older 8.
pub fn is_scrub_hash_token(text: &str) -> bool {
    (text.len() == SCRUB_HASH_TOKEN_PREFIX.len() + 17 && is_hash_token_at(text, 0, 16))
        || (text.len() == SCRUB_HASH_TOKEN_PREFIX.len() + 9 && is_hash_token_at(text, 0, 8))
}

/// Whether `text` is a Hash rule's token of today's form (`[HASHED:` and 16 lowercase hex
/// characters, `SCRUB_HASH_TOKEN_PATTERN`).
pub fn is_current_scrub_hash_token(text: &str) -> bool {
    text.len() == SCRUB_HASH_TOKEN_PREFIX.len() + 17 && is_hash_token_at(text, 0, 16)
}

/// `isAddressVaultToken`: whether what a rule left is a token the address vault can name the
/// address behind (`Hashed` and today's 16-hex token form).
pub fn is_address_vault_token(kind: ScrubbedAddressKind, value: &str) -> bool {
    kind == ScrubbedAddressKind::Hashed && is_current_scrub_hash_token(value)
}

/// A Hash rule's token of today's form (16 hex characters), anywhere in a text.
pub fn find_hash_token(text: &str) -> Option<&str> {
    let mut from = 0;

    while let Some(found) = text.get(from..)?.find(SCRUB_HASH_TOKEN_PREFIX) {
        let start = from + found;

        if is_hash_token_at(text, start, 16) {
            return text.get(start..start + SCRUB_HASH_TOKEN_PREFIX.len() + 17);
        }

        from = start + 1;
    }

    None
}

/// Every Hash rule token of today's form (`[HASHED:<16hex>]`) in `text`, in order.
pub fn find_all_hash_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut from = 0;
    let token_len = SCRUB_HASH_TOKEN_PREFIX.len() + 17;

    while let Some(found) = text
        .get(from..)
        .and_then(|rest| rest.find(SCRUB_HASH_TOKEN_PREFIX))
    {
        let start = from + found;

        if is_hash_token_at(text, start, 16) {
            if let Some(tok) = text.get(start..start + token_len) {
                tokens.push(tok.to_owned());
            }
            from = start + token_len;
        } else {
            from = start + 1;
        }
    }

    tokens
}

/// Whether a text holds a Hash rule's token anywhere, in either form.
fn holds_scrub_hash_token(text: &str) -> bool {
    let mut from = 0;

    while let Some(found) = text
        .get(from..)
        .and_then(|rest| rest.find(SCRUB_HASH_TOKEN_PREFIX))
    {
        let start = from + found;

        if is_hash_token_at(text, start, 16) || is_hash_token_at(text, start, 8) {
            return true;
        }

        from = start + 1;
    }

    false
}

fn is_mask(text: &str) -> bool {
    text.contains("***") && text.chars().all(|c| MASK_CHARACTERS.contains(c))
}

/// `readScrubbedValue`: what a scrub rule left of a whole value, as OneUptime's rules spell it.
pub fn read_scrubbed_value(value: &str) -> Option<ScrubbedAddress> {
    let text = js_trim(value);

    if text.is_empty() || js_len(text) > MAX_SCRUBBED_ADDRESS_LENGTH {
        return None;
    }

    if text == SCRUB_REDACTED_VALUE {
        return Some(ScrubbedAddress {
            kind: ScrubbedAddressKind::Redacted,
            value: SCRUB_REDACTED_VALUE.to_owned(),
        });
    }

    if is_scrub_hash_token(text) {
        return Some(ScrubbedAddress {
            kind: ScrubbedAddressKind::Hashed,
            value: text.to_owned(),
        });
    }

    if is_mask(text) {
        return Some(ScrubbedAddress {
            kind: ScrubbedAddressKind::Masked,
            value: text.to_owned(),
        });
    }

    None
}

fn without_ipv4_mapped_prefix(text: &str) -> &str {
    match text.get(..IPV4_MAPPED_PREFIX.len()) {
        Some(prefix) if prefix.eq_ignore_ascii_case(IPV4_MAPPED_PREFIX) => {
            &text[IPV4_MAPPED_PREFIX.len()..]
        }
        _ => text,
    }
}

/// `readScrubbedAddress`: what a scrub rule left where an address was, through the port,
/// brackets, `::ffff:` or full stop around it.
pub fn read_scrubbed_address(value: &str) -> Option<ScrubbedAddress> {
    let mut text = js_trim(value);

    if text.is_empty() || js_len(text) > MAX_SCRUBBED_ADDRESS_LENGTH {
        return None;
    }

    while text.ends_with('.') || text.ends_with(',') {
        text = &text[..text.len() - 1];
    }

    if let Some(last_colon) = text.rfind(':') {
        if last_colon > 0 {
            let port = &text[last_colon + 1..];
            let before = &text[..last_colon];

            if port.len() <= 5
                && is_ascii_digits(port)
                && (before.ends_with(']') || before.ends_with('*'))
            {
                text = before;
            }
        }
    }

    if let Some(whole) = read_scrubbed_value(without_ipv4_mapped_prefix(text)) {
        return Some(whole);
    }

    if text.len() >= 2 && text.starts_with('[') && text.ends_with(']') {
        return read_scrubbed_value(without_ipv4_mapped_prefix(&text[1..text.len() - 1]));
    }

    None
}

/// `markAddressScrubbed`: an address of the event is one a scrub rule hid.
pub fn mark_address_scrubbed(
    attributes: &mut Map<String, Value>,
    role: ScrubbedAddressRole,
    scrubbed: &ScrubbedAddress,
    place: ScrubbedAddressPlace,
) {
    let keys = scrubbed_address_attributes(role);

    attributes.insert(
        keys.hidden.to_owned(),
        Value::String(CLIENT_ADDRESS_HIDDEN_BY_SCRUB_RULE.to_owned()),
    );
    attributes.insert(
        keys.scrubbed.to_owned(),
        Value::String(scrubbed.value.clone()),
    );
    attributes.insert(
        keys.scrubbed_in.to_owned(),
        Value::String(place.as_str().to_owned()),
    );
}

/// `nameAddressScrubRule`: stamps the project's rule that hid an address, by its id and its name.
pub fn name_address_scrub_rule(
    attributes: &mut Map<String, Value>,
    role: ScrubbedAddressRole,
    rule_id: &str,
    rule_name: &str,
) {
    let keys = scrubbed_address_attributes(role);
    let id = js_trim(rule_id);
    if id.is_empty() {
        return;
    }
    attributes.insert(keys.rule_id.to_owned(), Value::String(id.to_owned()));
    let name = js_trim(rule_name);
    if !name.is_empty() {
        let stored = if js_len(name) > 255 {
            cut_text(name, 255)
        } else {
            name.to_owned()
        };
        attributes.insert(keys.rule.to_owned(), Value::String(stored));
    } else {
        attributes.remove(keys.rule);
    }
}

/// `clearAddressScrubbed`: clears the role's scrubbed-address marker attributes once the address
/// is known.
pub fn clear_address_scrubbed(attributes: &mut Map<String, Value>, role: ScrubbedAddressRole) {
    let keys = scrubbed_address_attributes(role);
    attributes.remove(keys.hidden);
    attributes.remove(keys.scrubbed);
    attributes.remove(keys.scrubbed_in);
    attributes.remove(keys.rule_id);
    attributes.remove(keys.rule);
}

/// A project's scrub rule, as the scans read one (`AddressScrubRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressScrubRule {
    /// The rule's id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its pattern type (e.g. `"ip_address"`).
    pub pattern_type: String,
    /// Its action (`"redact"`, `"mask"`, `"hash"`).
    pub scrub_action: String,
    /// The part of the record it scrubs (`"body"`, `"attributes"`, `"both"`, `"all"`).
    pub fields_to_scrub: String,
    /// The service it applies to (lowercase), or `None`/empty for every service.
    pub service_id: Option<String>,
}

/// `getScrubbedKindOfAction`: the kind of value a rule's action leaves.
pub fn get_scrubbed_kind_of_action(action: &str) -> ScrubbedAddressKind {
    match js_trim(action) {
        "mask" => ScrubbedAddressKind::Masked,
        "hash" => ScrubbedAddressKind::Hashed,
        _ => ScrubbedAddressKind::Redacted,
    }
}

/// `doesScrubRuleReach`: whether ingest runs a rule over `place`.
pub fn does_scrub_rule_reach(fields_to_scrub: &str, place: ScrubbedAddressPlace) -> bool {
    let saved = js_trim(fields_to_scrub);
    if place == ScrubbedAddressPlace::SpanAttributes {
        let fields = if saved.is_empty() { "all" } else { saved };
        return fields == "all" || fields == "attributes";
    }
    let fields = if saved.is_empty() { "both" } else { saved };
    if fields == "both" {
        return true;
    }
    if place == ScrubbedAddressPlace::LogBody {
        fields == "body"
    } else {
        fields == "attributes"
    }
}

/// `isIpAddressScrubRule`: whether `pattern_type` is `LogScrubPatternType.IPAddress` (`"ipAddress"`).
pub fn is_ip_address_scrub_rule(pattern_type: &str) -> bool {
    js_trim(pattern_type) == "ipAddress"
}

/// `doesScrubRuleApplyTo`: whether a rule scoped to `rule_service_id` applies to a record stored
/// under `primary_entity_id`.
pub fn does_scrub_rule_apply_to(
    rule_service_id: Option<&str>,
    primary_entity_id: Option<&str>,
) -> bool {
    let rule_service = rule_service_id
        .map(|s| js_lower(js_trim(s)))
        .unwrap_or_default();
    if rule_service.is_empty() {
        return true;
    }
    let record_service = primary_entity_id
        .map(|s| js_lower(js_trim(s)))
        .unwrap_or_default();
    rule_service == record_service
}

/// `findScrubRuleThatHid`: the first enabled IP Address rule that applies to `service_id`,
/// reaches `place`, and leaves `kind`.
pub fn find_scrub_rule_that_hid<'a>(
    rules: &'a [AddressScrubRule],
    kind: ScrubbedAddressKind,
    place: ScrubbedAddressPlace,
    service_id: Option<&str>,
) -> Option<&'a AddressScrubRule> {
    rules.iter().find(|rule| {
        is_ip_address_scrub_rule(&rule.pattern_type)
            && does_scrub_rule_apply_to(rule.service_id.as_deref(), service_id)
            && does_scrub_rule_reach(&rule.fields_to_scrub, place)
            && get_scrubbed_kind_of_action(&rule.scrub_action) == kind
    })
}

/// An address field as an event names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventAddressReading {
    /// The address as handed over; empty when a scrub rule hid it.
    pub address: String,
    /// What the rule left, when one did.
    pub scrubbed: Option<ScrubbedAddress>,
}

/// `readEventAddress`.
pub fn read_event_address(value: &str) -> EventAddressReading {
    let text = js_trim(value);
    let scrubbed = if text.is_empty() {
        None
    } else {
        read_scrubbed_address(text)
    };

    match scrubbed {
        Some(scrubbed) => EventAddressReading {
            address: String::new(),
            scrubbed: Some(scrubbed),
        },
        None => EventAddressReading {
            address: text.to_owned(),
            scrubbed: None,
        },
    }
}

/// An address a scrub rule hid, as an event says it (`HiddenClientAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenAddress {
    /// What kind of rule left it.
    pub kind: ScrubbedAddressKind,
    /// What it left.
    pub value: String,
    /// Where in the record, when the event says.
    pub place: Option<ScrubbedAddressPlace>,
    /// The rules of that place's record (`log` or `trace`), when `place` is known.
    pub signal: Option<ScrubbedAddressSignal>,
    /// The project's rule that explains it, when the scan found one.
    pub rule_id: String,
    /// That rule's name.
    pub rule_name: String,
}

fn own_text<'a>(attributes: &'a Map<String, Value>, key: &str) -> &'a str {
    attributes
        .get(key)
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("")
}

/// `readHiddenAddress`: the address of a role a scrub rule hid from an event, or `None` when
/// the event names that address or carries no marker for it.
pub fn read_hidden_address(
    named: &str,
    attributes: &Map<String, Value>,
    role: ScrubbedAddressRole,
) -> Option<HiddenAddress> {
    if !js_trim(named).is_empty() {
        return None;
    }

    let keys = scrubbed_address_attributes(role);

    if own_text(attributes, keys.hidden) != CLIENT_ADDRESS_HIDDEN_BY_SCRUB_RULE {
        return None;
    }

    let scrubbed =
        read_scrubbed_value(own_text(attributes, keys.scrubbed)).unwrap_or(ScrubbedAddress {
            kind: ScrubbedAddressKind::Redacted,
            value: SCRUB_REDACTED_VALUE.to_owned(),
        });
    let place = ScrubbedAddressPlace::from_str(own_text(attributes, keys.scrubbed_in));
    let rule_id = own_text(attributes, keys.rule_id).to_owned();

    Some(HiddenAddress {
        kind: scrubbed.kind,
        value: scrubbed.value,
        place,
        signal: place.map(get_signal_of_scrubbed_address_place),
        rule_name: if rule_id.is_empty() {
            String::new()
        } else {
            own_text(attributes, keys.rule).to_owned()
        },
        rule_id,
    })
}

// ---------------------------------------------------------------------------
// A user a scrub rule hid (ScrubbedUser.ts)
// ---------------------------------------------------------------------------

/// What a scrub rule left in a value (`ScrubPlaceholderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubPlaceholderKind {
    /// `[REDACTED]`.
    Redacted,
    /// Three stars or more.
    Masked,
    /// A Hash rule's token.
    Hashed,
}

impl ScrubPlaceholderKind {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            ScrubPlaceholderKind::Redacted => "redacted",
            ScrubPlaceholderKind::Masked => "masked",
            ScrubPlaceholderKind::Hashed => "hashed",
        }
    }
}

/// `getScrubPlaceholderKind`: what a scrub rule left in a value, `None` for one no rule touched.
pub fn get_scrub_placeholder_kind(value: &str) -> Option<ScrubPlaceholderKind> {
    if value.is_empty() {
        return None;
    }

    if value.contains(SCRUB_REDACTED_VALUE) {
        return Some(ScrubPlaceholderKind::Redacted);
    }

    if value.contains("***") {
        return Some(ScrubPlaceholderKind::Masked);
    }

    if holds_scrub_hash_token(value) {
        return Some(ScrubPlaceholderKind::Hashed);
    }

    None
}

/// `isSharedScrubPlaceholder`: whether Redact or Mask left it, one placeholder for many values.
pub fn is_shared_scrub_placeholder(value: &str) -> bool {
    matches!(
        get_scrub_placeholder_kind(value),
        Some(ScrubPlaceholderKind::Redacted | ScrubPlaceholderKind::Masked)
    )
}

/// `pickEventUser`: of the values a record names its user by, the first no rule touched, else the
/// first a Hash rule left, else the first Redact left, else Mask's; empty when there is none.
pub fn pick_event_user<S: AsRef<str>>(values: &[S]) -> String {
    let texts: Vec<&str> = values
        .iter()
        .map(|value| js_trim(value.as_ref()))
        .filter(|text| !text.is_empty())
        .collect();

    [
        None,
        Some(ScrubPlaceholderKind::Hashed),
        Some(ScrubPlaceholderKind::Redacted),
        Some(ScrubPlaceholderKind::Masked),
    ]
    .into_iter()
    .find_map(|kind| {
        texts
            .iter()
            .find(|text| get_scrub_placeholder_kind(text) == kind)
    })
    .map(|text| (*text).to_owned())
    .unwrap_or_default()
}

/// Which of an event's users a rule hid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrubbedUserRole {
    /// The one who acted.
    Principal,
    /// The one acted on.
    Target,
}

/// Both user roles, in Node's order (`SCRUBBED_USER_ROLES`).
pub const SCRUBBED_USER_ROLES: [ScrubbedUserRole; 2] =
    [ScrubbedUserRole::Principal, ScrubbedUserRole::Target];

/// `HASHED_USER_ATTRIBUTES`: where what the Hash rule left is kept beside a vault-named user.
pub fn hashed_user_attribute(role: ScrubbedUserRole) -> &'static str {
    match role {
        ScrubbedUserRole::Principal => "oneuptime.principal_user_hashed_as",
        ScrubbedUserRole::Target => "oneuptime.target_user_hashed_as",
    }
}

/// `HASHED_USER_SOURCE_ATTRIBUTES`: `(in_key, field_key)` kept beside a vault-named user.
pub fn hashed_user_source_attributes(role: ScrubbedUserRole) -> (&'static str, &'static str) {
    match role {
        ScrubbedUserRole::Principal => (
            "oneuptime.principal_user_hashed_in",
            "oneuptime.principal_user_hashed_field",
        ),
        ScrubbedUserRole::Target => (
            "oneuptime.target_user_hashed_in",
            "oneuptime.target_user_hashed_field",
        ),
    }
}

/// `ERASED_USER_ATTRIBUTES`: says an erasure request put the token back.
pub fn erased_user_attribute(role: ScrubbedUserRole) -> &'static str {
    match role {
        ScrubbedUserRole::Principal => "oneuptime.principal_user_erased",
        ScrubbedUserRole::Target => "oneuptime.target_user_erased",
    }
}

/// The value of [`erased_user_attribute`] (`USER_ERASED_ON_REQUEST`).
pub const USER_ERASED_ON_REQUEST: &str = "erasure-request";

/// Request user attribute (`SECURITY_REQUEST_ATTRIBUTES.userId`).
pub const REQUEST_USER_ATTRIBUTE: &str = "enduser.id";

/// The marker's attributes of a role: hidden, scrubbed, in, field.
pub fn scrubbed_user_attributes(role: ScrubbedUserRole) -> [&'static str; 4] {
    match role {
        ScrubbedUserRole::Principal => [
            "oneuptime.principal_user_hidden",
            "oneuptime.principal_user_scrubbed",
            "oneuptime.principal_user_scrubbed_in",
            "oneuptime.principal_user_scrubbed_field",
        ],
        ScrubbedUserRole::Target => [
            "oneuptime.target_user_hidden",
            "oneuptime.target_user_scrubbed",
            "oneuptime.target_user_scrubbed_in",
            "oneuptime.target_user_scrubbed_field",
        ],
    }
}

/// The value of the marker's "hidden" attribute.
pub const USER_HIDDEN_BY_SCRUB_RULE: &str = "scrub-rule";

const MAX_SCRUBBED_USER_LENGTH: usize = 255;

/// What a rule left of a user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubbedUser {
    /// Which kind of rule left it.
    pub kind: ScrubPlaceholderKind,
    /// What it left.
    pub value: String,
}

/// A user as an event names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventUserReading {
    /// The user the event names: the value read, a token included; empty for Redact or a mask.
    pub user: String,
    /// What a scrub rule left, when one did.
    pub scrubbed: Option<ScrubbedUser>,
}

/// `readEventUser`.
pub fn read_event_user(value: &str) -> EventUserReading {
    let text = js_trim(value);

    match get_scrub_placeholder_kind(text) {
        None => EventUserReading {
            user: text.to_owned(),
            scrubbed: None,
        },
        Some(kind) => EventUserReading {
            user: if kind == ScrubPlaceholderKind::Hashed {
                text.to_owned()
            } else {
                String::new()
            },
            scrubbed: Some(ScrubbedUser {
                kind,
                value: cut_text(text, MAX_SCRUBBED_USER_LENGTH),
            }),
        },
    }
}

/// `markEventUserScrubbed`.
pub fn mark_event_user_scrubbed(
    attributes: &mut Map<String, Value>,
    role: ScrubbedUserRole,
    scrubbed: &ScrubbedUser,
    signal: Option<&str>,
    field: &str,
) {
    let [hidden, scrubbed_key, in_key, field_key] = scrubbed_user_attributes(role);
    let field = js_trim(field);

    attributes.insert(
        hidden.to_owned(),
        Value::String(USER_HIDDEN_BY_SCRUB_RULE.to_owned()),
    );
    attributes.insert(
        scrubbed_key.to_owned(),
        Value::String(scrubbed.value.clone()),
    );

    match signal {
        Some(signal) if !signal.is_empty() => {
            attributes.insert(in_key.to_owned(), Value::String(signal.to_owned()));
        }
        _ => {
            attributes.remove(in_key);
        }
    }

    if !field.is_empty()
        && js_len(field) <= MAX_SCRUBBED_USER_LENGTH
        && scrubbed.kind == ScrubPlaceholderKind::Hashed
    {
        attributes.insert(field_key.to_owned(), Value::String(field.to_owned()));
    } else {
        attributes.remove(field_key);
    }
}

/// `clearEventUserScrubbed`: clears the role's scrubbed-user marker attributes.
pub fn clear_event_user_scrubbed(attributes: &mut Map<String, Value>, role: ScrubbedUserRole) {
    for key in scrubbed_user_attributes(role) {
        attributes.remove(key);
    }
}

/// `readHashedEventUser`: what a Hash rule left of an event's user of `role`, when the vault
/// named them; empty otherwise.
pub fn read_hashed_event_user(attributes: &Map<String, Value>, role: ScrubbedUserRole) -> String {
    attribute_text(attributes, hashed_user_attribute(role)).to_owned()
}

/// `isEventUserErased`: whether an erasure request put the token back for `role`.
pub fn is_event_user_erased(attributes: &Map<String, Value>, role: ScrubbedUserRole) -> bool {
    attribute_text(attributes, erased_user_attribute(role)) == USER_ERASED_ON_REQUEST
}

/// `nameHashedEventUser`: names `event`'s user of `role` as `named` behind `hashed`, swaps the
/// observable, updates `enduser.id` when principal matches `hashed`, clears the scrubbed marker,
/// and preserves `hashed_as` + source signal/field.
pub fn name_hashed_event_user(
    event: &mut NormalizedEvent,
    role: ScrubbedUserRole,
    hashed: &str,
    named: &str,
) {
    let named = js_trim(named);
    if named.is_empty() {
        return;
    }

    match role {
        ScrubbedUserRole::Principal => event.principal_user = named.to_owned(),
        ScrubbedUserRole::Target => event.target_user = named.to_owned(),
    }

    let hashed_lower = js_lower(hashed);
    let named_lower = js_lower(named);
    let mut observables: Vec<String> = event
        .observables
        .iter()
        .filter(|obs| js_lower(obs) != hashed_lower)
        .cloned()
        .collect();
    if !observables.iter().any(|obs| js_lower(obs) == named_lower) {
        observables.push(named.to_owned());
    }
    event.observables = observables;

    if role == ScrubbedUserRole::Principal
        && event
            .attributes
            .get(REQUEST_USER_ATTRIBUTE)
            .and_then(Value::as_str)
            == Some(hashed)
    {
        event.attributes.insert(
            REQUEST_USER_ATTRIBUTE.to_owned(),
            Value::String(named.to_owned()),
        );
    }

    let [_, _, marker_in, marker_field] = scrubbed_user_attributes(role);
    let (source_in, source_field) = hashed_user_source_attributes(role);
    let signal = attribute_text(&event.attributes, marker_in).to_owned();
    let field = attribute_text(&event.attributes, marker_field).to_owned();

    clear_event_user_scrubbed(&mut event.attributes, role);
    event.attributes.insert(
        hashed_user_attribute(role).to_owned(),
        Value::String(hashed.to_owned()),
    );
    if signal == "log" || signal == "trace" {
        event
            .attributes
            .insert(source_in.to_owned(), Value::String(signal));
    } else {
        event.attributes.remove(source_in);
    }
    if !field.is_empty() {
        event
            .attributes
            .insert(source_field.to_owned(), Value::String(field));
    } else {
        event.attributes.remove(source_field);
    }
}

/// `readEventUsers`: the users of an event, with the marker for each a rule hid.
pub fn read_event_users(
    principal_user: &str,
    target_user: &str,
    attributes: &mut Map<String, Value>,
    signal: Option<&str>,
    principal_user_field: &str,
    target_user_field: &str,
) -> (String, String) {
    let principal = read_event_user(principal_user);
    let target = read_event_user(target_user);

    if let Some(scrubbed) = &principal.scrubbed {
        mark_event_user_scrubbed(
            attributes,
            ScrubbedUserRole::Principal,
            scrubbed,
            signal,
            principal_user_field,
        );
    }

    if let Some(scrubbed) = &target.scrubbed {
        mark_event_user_scrubbed(
            attributes,
            ScrubbedUserRole::Target,
            scrubbed,
            signal,
            target_user_field,
        );
    }

    (principal.user, target.user)
}

/// A record's body, as the logs explorer filters it.
pub const HASHED_USER_BODY_FIELD: &str = "body";

/// The prefix of a record's attribute, as the explorers filter it.
pub const HASHED_USER_ATTRIBUTE_FIELD_PREFIX: &str = "attributes.";

fn attribute_text<'a>(attributes: &'a Map<String, Value>, key: &str) -> &'a str {
    attributes
        .get(key)
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("")
}

/// `locateHashedUserField`: the field of a record what a Hash rule left of its user was read
/// from - an attribute that is it, the body, an attribute that holds it - else empty.
pub fn locate_hashed_user_field(
    hashed: &str,
    attributes: &Map<String, Value>,
    body: Option<&str>,
    preferred_keys: &[&str],
) -> String {
    let hashed = js_trim(hashed);
    let Some(token) = find_hash_token(hashed) else {
        return String::new();
    };

    let mut keys: Vec<&str> = Vec::new();

    for key in preferred_keys
        .iter()
        .copied()
        .chain(attributes.keys().map(String::as_str))
    {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }

    for key in &keys {
        if attribute_text(attributes, key) == hashed {
            return format!("{HASHED_USER_ATTRIBUTE_FIELD_PREFIX}{key}");
        }
    }

    if body.is_some_and(|body| body.contains(token)) {
        return HASHED_USER_BODY_FIELD.to_owned();
    }

    for key in &keys {
        if attribute_text(attributes, key).contains(token) {
            return format!("{HASHED_USER_ATTRIBUTE_FIELD_PREFIX}{key}");
        }
    }

    String::new()
}

/// A user a scrub rule hid, as an event says it (`HiddenEventUser`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenEventUser {
    /// What kind of rule left it.
    pub kind: ScrubPlaceholderKind,
    /// What it left.
    pub value: String,
    /// The kind of record it was read from, when the event says.
    pub signal: Option<String>,
}

/// `readHiddenEventUser`.
pub fn read_hidden_event_user(
    attributes: &Map<String, Value>,
    role: ScrubbedUserRole,
) -> Option<HiddenEventUser> {
    let [hidden, scrubbed, in_key, _] = scrubbed_user_attributes(role);

    if attribute_text(attributes, hidden) != USER_HIDDEN_BY_SCRUB_RULE {
        return None;
    }

    let value = attribute_text(attributes, scrubbed).to_owned();
    let signal = attribute_text(attributes, in_key);

    Some(HiddenEventUser {
        kind: get_scrub_placeholder_kind(&value).unwrap_or(ScrubPlaceholderKind::Redacted),
        value,
        signal: if signal == "log" || signal == "trace" {
            Some(signal.to_owned())
        } else {
            None
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_rule_left_is_read_through_what_is_written_around_an_address() {
        for (text, value) in [
            ("[REDACTED]", Some("[REDACTED]")),
            ("[REDACTED]:51234", Some("[REDACTED]")),
            (
                "[****:****:****:****:****:****:****:****]:443",
                Some("****:****:****:****:****:****:****:****"),
            ),
            ("::ffff:[REDACTED]", Some("[REDACTED]")),
            ("***.***.***.***.", Some("***.***.***.***")),
            (
                "[HASHED:3f9a1c0e7b2d4a68]",
                Some("[HASHED:3f9a1c0e7b2d4a68]"),
            ),
            ("[HASHED:8c87b489]", Some("[HASHED:8c87b489]")),
            ("[HASHED:3F9A1C0E7B2D4A68]", None),
            ("[Redacted]", None),
            ("203.0.113.7", None),
            ("unknown", None),
        ] {
            assert_eq!(
                read_scrubbed_address(text).map(|scrubbed| scrubbed.value),
                value.map(str::to_owned),
                "{text}"
            );
        }
    }

    #[test]
    fn a_users_placeholder_is_told_by_what_it_holds() {
        assert_eq!(
            get_scrub_placeholder_kind("x [REDACTED] y"),
            Some(ScrubPlaceholderKind::Redacted)
        );
        assert_eq!(
            get_scrub_placeholder_kind("a***b"),
            Some(ScrubPlaceholderKind::Masked)
        );
        assert_eq!(
            get_scrub_placeholder_kind("from [HASHED:3f9a1c0e7b2d4a68] port"),
            Some(ScrubPlaceholderKind::Hashed)
        );
        assert_eq!(get_scrub_placeholder_kind("alice"), None);
        assert_eq!(
            find_hash_token("x [HASHED:3f9a1c0e7b2d4a68] y"),
            Some("[HASHED:3f9a1c0e7b2d4a68]")
        );
    }

    #[test]
    fn finds_enabled_ip_address_scrub_rule_matching_place_action_and_service() {
        let rules = vec![
            AddressScrubRule {
                id: "rule-other-service".to_owned(),
                name: "Other Service".to_owned(),
                pattern_type: "ipAddress".to_owned(),
                scrub_action: "redact".to_owned(),
                fields_to_scrub: "attributes".to_owned(),
                service_id: Some("svc-b".to_owned()),
            },
            AddressScrubRule {
                id: "rule-match".to_owned(),
                name: "Scrub Trace IPs".to_owned(),
                pattern_type: "ipAddress".to_owned(),
                scrub_action: "redact".to_owned(),
                fields_to_scrub: "all".to_owned(),
                service_id: None,
            },
        ];
        let found = find_scrub_rule_that_hid(
            &rules,
            ScrubbedAddressKind::Redacted,
            ScrubbedAddressPlace::SpanAttributes,
            Some("svc-a"),
        );
        assert_eq!(found.map(|r| r.id.as_str()), Some("rule-match"));
    }
}
