//! Scrubbing rule definitions, compilation, regex/HMAC/masking, and JSON traversal.

use super::room_for_rules::{RoomForRules, LONGEST_FOR_A_RECORD};
use super::*;
use crate::long_readings::read_now;
use crate::project_rules::HeldRules;
use crate::scrub_pattern_of_data_type::detectors_of_scrub_pattern;
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::text_readings::find_detector_ranges;
use ou_model_hooks::linear_pattern::{describe_pattern_problem_reason, steps_of, LinearRefusal};
use std::borrow::Cow;
use std::collections::BTreeSet;

// ============================================================================
// 3. Fail-Closed Scrubbing (`LogScrubRuleService` & `TraceScrubRuleService`)
// ============================================================================

/// All 10 scrub pattern types (`LogScrubPatternType` / `TraceScrubPatternType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrubPatternType {
    /// Email addresses.
    Email,
    /// Credit card numbers (16-digit / Amex 15-digit).
    CreditCard,
    /// US Social Security numbers (`NNN-NN-NNNN`).
    Ssn,
    /// Phone numbers.
    PhoneNumber,
    /// IPv4 and IPv6 addresses.
    IpAddress,
    /// US/UK/CA postal codes.
    PostalCode,
    /// Geographic latitude/longitude coordinates.
    Coordinates,
    /// Attributes whose keys match the sensitive-key denylist.
    SensitiveKeys,
    /// Explicitly named attribute keys (`attribute_keys`).
    NamedKeys,
    /// User-authored linear-time custom regular expression.
    Custom,
}

/// Scrub replacement action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrubActionType {
    /// Replace with `[REDACTED]`.
    Redact,
    /// Replace with type-specific masked hint (`***`).
    Mask,
    /// Replace with project-keyed HMAC token `[HASHED:<16-lower-hex>]`.
    Hash,
}

/// Which fields of a log or span a rule inspects: a log rule's body,
/// attributes or both (`LogScrubField`); a trace rule's name, attributes,
/// events or all (`TraceScrubField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrubFieldsTarget {
    /// A log's body and attributes; for a span, as [`Self::All`].
    #[default]
    Both,
    /// A log's body; for a span, as [`Self::Name`].
    Body,
    /// The attributes: a log's, or a span's own and its links'.
    Attributes,
    /// A span's name.
    Name,
    /// A span's events' attributes.
    Events,
    /// Every text a span stores: its name, its status message, its own, its
    /// links' and its events' attributes, and its events' names.
    All,
}

/// Configured log or trace scrub rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubRule {
    /// Rule ID.
    pub id: String,
    /// Rule display name.
    pub name: String,
    /// Pattern type.
    pub pattern_type: ScrubPatternType,
    /// Custom regex pattern (for `ScrubPatternType::Custom`).
    pub custom_regex: Option<String>,
    /// Action (`Redact`, `Mask`, `Hash`).
    pub scrub_action: ScrubActionType,
    /// Target fields (`Both`, `Body`, `Attributes`).
    pub fields_to_scrub: ScrubFieldsTarget,
    /// Optional service ID scope (only scrubs records belonging to this service).
    pub service_id: Option<String>,
    /// The name that service's telemetry comes under, in lower case. When the service was deleted
    /// and telemetry added it back, it has another ID, and the rule is for it still.
    pub service_name: Option<String>,
    /// Explicit attribute key names (required for `NamedKeys`; optional narrowing for pattern rules).
    pub attribute_keys: Vec<String>,
    /// Evaluation sort order ascending.
    pub sort_order: i32,
}

impl ScrubRule {
    /// About how much memory it takes.
    fn bytes(&self) -> usize {
        let texts = [&self.id, &self.name].into_iter();
        let texts = texts.chain(&self.custom_regex).chain(&self.service_name);
        let texts = texts.chain(&self.attribute_keys);
        let texts: usize = texts.map(|text| size_of::<String>() + text.len()).sum();
        size_of::<Self>() + texts
    }
}

/// Fail-closed rule loader trait: returning `Err` aborts ingestion with HTTP `503`.
#[async_trait]
pub trait ScrubRuleStore: Send + Sync {
    /// Loads enabled log scrub rules for `project_id`.
    async fn load_log_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError>;

    /// Loads enabled trace scrub rules for `project_id`.
    async fn load_trace_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError>;
}

/// In-memory `ScrubRuleStore` supporting simulated store failures for fail-closed tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryScrubRuleStore {
    pub(super) log_rules: parking_lot::Mutex<HashMap<String, Vec<ScrubRule>>>,
    pub(super) trace_rules: parking_lot::Mutex<HashMap<String, Vec<ScrubRule>>>,
    pub(super) fail_projects: parking_lot::Mutex<HashSet<String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryScrubRuleStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets log scrub rules for `project_id`.
    pub fn set_log_rules(&self, project_id: impl Into<String>, rules: Vec<ScrubRule>) {
        self.log_rules.lock().insert(project_id.into(), rules);
    }

    /// Sets trace scrub rules for `project_id`.
    pub fn set_trace_rules(&self, project_id: impl Into<String>, rules: Vec<ScrubRule>) {
        self.trace_rules.lock().insert(project_id.into(), rules);
    }

    /// Simulates a database outage for `project_id` to verify fail-closed `503` behavior.
    pub fn set_unreadable(&self, project_id: impl Into<String>, unreadable: bool) {
        let id = project_id.into();
        if unreadable {
            self.fail_projects.lock().insert(id);
        } else {
            self.fail_projects.lock().remove(&id);
        }
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ScrubRuleStore for InMemoryScrubRuleStore {
    async fn load_log_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        if self.fail_projects.lock().contains(project_id) {
            return Err(ScrubRulesUnreadableError {
                project_id: project_id.to_string(),
                signal: "logs".to_string(),
                reason: "scrub rule store unreachable".to_string(),
            });
        }
        Ok(self
            .log_rules
            .lock()
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn load_trace_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        if self.fail_projects.lock().contains(project_id) {
            return Err(ScrubRulesUnreadableError {
                project_id: project_id.to_string(),
                signal: "traces".to_string(),
                reason: "scrub rule store unreachable".to_string(),
            });
        }
        Ok(self
            .trace_rules
            .lock()
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }
}

/// How many counts of a batch are kept at most (`MAX_PENDING_KEYS`): none is worth a record.
const MAX_VALUE_COUNTS: usize = 50_000;

/// Sidecar records accumulated during scrubbing of a batch: per-rule value change counts
/// (`ScrubRuleValueCountV1`) plus optional Security Events vault entries
/// (`SecurityAddressVaultV1`, `SecurityUserVaultV1`) when enabled for the batch (`#16140`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScrubSidecars {
    /// How many values each rule changed, for `ScrubRuleValueCountV1`: one row for all records of
    /// a service and a version, as Node's `ScrubRuleValueCounter` adds them up.
    pub value_counts: Vec<ScrubRuleValueCountV1>,
    /// Where among them the row of each rule, service and version is.
    value_count_rows: HashMap<String, usize>,
    /// Deduplicated `SecurityAddressVaultV1` rows captured during `Hash` IP address scrubbing.
    pub address_vault: Vec<SecurityAddressVaultV1>,
    /// Deduplicated `SecurityUserVaultV1` rows captured during `Hash` user scrubbing.
    pub user_vault: Vec<SecurityUserVaultV1>,
    capture_addresses: bool,
    capture_users: bool,
    address_tokens: HashSet<String>,
    user_tokens: HashSet<String>,
    user_log_token_sets: HashSet<String>,
    user_log_lines_read: usize,
}

impl ScrubSidecars {
    /// Creates a `ScrubSidecars` accumulator with Security Events vault capture enabled
    /// according to `capture_addresses` and `capture_users`.
    pub fn for_vaults(capture_addresses: bool, capture_users: bool) -> Self {
        Self {
            capture_addresses,
            capture_users,
            ..Self::default()
        }
    }

    /// Returns whether this batch captures `SecurityAddressVaultV1` entries on IP `Hash` rules.
    pub fn captures_addresses(&self) -> bool {
        self.capture_addresses
    }

    /// Returns whether this batch captures `SecurityUserVaultV1` entries on user `Hash` rules.
    pub fn captures_users(&self) -> bool {
        self.capture_users
    }

    /// Adds what a rule changed in a record to what it changed in others of the same service and
    /// version. Past [`MAX_VALUE_COUNTS`] of them, a new one is let go.
    pub(crate) fn count_values(&mut self, counted: ScrubRuleValueCountV1) {
        let row = [
            &counted.project_id,
            &counted.scrub_rule_id,
            &counted.signal,
            &counted.service_id,
            &counted.hour,
            &counted.service_version,
        ];
        let row = row.map(String::as_str).join("|");
        let place = self.value_count_rows.get(&row).copied();
        if let Some(held) = place.and_then(|place| self.value_counts.get_mut(place)) {
            held.value_count += counted.value_count;
            if held.last_changed_at < counted.last_changed_at {
                held.last_changed_at = counted.last_changed_at;
            }
        } else if self.value_counts.len() < MAX_VALUE_COUNTS {
            self.value_count_rows.insert(row, self.value_counts.len());
            self.value_counts.push(counted);
        }
    }

    /// Records a single `(token, canonical_ip)` pair if address vault capture is enabled.
    pub fn record_hashed_address(
        &mut self,
        project_id: &str,
        token: &str,
        canonical_address: &str,
        now: DateTime<Utc>,
    ) {
        if !self.capture_addresses {
            return;
        }
        record_hashed_address_into(
            &mut self.address_vault,
            &mut self.address_tokens,
            project_id,
            token,
            canonical_address,
            now,
        );
    }

    /// Records a single `(token, user)` pair if user vault capture is enabled.
    pub fn record_hashed_user(
        &mut self,
        project_id: &str,
        token: &str,
        user: &str,
        now: DateTime<Utc>,
    ) {
        if !self.capture_users {
            return;
        }
        record_hashed_user_into(
            &mut self.user_vault,
            &mut self.user_tokens,
            project_id,
            token,
            user,
            now,
        );
    }

    /// Extracts and records hashed users from a scrubbed log line when user vault capture is
    /// enabled, enforcing the per-batch line budget and token-set deduplication.
    pub(crate) fn record_scrubbed_log_users(
        &mut self,
        secret: &str,
        body_before: &str,
        attrs_before: &BTreeMap<String, String>,
        log_after: &LogItemV3,
        now: DateTime<Utc>,
    ) {
        if !self.capture_users
            || self.user_vault.len() >= MAX_USER_VAULT_ENTRIES_PER_BATCH
            || self.user_log_lines_read >= MAX_USER_VAULT_LOG_LINES_PER_BATCH
        {
            return;
        }
        let mut tokens = read_log_row_hash_tokens(log_after);
        if tokens.is_empty()
            || tokens.iter().all(|tok| {
                self.user_tokens.contains(tok)
                    || is_user_token_recently_written(&log_after.project_id, tok)
            })
        {
            return;
        }
        tokens.sort();
        let token_set = tokens.join(",");
        if !self.user_log_token_sets.insert(token_set) {
            return;
        }
        self.user_log_lines_read += 1;
        for (token, user) in read_hashed_users_of_log_line(
            secret,
            &log_after.project_id,
            body_before,
            attrs_before,
            log_after,
            now,
        ) {
            self.record_hashed_user(&log_after.project_id, &token, &user, now);
        }
    }

    /// Extracts and records a hashed user from a span's before/after user value pair.
    pub(crate) fn record_scrubbed_span_user(
        &mut self,
        secret: &str,
        project_id: &str,
        before: &str,
        after: &str,
        now: DateTime<Utc>,
    ) {
        if !self.capture_users
            || self.user_vault.len() >= MAX_USER_VAULT_ENTRIES_PER_BATCH
            || before.is_empty()
            || before == after
        {
            return;
        }
        if let Some((token, user)) = read_hashed_user_pair(secret, project_id, before, after) {
            self.record_hashed_user(project_id, &token, &user, now);
        }
    }
}

/// Pre-compiled scrub rule ready for linear-time execution.
#[derive(Debug)]
pub struct CompiledScrubRule {
    /// Original rule config.
    pub rule: ScrubRule,
    /// A Sensitive Attribute Keys rule's key denylist; none for any other rule.
    pub regex: Option<Regex>,
    /// The attributes the rule names: those a Named Attributes rule hides,
    /// or the only ones a pattern rule reads (none: it reads every one).
    pub keys: ScrubRuleKeyMatcher,
    /// A Custom Regex rule's own pattern. `None` for one that cannot be run: the rule then hides
    /// every value it reads whole, rather than letting through what it was saved to hide.
    pub own_pattern: Option<OwnScrubPattern>,
    /// What finds a value in a number sent as one, for a pattern "Scrub it" made for a data type:
    /// the type's own detectors ([`detectors_of_scrub_pattern`]).
    pub(super) number_detectors: Vec<&'static DataTypeDetector>,
    /// A Phone Number or SSN rule read as it was before #11030: its own pattern's matches alone,
    /// without what Data Security finds ([`with_own_phone_and_ssn_patterns`]).
    pub own_pattern_only: bool,
    /// The memory that the batch has for its rules.
    _memory: HeldRules,
}

/// A rule's keys, compiled once for every attribute a record holds
/// (`ScrubRuleKeyMatcher`): a key names an attribute exactly, or by a
/// dotted prefix (`user` names `user.email` and `user[].email`), compared as
/// [`compared_scrub_rule_key`] compares them. It names the record's own
/// attribute and the one of that name its resource sent.
#[derive(Debug, Clone, Default)]
pub struct ScrubRuleKeyMatcher {
    pub(super) keys: Vec<String>,
    pub(super) exact: HashSet<String>,
}

impl ScrubRuleKeyMatcher {
    /// The matcher of `keys`, as a rule saved them.
    pub fn new(keys: &[String]) -> Self {
        let keys: Vec<String> = keys
            .iter()
            .map(|key| compared_scrub_rule_key(key))
            .filter(|key| !key.is_empty())
            .flat_map(|key| attribute_keys(&key))
            .collect();
        Self {
            exact: keys.iter().cloned().collect(),
            keys,
        }
    }

    /// Whether the rule names no attribute.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Whether the rule names the attribute `attribute_key`.
    pub fn matches(&self, attribute_key: &str) -> bool {
        if self.keys.is_empty() {
            return false;
        }
        let key = compared_scrub_rule_key(attribute_key);
        self.exact.contains(&key)
            || self.keys.iter().any(|named| {
                key.strip_prefix(named.as_str())
                    .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
            })
    }
}

/// A key as a rule compares it (`toComparedScrubRuleKey`): trimmed, its
/// numbered parts folded as Data Security names a place
/// (`gen_ai.prompt.3.content` is `gen_ai.prompt[].content`), in lower case.
pub fn compared_scrub_rule_key(key: &str) -> String {
    let mut folded = String::new();
    for part in trim_js(key).split('.') {
        if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
            folded.push_str("[]");
        } else {
            if !folded.is_empty() {
                folded.push('.');
            }
            folded.push_str(part);
        }
    }
    folded.to_lowercase()
}

/// `String.prototype.trim`: the white space and line terminators JavaScript
/// trims, which are Rust's white space but the next-line control, and the
/// byte order mark.
pub fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// Whether JavaScript's `\s` and `trim()` take a character as white space:
/// Unicode's, but for U+0085, and U+FEFF.
pub fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// The regular expression of a rule that is OneUptime's own: the key denylist of a Sensitive
/// Attribute Keys rule. The built-in patterns are found by `scrub_built_in_patterns`, with Data
/// Security's detectors.
pub(super) struct BuiltInScrubRegexes {
    pub(super) sensitive_keys: Option<Regex>,
}

pub(super) fn compile_static_regex(pat: &str) -> Option<Regex> {
    Regex::new(pat).ok()
}

pub(super) fn builtin_scrub_regexes() -> &'static BuiltInScrubRegexes {
    static RE: OnceLock<BuiltInScrubRegexes> = OnceLock::new();
    RE.get_or_init(|| BuiltInScrubRegexes {
        sensitive_keys: compile_static_regex(
            r"(?i)(password|passwd|pwd|secret|token|api[._-]?key|access[._-]?key|private[._-]?key|client[._-]?secret|authorization|auth[._-]?header|cookie|session[._-]?id|credit[._-]?card|card[._-]?number|ssn|csrf|xsrf)",
        ),
    })
}

/// How much memory the own patterns of a project's rules may take in all, in MB.
const MAX_OWN_PATTERNS_MB: usize = 64;

/// What a rule takes of a batch for each of its bytes: copied and with its keys to compare, and
/// both again as it read before #11030.
const COPIES_OF_A_RULE: usize = 6;

/// What it takes to compile a scrub rule, as the bytes that are read meanwhile.
const BYTES_TO_COMPILE: usize = 20_000;

/// A project's rules, compiled for a batch that has the memory for them.
///
/// # Errors
/// When other batches hold it: this one is not stored without its rules.
pub(super) fn compile_for_a_batch(
    rules: Vec<ScrubRule>,
    project_id: &str,
    signal: &str,
) -> Result<Vec<CompiledScrubRule>, ScrubRulesUnreadableError> {
    let bytes: usize = rules.iter().map(ScrubRule::bytes).sum();
    let memory = HeldRules::at_once(COPIES_OF_A_RULE * bytes).map_err(|refused| {
        ScrubRulesUnreadableError {
            project_id: project_id.to_string(),
            signal: signal.to_string(),
            reason: refused.to_string(),
        }
    })?;
    let mut compiled = read_now(rules.len(), BYTES_TO_COMPILE, || compile_scrub_rules(rules));
    for rule in &mut compiled {
        rule._memory = memory.clone();
    }
    Ok(compiled)
}

/// Compiles a list of `ScrubRule`s into linear-time `CompiledScrubRule`s sorted by `sort_order`.
pub fn compile_scrub_rules(mut rules: Vec<ScrubRule>) -> Vec<CompiledScrubRule> {
    rules.sort_by_key(|r| r.sort_order);
    let builtins = builtin_scrub_regexes();
    let mut room_for_patterns = MAX_OWN_PATTERNS_MB * 1024 * 1024;
    let overruns = Arc::default();
    let mut out = Vec::with_capacity(rules.len());
    for rule in rules {
        // A Sensitive Attribute Keys rule reads every key: it names none.
        let keys = match rule.pattern_type {
            ScrubPatternType::SensitiveKeys => ScrubRuleKeyMatcher::default(),
            _ => ScrubRuleKeyMatcher::new(&rule.attribute_keys),
        };

        let mut number_detectors = Vec::new();
        let (regex, own_pattern) = match rule.pattern_type {
            // One that names no attribute hides nothing.
            ScrubPatternType::NamedKeys if keys.is_empty() => continue,
            // Found by `scrub_built_in_patterns`, with Data Security's detectors.
            ScrubPatternType::NamedKeys
            | ScrubPatternType::Email
            | ScrubPatternType::CreditCard
            | ScrubPatternType::Ssn
            | ScrubPatternType::PhoneNumber
            | ScrubPatternType::PostalCode
            | ScrubPatternType::Coordinates
            | ScrubPatternType::IpAddress => (None, None),
            ScrubPatternType::SensitiveKeys => (builtins.sensitive_keys.clone(), None),
            ScrubPatternType::Custom => {
                // Compiled as stored: only an empty pattern is none. One that matches empty text
                // still scrubs: the API refuses to save it, but ingest scrubs with one saved
                // before.
                let pattern = rule.custom_regex.as_deref().unwrap_or_default();
                if pattern.is_empty() {
                    continue;
                }
                number_detectors = detectors_of_scrub_pattern(pattern);
                let room = &mut room_for_patterns;
                let own = OwnScrubPattern::of_rule(pattern, &rule.id, room, &overruns);
                (None, own)
            }
        };

        out.push(CompiledScrubRule {
            rule,
            regex,
            keys,
            own_pattern,
            number_detectors,
            own_pattern_only: false,
            _memory: HeldRules::default(),
        });
    }
    out
}

/// The rules as they read before #11030 (Node's `withOwnPhoneAndSsnPatterns`): since #11030 a
/// Phone Number or SSN rule hides what Data Security finds - an international number, a Social
/// Security number set apart by dots, a number in another script's digits - beside its own
/// pattern's matches; before, each hid its own pattern's matches alone. An exception found in a
/// log before #10434 was grouped by what the rules then left of it, and it is still found by
/// that: these rules leave it as they did then. `None` when the rules hold no Phone Number or SSN
/// rule: they read as they did.
pub fn with_own_phone_and_ssn_patterns(
    rules: &[CompiledScrubRule],
) -> Option<Vec<CompiledScrubRule>> {
    let reads_own_pattern = |rule: &ScrubRule| {
        matches!(
            rule.pattern_type,
            ScrubPatternType::PhoneNumber | ScrubPatternType::Ssn
        )
    };
    if !rules
        .iter()
        .any(|compiled| reads_own_pattern(&compiled.rule))
    {
        return None;
    }
    let mut earlier =
        compile_scrub_rules(rules.iter().map(|compiled| compiled.rule.clone()).collect());
    for compiled in &mut earlier {
        compiled.own_pattern_only = reads_own_pattern(&compiled.rule);
    }
    Some(earlier)
}

/// How many texts of one batch a rule's own pattern may take too long to read: after them the rule
/// hides every value it reads whole without running the pattern again, so one pattern takes a
/// batch's work no further (Node's `PatternWork` allowance for a batch).
pub const OWN_SCRUB_PATTERN_OVERRUNS_PER_BATCH: u32 = 8;

/// How many texts of one batch the own patterns of all its project's rules may take too long to
/// read together: after them every such rule hides what it reads whole.
const MAX_OVERRUNS_OF_A_BATCH: u32 = 32;

/// How many matches of a rule's own pattern are hidden one by one in a value. One with more is
/// hidden whole.
const MAX_OWN_MATCHES: usize = 1_000_000;

/// How many patterns that cannot be run are remembered as said before all are forgotten.
const MAX_LOGGED_SCRUB_PATTERNS: usize = 1_000;

/// The pattern of a Custom Regex rule, compiled for one batch of records: a JavaScript regular
/// expression, matched as JavaScript matches it (`compileScrubRuleCustomRegex`).
#[derive(Debug)]
pub struct OwnScrubPattern {
    regex: Arc<JsRegExp>,
    /// How many steps it compiles to.
    steps: usize,
    /// How many texts it took too long to read, or matched too often.
    overruns: AtomicU32,
    /// How many the patterns of the batch's rules did together.
    overruns_of_batch: Arc<AtomicU32>,
}

impl OwnScrubPattern {
    /// The pattern of the rule `rule_id`; none for one that cannot be run, which the log says once.
    fn of_rule(
        pattern: &str,
        rule_id: &str,
        room: &mut usize,
        overruns_of_batch: &Arc<AtomicU32>,
    ) -> Option<Self> {
        match Self::compiled(pattern, room) {
            Ok(regex) => Some(Self {
                regex,
                steps: steps_of(pattern, false),
                overruns: AtomicU32::new(0),
                overruns_of_batch: Arc::clone(overruns_of_batch),
            }),
            Err(reason) => {
                say_a_pattern_cannot_run(pattern, rule_id, &reason);
                None
            }
        }
    }

    /// `pattern`, in the `room` that all of its project's have, or why it cannot be run. Once one
    /// does not fit, none is compiled after it.
    fn compiled(pattern: &str, room: &mut usize) -> Result<Arc<JsRegExp>, String> {
        let no_room = || {
            format!(
                "does not fit in the {MAX_OWN_PATTERNS_MB} MB of memory that the patterns of a \
                 project's rules may take."
            )
        };
        if *room == 0 {
            return Err(no_room());
        }
        let regex = linear_regexp(pattern, "g").map_err(|refusal| match refusal {
            LinearRefusal::Syntax(reason) => {
                format!("is not a valid regular expression ({reason}).")
            }
            LinearRefusal::Problem(reason) => describe_pattern_problem_reason(reason).to_string(),
        })?;
        let left = room.checked_sub(regex.compiled_bytes());
        *room = left.unwrap_or(0);
        left.map(|_| regex).ok_or_else(no_room)
    }

    /// How many steps it compiles to.
    pub(crate) fn steps(&self) -> usize {
        self.steps
    }

    /// Every match in `text`; none told when finding them takes too long, when they are more than
    /// are hidden one by one, and once the batch's overruns are spent.
    fn ranges(&self, text: &str) -> Option<Vec<(usize, usize)>> {
        if self.overruns.load(Ordering::Relaxed) >= OWN_SCRUB_PATTERN_OVERRUNS_PER_BATCH
            || self.overruns_of_batch.load(Ordering::Relaxed) >= MAX_OVERRUNS_OF_A_BATCH
        {
            return None;
        }
        let found = self.regex.match_ranges_up_to(text, MAX_OWN_MATCHES + 1);
        let found = found.ok().filter(|found| found.len() <= MAX_OWN_MATCHES);
        if found.is_none() {
            self.overruns.fetch_add(1, Ordering::Relaxed);
            self.overruns_of_batch.fetch_add(1, Ordering::Relaxed);
        }
        found
    }
}

/// Says in the log, once for each pattern of a rule, that it cannot be run and what the rule does
/// instead. The pattern itself is not logged: it can hold what the rule is there to hide.
fn say_a_pattern_cannot_run(pattern: &str, rule_id: &str, reason: &str) {
    static SAID: Mutex<BTreeSet<(String, String)>> = parking_lot::const_mutex(BTreeSet::new());
    {
        let mut said = SAID.lock();
        if said.len() >= MAX_LOGGED_SCRUB_PATTERNS {
            said.clear();
        }
        if !said.insert((rule_id.to_string(), pattern.to_string())) {
            return;
        }
    }
    tracing::error!(
        scrub_rule_id = rule_id,
        "A scrub rule's custom pattern {reason} Until it is edited, the rule hides every value it reads whole."
    );
}

/// The whole of `input` as one range: none for an empty value.
pub(super) fn whole_value_range(input: &str) -> Vec<(usize, usize)> {
    if input.is_empty() {
        Vec::new()
    } else {
        vec![(0, input.len())]
    }
}

/// Whether an address is written plainly - ASCII, no escape - and so reads as it is written
/// (`isPlainAsciiAddress`).
pub(super) fn is_plain_ascii_address(address: &str) -> bool {
    !address.bytes().any(|byte| byte >= 0x80 || byte == b'%')
}

/// An address as one spelling for every way it is written (`ScrubIpAddress.canonicalize`), so the
/// same address always makes the same Hash token and the address vault keeps it once: an IPv4
/// address as it is, the IPv4 address an IPv4-mapped one stands for (`::ffff:203.0.113.7` and
/// `::ffff:cb00:7107` are `203.0.113.7`), any other IPv6 address in RFC 5952's form
/// (`2001:DB8:0:0:0:0:0:1` is `2001:db8::1`). One written in a percent-encoded URL is read with its
/// escapes read (`2001%3Adb8%3A%3A1` is `2001:db8::1`, #10467), and one typed in another script's
/// digits or wholly in fullwidth as the detectors read it (#11340). Text that is no address comes
/// back as it is.
pub fn canonicalize_ip(raw: &str) -> String {
    let read = if is_plain_ascii_address(raw) {
        raw.to_string()
    } else {
        let units = JsString::from(raw);
        JsString::from(fold_fullwidth_letters(&fold_digits(
            PercentDecodedText::readable_of(units.as_js()).units(),
        )))
        .to_string()
    };
    match trim_js(&read).parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => v6
            .to_ipv4_mapped()
            .map_or_else(|| v6.to_string(), |mapped| mapped.to_string()),
        Err(_) => raw.to_string(),
    }
}

/// HMAC-SHA256 of `data` under `key`.
pub(super) fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    ou_crypto::hmac_sha256_bytes(key, data)
}

/// Computes project-keyed HMAC scrub hash token (`[HASHED:<16-lower-hex>]`, never all digits).
pub fn scrub_hash_token(secret: &str, project_id: &str, value: &str) -> String {
    let pid = project_id.trim().to_lowercase();
    if pid.is_empty() {
        return SCRUB_REDACTED_TEXT.to_string();
    }
    let project_key = hmac_sha256(
        secret.as_bytes(),
        format!("{SCRUB_HASH_DERIVATION_LABEL}:{pid}").as_bytes(),
    );
    let digest_hex = hex::encode(hmac_sha256(&project_key, value.as_bytes()));

    // The first 16-hex chunk holding a hex letter (a-f), so the token never
    // reads as a 16-digit card number; Node's fallback for a digest of
    // digits alone (never seen: a chance in ten trillion) is kept.
    let all_digits_fallback = format!("f{}", &digest_hex[1..16]);
    let hex_part = (0..digest_hex.len() / 16)
        .map(|chunk| &digest_hex[chunk * 16..chunk * 16 + 16])
        .find(|chunk| !chunk.bytes().all(|b| b.is_ascii_digit()))
        .map_or(all_digits_fallback, str::to_string);
    format!("[HASHED:{hex_part}]")
}

/// Whether a match is written plainly - ASCII, no escape, and for a number no "+" a URL's query
/// string writes a space as - and so reads as it is written (`isPlainAsciiMatch`).
pub(super) fn is_plain_ascii_match(text: &str, disallows_plus: bool) -> bool {
    !text
        .bytes()
        .any(|byte| byte >= 0x80 || byte == b'%' || (disallows_plus && byte == b'+'))
}

/// A match as the value it reads as, for its Hash token and its mask (`ScrubAction.asItReads`),
/// so it makes the token and the mask the value written plainly makes: an email address in a
/// percent-encoded URL with its escapes read (`jane.doe%40acmecorp.io`, #10935) and one typed in
/// fullwidth in ASCII (#11385); a card, a phone number and a Social Security number in another
/// script's digits or typed wholly in fullwidth in ASCII digits and signs (#10960, #11030, #11115),
/// with another dash between its groups as a hyphen (#11385), and in a URL as its query string
/// reads it (`card=4539+1488+0343+6467` is `4539 1488 0343 6467`, #11199); a postal code so too, its
/// letters typed in fullwidth among them (#11502); a custom pattern's match with its escapes read,
/// in ASCII digits and letters (#11031, #11115). Anything else, and a value written plainly, as it
/// is.
pub fn scrub_match_as_it_reads(matched: &str, pattern_type: ScrubPatternType) -> String {
    let units = JsString::from(matched);
    let read = match pattern_type {
        ScrubPatternType::Email if !is_plain_ascii_match(matched, false) => {
            fold_fullwidth_letters(PercentDecodedText::readable_of(units.as_js()).units())
        }
        ScrubPatternType::CreditCard | ScrubPatternType::Ssn | ScrubPatternType::PhoneNumber
            if !is_plain_ascii_match(matched, true) =>
        {
            fold_fullwidth_forms(&fold_digits(
                PlusAsSpaceText::readable_of(units.as_js()).units(),
            ))
        }
        ScrubPatternType::PostalCode if !is_plain_ascii_match(matched, true) => {
            fold_fullwidth_letters(&fold_fullwidth_forms(&fold_digits(
                PlusAsSpaceText::readable_of(units.as_js()).units(),
            )))
        }
        ScrubPatternType::Custom if !is_plain_ascii_match(matched, false) => {
            fold_fullwidth_letters(&fold_digits(
                PercentDecodedText::readable_of(units.as_js()).units(),
            ))
        }
        _ => return matched.to_string(),
    };
    JsString::from(read).to_string()
}

/// What Mask leaves of an IPv6 address: its eight groups, and none of its digits.
pub(super) const IPV6_ADDRESS_MASK: &str = "****:****:****:****:****:****:****:****";

/// What Mask leaves of an IPv4 address: its four parts, and none of its digits.
pub(super) const IPV4_ADDRESS_MASK: &str = "***.***.***.***";

/// A value's first and last characters, whole, and at least three stars between them: three stars
/// for a value of two characters or fewer, which keeping both ends would keep whole
/// (`maskKeepingEnds`). The stars are as many as the UTF-16 code units between the ends.
pub(super) fn mask_keeping_ends(value: &str) -> String {
    let (Some(first), Some(last)) = (value.chars().next(), value.chars().next_back()) else {
        return "***".to_string();
    };
    let length = value.encode_utf16().count();
    let ends = first.len_utf16() + last.len_utf16();
    if ends >= length {
        return "***".to_string();
    }
    format!("{first}{}{last}", "*".repeat((length - ends).max(3)))
}

/// The last four digits of a match as it reads, in ASCII whatever their script, and none of an
/// escape's (`digitsOnly`): none when it holds fewer.
pub(super) fn last_four_digits(value: &str, pattern_type: ScrubPatternType) -> Option<String> {
    let read = scrub_match_as_it_reads(value, pattern_type);
    let digits = digits_only(JsString::from(read.as_str()).as_js()).to_string();
    (digits.len() >= 4).then(|| digits[digits.len() - 4..].to_string())
}

/// What Mask leaves of a match of a pattern type (`ScrubAction.mask`): an email's first character
/// and domain ending, a card's, phone number's or Social Security number's last four digits, an IP
/// address's shape and none of its digits, anything else its first and last characters - each of
/// the value as it reads ([`scrub_match_as_it_reads`]).
pub fn scrub_mask_value(value: &str, pattern_type: ScrubPatternType) -> String {
    match pattern_type {
        ScrubPatternType::Email => {
            let address = scrub_match_as_it_reads(value, pattern_type);
            let masked = address
                .find('@')
                .filter(|&at| at > 0)
                .and_then(|at| address.rfind('.').filter(|&dot| dot > at))
                .and_then(|dot| {
                    let first = address.chars().next()?;
                    Some(format!("{first}***@***{}", &address[dot..]))
                });
            masked.unwrap_or_else(|| "***@***.***".to_string())
        }
        ScrubPatternType::CreditCard => last_four_digits(value, pattern_type).map_or_else(
            || "****-****-****-****".to_string(),
            |last| format!("****-****-****-{last}"),
        ),
        ScrubPatternType::Ssn => last_four_digits(value, pattern_type).map_or_else(
            || "***-**-****".to_string(),
            |last| format!("***-**-{last}"),
        ),
        ScrubPatternType::PhoneNumber => last_four_digits(value, pattern_type).map_or_else(
            || "***-***-****".to_string(),
            |last| format!("***-***-{last}"),
        ),
        // Its shape and none of its digits: an IPv4 address's four parts, an IPv6 address's eight
        // groups; an IPv4-mapped address is an IPv4 address (`ScrubIpAddress.mask`).
        ScrubPatternType::IpAddress => {
            if (is_plain_ascii_address(value) && !value.contains(':'))
                || !canonicalize_ip(value).contains(':')
            {
                IPV4_ADDRESS_MASK.to_string()
            } else {
                IPV6_ADDRESS_MASK.to_string()
            }
        }
        ScrubPatternType::Custom | ScrubPatternType::PostalCode => {
            mask_keeping_ends(&scrub_match_as_it_reads(value, pattern_type))
        }
        _ => mask_keeping_ends(value),
    }
}

pub(super) fn apply_scrub_action_recording(
    matched: &str,
    rule: &ScrubRule,
    project_id: &str,
    secret: &str,
    recorded_addresses: Option<&mut Vec<(String, String)>>,
) -> String {
    match rule.scrub_action {
        ScrubActionType::Redact => SCRUB_REDACTED_TEXT.to_string(),
        ScrubActionType::Mask => scrub_mask_value(matched, rule.pattern_type),
        ScrubActionType::Hash => {
            if rule.pattern_type == ScrubPatternType::IpAddress {
                let canonical = canonicalize_ip(matched);
                let token = scrub_hash_token(secret, project_id, &canonical);
                if let Some(out) = recorded_addresses {
                    out.push((token.clone(), canonical));
                }
                token
            } else {
                scrub_hash_token(
                    secret,
                    project_id,
                    &scrub_match_as_it_reads(matched, rule.pattern_type),
                )
            }
        }
    }
}

pub(super) fn apply_scrub_action(
    matched: &str,
    rule: &ScrubRule,
    project_id: &str,
    secret: &str,
) -> String {
    apply_scrub_action_recording(matched, rule, project_id, secret, None)
}

/// The finder of a built-in pattern type, built on Data Security's detectors
/// (`compileBuiltInScrubPattern`): Email Address, Credit Card, Phone Number, SSN, Postal Code,
/// Coordinates and IP Address. None for a custom pattern and a rule of keys.
pub fn built_in_finder(pattern_type: ScrubPatternType) -> Option<BuiltInFinder> {
    match pattern_type {
        ScrubPatternType::Email => Some(BuiltInFinder::Email),
        ScrubPatternType::CreditCard => Some(BuiltInFinder::CreditCard),
        ScrubPatternType::PhoneNumber => Some(BuiltInFinder::PhoneNumber),
        ScrubPatternType::Ssn => Some(BuiltInFinder::Ssn),
        ScrubPatternType::PostalCode => Some(BuiltInFinder::PostalCode),
        ScrubPatternType::Coordinates => Some(BuiltInFinder::Coordinates),
        ScrubPatternType::IpAddress => Some(BuiltInFinder::IpAddress),
        ScrubPatternType::SensitiveKeys
        | ScrubPatternType::NamedKeys
        | ScrubPatternType::Custom => None,
    }
}

/// Where a rule that reads values finds what it hides in `input`, as byte ranges, left to right:
/// a built-in pattern's matches and what Data Security's detectors find of its type
/// (`scrub_built_in_patterns`) - an IP Address rule's public and documentation addresses among
/// them - and a custom pattern's matches.
pub(super) fn scrub_ranges(input: &str, compiled: &CompiledScrubRule) -> Vec<(usize, usize)> {
    if let Some(finder) = built_in_finder(compiled.rule.pattern_type) {
        if compiled.own_pattern_only {
            return finder.find_own_pattern(input).unwrap_or_default();
        }
        return finder.find(input, false);
    }
    // A rule of keys reads no value.
    if compiled.rule.pattern_type != ScrubPatternType::Custom {
        return Vec::new();
    }
    // A value its pattern cannot answer for is hidden whole, as Node hid one its matcher could not
    // finish reading.
    compiled
        .own_pattern
        .as_ref()
        .and_then(|pattern| custom_ranges(input, pattern))
        .unwrap_or_else(|| whole_value_range(input))
}

/// Whether a text may read otherwise than as written, in a way a custom pattern reads it
/// (`mayReadOtherwise`): an escape, a "+", a digit beyond ASCII, a number's fullwidth sign or
/// separator or another dash between two digits, or some of a value typed in fullwidth letters.
/// Nearly no text does, and is read as written alone.
pub(super) fn may_read_otherwise(text: &str) -> bool {
    if text.as_bytes().contains(&b'%') || text.as_bytes().contains(&b'+') {
        return true;
    }
    if !text.chars().any(|character| u32::from(character) >= 0x0660) {
        return false;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    has_digit_beyond_ascii(&units)
        || holds_fullwidth_form_of_a_number(&units)
        || holds_fullwidth_letters_of_a_value(&units)
}

/// Byte ranges of `text`, from left to right, as ranges of its UTF-16 code units.
fn byte_ranges_to_utf16(text: &str, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // Each place is counted on from the one before it, so the text is read once for all of them.
    let (mut counted, mut units) = (0, 0);
    let mut unit_at = |byte: usize| {
        units += text.get(counted..byte)?.encode_utf16().count();
        counted = byte;
        Some(units)
    };
    ranges
        .iter()
        .filter_map(|&(start, end)| Some((unit_at(start)?, unit_at(end)?)))
        .collect()
}

/// Where a custom pattern finds its matches in `input`, as byte ranges, left to right
/// (`ReadingsScrubRegExp.matchRanges`, #11031, #11033, #11199, #11115, #11385): as written, and in
/// every reading Data Security's detectors read a value in - with its percent-escapes read, as a
/// URL's query string reads it, with every script's digits read by their values, with its
/// fullwidth forms and letters read - each match placed on the characters the text writes it with,
/// escapes and "+"s and fullwidth forms and all; what two readings share is one match. A text that
/// reads only as written is read as before, an empty match kept; in another reading a match of no
/// text hides nothing. None when the pattern takes too long to answer.
pub(super) fn custom_ranges(input: &str, pattern: &OwnScrubPattern) -> Option<Vec<(usize, usize)>> {
    if !may_read_otherwise(input) {
        return pattern.ranges(input);
    }
    let units = JsString::from(input);
    let readings = TextReadings::new(units.as_js());
    let every = readings.readings_for(ReadingNeeds::EVERY);
    if every.len() <= 1 {
        return pattern.ranges(input);
    }
    let mut found = Vec::new();
    for reading in every {
        let text = reading.text().to_string();
        let matches: Vec<(usize, usize)> = pattern
            .ranges(&text)?
            .into_iter()
            .filter(|(start, end)| end > start)
            .collect();
        for (start, end) in byte_ranges_to_utf16(&text, &matches) {
            found.push((reading.to_written(start), reading.to_written(end)));
        }
    }
    Some(utf16_ranges_to_bytes(input, &merge_ranges(found)))
}

/// Whether a custom pattern, as written, finds the whole of a text as one match - or takes too long
/// to say, and hides it whole.
fn custom_matches_whole(pattern: &OwnScrubPattern, text: &str) -> bool {
    pattern
        .ranges(text)
        .is_none_or(|found| found.contains(&(0, text.len())))
}

/// A custom pattern's match as the reading it was found in reads it, for Mask and Hash
/// (`ReadingsScrubRegExp.readMatch`, #11199): as written - Mask and Hash read its escapes and
/// every script's digits, as they always have - unless the pattern finds it whole only with its
/// "+"s read as the spaces a query string writes them for: then as it reads so, `DE44+5001+0517`
/// as `DE44 5001 0517`, so its mask is the value's and its token the one the value written
/// plainly has. A "+" the pattern matches as written - a base64 key's, `jane+news@example.com`'s -
/// is the value's own, and stays.
fn custom_read_match(pattern: &OwnScrubPattern, matched: &str) -> String {
    let units = JsString::from(matched);
    let decoded = PercentDecodedText::readable_of(units.as_js()).to_string();
    if !decoded.contains('+') {
        return matched.to_string();
    }
    let folded = |text: &str| JsString::from(fold_digits(JsString::from(text).units())).to_string();
    let forms = |text: &str| {
        JsString::from(fold_fullwidth_forms(&fold_digits(
            JsString::from(text).units(),
        )))
        .to_string()
    };
    let as_written = [
        matched.to_string(),
        decoded.clone(),
        folded(matched),
        folded(&decoded),
        forms(matched),
        forms(&decoded),
    ];
    if as_written
        .iter()
        .any(|reading| custom_matches_whole(pattern, reading))
    {
        return matched.to_string();
    }
    let spaced = PlusAsSpaceText::readable_of(units.as_js()).to_string();
    if spaced == decoded {
        return matched.to_string();
    }
    if [spaced.clone(), folded(&spaced), forms(&spaced)]
        .iter()
        .any(|reading| custom_matches_whole(pattern, reading))
    {
        return spaced;
    }
    matched.to_string()
}

/// What a rule leaves in place of a match it found: its action on the match as the match reads - a
/// custom pattern's as the reading it was found in reads it ([`custom_read_match`]).
pub(super) fn apply_rule_action_recording(
    matched: &str,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    recorded_addresses: Option<&mut Vec<(String, String)>>,
) -> String {
    let read = match (compiled.rule.scrub_action, compiled.own_pattern.as_ref()) {
        (ScrubActionType::Mask | ScrubActionType::Hash, Some(pattern)) => {
            Cow::Owned(custom_read_match(pattern, matched))
        }
        _ => Cow::Borrowed(matched),
    };
    apply_scrub_action_recording(
        &read,
        &compiled.rule,
        project_id,
        secret,
        recorded_addresses,
    )
}

/// Whether a rule finds what it hides in `text`, as ingest finds it when it scrubs a value
/// (`ScrubRegExp.matchRanges` holds a match): an IP Address rule a public or documentation
/// address, a built-in pattern its own pattern's matches and what Data Security's detectors find
/// of its type, a Custom rule a match of its pattern. False for a rule that reads keys rather than
/// values (Sensitive Attribute Keys, Named Attributes): what it hides is told by the key.
pub fn does_scrub_rule_find(compiled: &CompiledScrubRule, text: &str) -> bool {
    does_scrub_rule_find_under_key(compiled, None, text)
}

/// Whether a rule finds what it hides in `text` held under `key`, as ingest reads an attribute's
/// value there (`scrubRegExpUnderKey`, #11383): a Phone Number rule a national number alone under
/// `user.phone`, an SSN rule nine digits under `customer.ssn`, a Postal Code rule a ZIP code under
/// `address.zip`, and in the JSON text of a list or a map what its own words name (#11500). No
/// key, or a key that names nothing, reads a text as [`does_scrub_rule_find`].
pub fn does_scrub_rule_find_under_key(
    compiled: &CompiledScrubRule,
    key: Option<&str>,
    text: &str,
) -> bool {
    let mut hide = |_: &str| String::new();
    hide_in_value(text, key.as_slice(), HeldValue::Text, compiled, &mut hide).is_some()
}

/// Where a Custom Regex rule finds what it hides in a number sent as one, held under `keys`: a
/// value of the type "Scrub it" made its pattern for, checked as the type checks it (#11565), and
/// under an attribute the rule names, its pattern's matches (`readsNumbersOfNamed`). A pattern
/// alone fits most numbers of its length, a timestamp among them, and those stay.
fn custom_number_ranges(
    digits: &str,
    keys: &[&str],
    compiled: &CompiledScrubRule,
) -> Vec<(usize, usize)> {
    if !compiled.number_detectors.is_empty() {
        let units = JsString::from(digits);
        let readings = TextReadings::new(units.as_js());
        let found = compiled
            .number_detectors
            .iter()
            .flat_map(|detector| {
                find_detector_ranges(std::slice::from_ref(detector), &readings, &HashSet::new())
            })
            .collect::<Vec<_>>();
        if !found.is_empty() {
            return utf16_ranges_to_bytes(digits, &merge_ranges(found));
        }
    }
    if keys.iter().any(|key| compiled.keys.matches(key)) {
        scrub_ranges(digits, compiled)
    } else {
        Vec::new()
    }
}

/// What a value a rule reads is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldValue {
    /// A text: a body, a name, an attribute's text, the JSON text of a list or a map among them.
    Text,
    /// A number that is read as one: one with decimals, one of a session replay, and to a Credit
    /// Card rule a whole one too. To any other rule a whole number is the text of its digits.
    Number,
    /// A list or a map sent as one, and stored as its JSON text: every rule reads its texts one by
    /// one, and never a key.
    Nested,
}

/// What `compiled` leaves of a value held under every one of `keys` at once, and how many pieces
/// of it the rule hid; none when it hid nothing. `hide` makes the rule's text of a match. A text
/// that is the JSON text of a list or a map stays one (`scrub_json_text`).
///
/// A rule whose type Data Security also finds by a field's name or a word beside a value - Credit
/// Card, Phone Number, SSN, Postal Code, Coordinates - reads a value as Data Security reads it
/// (`scrubRegExpUnderKeys`, `readsUnderKey`, #11383, #11500, #11502):
///
/// - a text under a key whose name names the type is read with the name for the word every
///   candidate needs, and whole by the type's shape: a national number alone under `user.phone`,
///   nine digits under `customer.ssn`, `020 1234 5678` under `phone_number`; under any other key, or
///   none, a text is read alone;
/// - a list or a map sent as one is read as the JSON text the table stores it as too, with its own
///   words - a map's key is a word right beside its value,
///   `[{"system":"phone","value":"02012345678"}]` - and with the key's name when it names the type.
///   What the type's detectors find there is hidden in the texts and the numbers that hold it, and
///   each text is read alone as well;
/// - a number sent as one is read as its text under a key that names the type, and under any other
///   key only where the type's detectors find a value in its digits alone, a card number's
///   (`readsNumberAlone`, #11565): a timestamp, a count or an id stays the number it is.
///
/// A Custom Regex rule reads a list or a map so too, and a number as [`custom_number_ranges`] says.
/// Any other rule reads the texts of a list or a map one by one, and no number.
fn hide_in_value(
    input: &str,
    keys: &[&str],
    held: HeldValue,
    compiled: &CompiledScrubRule,
    hide: &mut dyn FnMut(&str) -> String,
) -> Option<(String, u64)> {
    let is_custom = compiled.rule.pattern_type == ScrubPatternType::Custom;
    // A rule read as before #11030 reads its own pattern alone, wherever the value is held.
    let finder = built_in_finder(compiled.rule.pattern_type)
        .filter(|finder| finder.reads_under_key() && !compiled.own_pattern_only);
    if held == HeldValue::Number && finder.is_none() && !is_custom {
        return None;
    }
    let hinted = finder.is_some_and(|finder| {
        keys.iter()
            .any(|key| does_key_name(key, finder.data_type_id()))
    });
    let find = |text: &str| match (finder, held) {
        (Some(finder), HeldValue::Text | HeldValue::Number) if hinted => finder.find(text, true),
        (Some(finder), HeldValue::Number) => finder.find_by_detectors(text, false),
        (None, HeldValue::Number) => custom_number_ranges(text, keys, compiled),
        _ => scrub_ranges(text, compiled),
    };
    let mut rule = PatternRule::new(&find, hide, is_custom);
    let scrubbed = if held == HeldValue::Nested {
        // A custom pattern that takes too long to read the JSON text finds nothing there: each
        // text is read alone then, and the numbers are kept.
        let found = match (finder, compiled.own_pattern.as_ref()) {
            (Some(finder), _) => finder.find_by_detectors(input, hinted),
            (None, Some(pattern)) => custom_ranges(input, pattern).unwrap_or_default(),
            (None, None) => Vec::new(),
        };
        scrub_list_or_map(input, &found, &mut rule)
    } else {
        scrub_text(input, &mut rule)
    }?;
    Some((scrubbed, rule.hidden()))
}

/// What the rules hide in one record, one rule after the other.
pub(super) struct HiddenInRecord {
    /// What their marks may still add to it.
    pub(super) room: RoomForRules,
    /// Each address an IP Address Hash rule hid, and its token; none where nobody asks for them.
    pub(super) addresses: Option<Vec<(String, String)>>,
}

impl HiddenInRecord {
    /// Nothing yet, in a record whose texts take `texts` bytes.
    pub(super) fn of(texts: usize, keeps_addresses: bool) -> Self {
        Self::for_up_to(LONGEST_FOR_A_RECORD, texts, keeps_addresses)
    }

    /// As [`Self::of`], by rules that have `longest` for it.
    pub(super) fn for_up_to(longest: Duration, texts: usize, keeps_addresses: bool) -> Self {
        Self {
            room: RoomForRules::for_up_to(longest, texts),
            addresses: keeps_addresses.then(Vec::new),
        }
    }
}

/// What a rule leaves of a value held under `keys`, its action on each match, and how many pieces
/// of it it hid; none when it hid nothing ([`hide_in_value`]). A match is taken out without a
/// mark once there is no room in the record for one that is longer.
pub(super) fn scrub_value_under_keys(
    input: &str,
    keys: &[&str],
    held: HeldValue,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    hidden: &mut HiddenInRecord,
) -> Option<(String, u64)> {
    let HiddenInRecord { room, addresses } = hidden;
    let mut hide = |matched: &str| {
        let mark =
            apply_rule_action_recording(matched, compiled, project_id, secret, addresses.as_mut());
        let more = mark.len().saturating_sub(matched.len());
        if room.take(more) {
            mark
        } else {
            String::new()
        }
    };
    hide_in_value(input, keys, held, compiled, &mut hide)
}

/// The longest text of a session replay recording the rules read, in UTF-16 code units
/// (`MAX_SCANNED_STRING_LENGTH`): an inlined stylesheet of megabytes is no place a person's text
/// sits, and reading it with every rule of the project is a real cost. Longer ones are counted
/// as skipped, never silently passed over.
pub const MAX_REPLAY_SCANNED_TEXT_UNITS: usize = 64 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_patterns_of_a_batch_share_what_takes_too_long(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (mut room, overruns) = (usize::MAX, Arc::default());
        let mut of_rule = |pattern| OwnScrubPattern::of_rule(pattern, "r", &mut room, &overruns);
        // Reading so many letters with it takes more steps than there are for a text.
        let slow = of_rule(r"b(?=a)(?:a?){900}").ok_or("a pattern")?;
        let usual = of_rule("EMP-[0-9]{6}").ok_or("a pattern")?;
        let long = format!("b{}", "a".repeat(12_000));

        overruns.store(MAX_OVERRUNS_OF_A_BATCH - 2, Ordering::Relaxed);
        assert_eq!(slow.ranges(&long), None);
        assert_eq!(usual.ranges("EMP-123456"), Some(vec![(0, 10)]));
        // The last one that there is for all of them.
        assert_eq!(slow.ranges(&long), None);
        assert_eq!(usual.ranges("EMP-123456"), None);
        Ok(())
    }
}
