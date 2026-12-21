//! Scrubbing rule definitions, compilation, regex/HMAC/masking, and JSON traversal.

use super::*;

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
    /// Explicit attribute key names (required for `NamedKeys`; optional narrowing for pattern rules).
    pub attribute_keys: Vec<String>,
    /// Evaluation sort order ascending.
    pub sort_order: i32,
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
#[derive(Debug, Default)]
pub struct InMemoryScrubRuleStore {
    pub(super) log_rules: parking_lot::Mutex<HashMap<String, Vec<ScrubRule>>>,
    pub(super) trace_rules: parking_lot::Mutex<HashMap<String, Vec<ScrubRule>>>,
    pub(super) fail_projects: parking_lot::Mutex<HashSet<String>>,
}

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

/// Sidecar records accumulated during scrubbing of a batch: per-rule value change counts
/// (`ScrubRuleValueCountV1`) plus optional Security Events vault entries
/// (`SecurityAddressVaultV1`, `SecurityUserVaultV1`) when enabled for the batch (`#16140`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScrubSidecars {
    /// Per-rule value change counts for `ScrubRuleValueCountV1`.
    pub value_counts: Vec<ScrubRuleValueCountV1>,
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
    /// Linear-time `regex-automata` matcher: a custom pattern's, a Sensitive Attribute Keys
    /// rule's key denylist. `None` for `NamedKeys` and for the built-in patterns
    /// `scrub_built_in_patterns` finds.
    pub regex: Option<Regex>,
    /// The attributes the rule names: those a Named Attributes rule hides,
    /// or the only ones a pattern rule reads (none: it reads every one).
    pub keys: ScrubRuleKeyMatcher,
    /// A Custom Regex rule's pattern with a look-ahead or a look-behind, which the linear-time
    /// matcher has not and Node's `LinearRegExp` ran (see [`LookAroundScrubPattern`]).
    pub look_around: Option<LookAroundScrubPattern>,
    /// A Custom Regex rule whose pattern no matcher here runs: it hides every value it reads
    /// whole, rather than letting through what it was saved to hide.
    pub hides_whole_values: bool,
    /// A Phone Number or SSN rule read as it was before #11030: its own pattern's matches alone,
    /// without what Data Security finds ([`with_own_phone_and_ssn_patterns`]).
    pub own_pattern_only: bool,
}

/// A rule's keys, compiled once for every attribute a record holds
/// (`ScrubRuleKeyMatcher`): a key names an attribute exactly, or by a
/// dotted prefix (`user` names `user.email` and `user[].email`), compared as
/// [`compared_scrub_rule_key`] compares them.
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

/// The pattern a rule's own regular expression holds: the key denylist of a Sensitive Attribute
/// Keys rule. The built-in patterns are found by `scrub_built_in_patterns`, with Data Security's
/// detectors.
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

/// Compiles a list of `ScrubRule`s into linear-time `CompiledScrubRule`s sorted by `sort_order`.
pub fn compile_scrub_rules(mut rules: Vec<ScrubRule>) -> Vec<CompiledScrubRule> {
    rules.sort_by_key(|r| r.sort_order);
    let builtins = builtin_scrub_regexes();
    let mut out = Vec::with_capacity(rules.len());
    for rule in rules {
        // A Sensitive Attribute Keys rule reads every key: it names none.
        let keys = match rule.pattern_type {
            ScrubPatternType::SensitiveKeys => ScrubRuleKeyMatcher::default(),
            _ => ScrubRuleKeyMatcher::new(&rule.attribute_keys),
        };

        let regex = match rule.pattern_type {
            ScrubPatternType::NamedKeys => {
                if !keys.is_empty() {
                    out.push(CompiledScrubRule {
                        rule,
                        regex: None,
                        keys,
                        look_around: None,
                        hides_whole_values: false,
                        own_pattern_only: false,
                    });
                }
                continue;
            }
            // Found by `scrub_built_in_patterns`, with Data Security's detectors.
            ScrubPatternType::Email
            | ScrubPatternType::CreditCard
            | ScrubPatternType::Ssn
            | ScrubPatternType::PhoneNumber
            | ScrubPatternType::PostalCode
            | ScrubPatternType::Coordinates
            | ScrubPatternType::IpAddress => None,
            ScrubPatternType::SensitiveKeys => builtins.sensitive_keys.clone(),
            ScrubPatternType::Custom => {
                // Compiled as stored, as Node's compileScrubRuleCustomRegex
                // compiles it: only an empty pattern is none.
                let pat = rule.custom_regex.as_deref().unwrap_or("");
                if pat.is_empty() {
                    continue;
                }
                // One that matches empty text still scrubs: the API refuses
                // to save it, but ingest scrubs with one saved before.
                match Regex::new(pat) {
                    Ok(re) => Some(re),
                    Err(_) => {
                        // A look-ahead or a look-behind, which Node's LinearRegExp ran and
                        // the linear-time matcher has not, runs on the bounded backtracking
                        // matcher. A pattern neither runs hides each value it reads whole.
                        let look_around =
                            compile_look_around_scrub_pattern(pat).map(LookAroundScrubPattern::new);
                        let hides_whole_values = look_around.is_none();
                        out.push(CompiledScrubRule {
                            rule,
                            regex: None,
                            keys,
                            look_around,
                            hides_whole_values,
                            own_pattern_only: false,
                        });
                        continue;
                    }
                }
            }
        };

        out.push(CompiledScrubRule {
            rule,
            regex,
            keys,
            look_around: None,
            hides_whole_values: false,
            own_pattern_only: false,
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

/// How many steps one search of a look-around scrub pattern may backtrack: past it the value
/// is hidden whole, as Node hid a value its `LinearRegExp` could not finish reading
/// (`PatternWorkLimitError`: "a scrub rule scrubs the whole value").
pub const LOOK_AROUND_SCRUB_BACKTRACK_LIMIT: usize = 100_000;

/// How many searches of one compiled look-around pattern may run past their limit: after them
/// the pattern hides every value it reads whole without being run again, so one pattern takes
/// a batch's work no further (Node's `PatternWork` allowance for a batch).
pub const LOOK_AROUND_SCRUB_OVERRUNS_PER_BATCH: u32 = 8;

/// A Custom Regex rule's pattern with a look-ahead or a look-behind, compiled for one batch of
/// records: run by a backtracking matcher held to [`LOOK_AROUND_SCRUB_BACKTRACK_LIMIT`] steps a
/// search and [`LOOK_AROUND_SCRUB_OVERRUNS_PER_BATCH`] searches past it.
#[derive(Debug)]
pub struct LookAroundScrubPattern {
    pub(super) regex: fancy_regex::Regex,
    pub(super) overruns: AtomicU32,
}

impl LookAroundScrubPattern {
    /// The pattern, with none of its batch's work spent.
    pub fn new(regex: fancy_regex::Regex) -> Self {
        Self {
            regex,
            overruns: AtomicU32::new(0),
        }
    }

    /// Every match in `input`, as a global JavaScript pattern finds them (see
    /// [`js_global_matches`]), the text before each search read by its look-behinds. The whole
    /// value when a search cannot be finished within its limit, and once the batch's overruns
    /// are spent.
    pub(super) fn ranges(&self, input: &str) -> Vec<(usize, usize)> {
        if self.overruns.load(Ordering::Relaxed) >= LOOK_AROUND_SCRUB_OVERRUNS_PER_BATCH {
            return whole_value_range(input);
        }
        let mut ranges = Vec::new();
        let mut from = 0usize;
        while from <= input.len() {
            match self.regex.find_from_pos(input, from) {
                Ok(Some(m)) => {
                    let (start, end) = (m.start(), m.end());
                    ranges.push((start, end));
                    from = if start == end {
                        match input[end..].chars().next() {
                            Some(c) => end + c.len_utf8(),
                            None => break,
                        }
                    } else {
                        end
                    };
                }
                Ok(None) => break,
                Err(_) => {
                    self.overruns.fetch_add(1, Ordering::Relaxed);
                    return whole_value_range(input);
                }
            }
        }
        ranges
    }
}

/// A Custom Regex pattern that the linear-time matcher cannot compile, compiled for the matcher
/// that runs look-aheads and look-behinds (JavaScript's `(?=`, `(?!`, `(?<=`, `(?<!`, as Node's
/// `LinearRegExp` ran them), held to [`LOOK_AROUND_SCRUB_BACKTRACK_LIMIT`] steps a search.
/// `None` for one that does not compile there either, and for one that refers back to what a
/// group matched (`\1`, `\k<name>`), which Node's matcher refused as well.
pub fn compile_look_around_scrub_pattern(pattern: &str) -> Option<fancy_regex::Regex> {
    if refers_back_to_a_group(pattern) {
        return None;
    }
    fancy_regex::RegexBuilder::new(pattern)
        .backtrack_limit(LOOK_AROUND_SCRUB_BACKTRACK_LIMIT)
        .build()
        .ok()
}

/// Whether a pattern refers back to what an earlier group matched (`\1` to `\9`, `\k<name>`)
/// outside a character class: Node's `LinearRegExp` refused such a pattern (`BackReference`).
pub fn refers_back_to_a_group(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('1'..='9') if !in_class => return true,
                Some('k') if !in_class && chars.peek() == Some(&'<') => return true,
                _ => {}
            },
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            _ => {}
        }
    }
    false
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

/// Every match of `re` in `input` as a global JavaScript pattern finds them
/// (`String.prototype.replace`, Node's `LinearRegExp`): left to right, none
/// overlapping, an empty match kept even right after another match, and
/// the next search after an empty match one character on. (Node moves one
/// UTF-16 unit on, which can put a match between a surrogate pair's halves;
/// text here holds whole characters only.)
pub(super) fn js_global_matches<'a>(
    re: &'a Regex,
    input: &'a str,
) -> impl Iterator<Item = regex_automata::Match> + 'a {
    let mut from = Some(0usize);
    std::iter::from_fn(move || {
        let m = re.search(&regex_automata::Input::new(input).range(from?..))?;
        from = if m.is_empty() {
            input[m.end()..]
                .chars()
                .next()
                .map(|c| m.end() + c.len_utf8())
        } else {
            Some(m.end())
        };
        Some(m)
    })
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
    if compiled.hides_whole_values {
        return whole_value_range(input);
    }
    if compiled.rule.pattern_type == ScrubPatternType::Custom {
        return custom_ranges(input, compiled);
    }
    match compiled.look_around.as_ref() {
        Some(pattern) => pattern.ranges(input),
        None => compiled
            .regex
            .iter()
            .flat_map(|re| js_global_matches(re, input))
            .map(|m| (m.start(), m.end()))
            .collect(),
    }
}

/// What a custom rule's pattern finds in a text as it is written: its look-around matcher's
/// matches, or its linear-time one's.
pub(super) fn custom_matches_in(compiled: &CompiledScrubRule, text: &str) -> Vec<(usize, usize)> {
    match (compiled.look_around.as_ref(), compiled.regex.as_ref()) {
        (Some(pattern), _) => pattern.ranges(text),
        (None, Some(re)) => js_global_matches(re, text)
            .map(|m| (m.start(), m.end()))
            .collect(),
        (None, None) => Vec::new(),
    }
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

/// Byte ranges of `text` as ranges of its UTF-16 code units.
pub(super) fn byte_ranges_to_utf16(text: &str, ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let unit_at = |byte: usize| text.get(..byte).map(|before| before.encode_utf16().count());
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
/// text hides nothing.
pub(super) fn custom_ranges(input: &str, compiled: &CompiledScrubRule) -> Vec<(usize, usize)> {
    if !may_read_otherwise(input) {
        return custom_matches_in(compiled, input);
    }
    let units = JsString::from(input);
    let readings = TextReadings::new(units.as_js());
    let every = readings.readings_for(ReadingNeeds::EVERY);
    if every.len() <= 1 {
        return custom_matches_in(compiled, input);
    }
    let mut found = Vec::new();
    for reading in every {
        let text = reading.text().to_string();
        let matches: Vec<(usize, usize)> = custom_matches_in(compiled, &text)
            .into_iter()
            .filter(|(start, end)| end > start)
            .collect();
        for (start, end) in byte_ranges_to_utf16(&text, &matches) {
            found.push((reading.to_written(start), reading.to_written(end)));
        }
    }
    utf16_ranges_to_bytes(input, &merge_ranges(found))
}

/// Whether a custom pattern, as written, finds the whole of a text as one match.
pub(super) fn custom_matches_whole(compiled: &CompiledScrubRule, text: &str) -> bool {
    custom_matches_in(compiled, text)
        .iter()
        .any(|&(start, end)| start == 0 && end == text.len())
}

/// A custom pattern's match as the reading it was found in reads it, for Mask and Hash
/// (`ReadingsScrubRegExp.readMatch`, #11199): as written - Mask and Hash read its escapes and
/// every script's digits, as they always have - unless the pattern finds it whole only with its
/// "+"s read as the spaces a query string writes them for: then as it reads so, `DE44+5001+0517`
/// as `DE44 5001 0517`, so its mask is the value's and its token the one the value written
/// plainly has. A "+" the pattern matches as written - a base64 key's, `jane+news@example.com`'s -
/// is the value's own, and stays.
pub(super) fn custom_read_match(compiled: &CompiledScrubRule, matched: &str) -> String {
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
        .any(|reading| custom_matches_whole(compiled, reading))
    {
        return matched.to_string();
    }
    let spaced = PlusAsSpaceText::readable_of(units.as_js()).to_string();
    if spaced == decoded {
        return matched.to_string();
    }
    if [spaced.clone(), folded(&spaced), forms(&spaced)]
        .iter()
        .any(|reading| custom_matches_whole(compiled, reading))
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
    let reads_as = matches!(
        compiled.rule.scrub_action,
        ScrubActionType::Mask | ScrubActionType::Hash
    ) && compiled.rule.pattern_type == ScrubPatternType::Custom;
    if reads_as {
        apply_scrub_action_recording(
            &custom_read_match(compiled, matched),
            &compiled.rule,
            project_id,
            secret,
            recorded_addresses,
        )
    } else {
        apply_scrub_action_recording(
            matched,
            &compiled.rule,
            project_id,
            secret,
            recorded_addresses,
        )
    }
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
/// `address.zip`, and in a list or a map what its own words name (#11500). No key, or a key that
/// names nothing, reads a text as [`does_scrub_rule_find`].
pub fn does_scrub_rule_find_under_key(
    compiled: &CompiledScrubRule,
    key: Option<&str>,
    text: &str,
) -> bool {
    !matches!(
        compiled.rule.pattern_type,
        ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys
    ) && !found_under_key(text, key, HeldValue::Text, compiled)
        .ranges
        .is_empty()
}

/// What a value a rule reads under a key is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldValue {
    /// A text: an attribute's value as the table stores it, a list's or a map's JSON text among
    /// them.
    Text,
    /// A number sent as one, as an event's or a link's attributes keep it.
    Number,
    /// A list or a map sent as one, as an event's or a link's attributes keep it, read as its JSON
    /// text: every rule reads its texts one by one, and never a key.
    Nested,
}

/// What a text, a key or a number of a list or a map stored as its JSON text is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum JsonTextPartKind {
    /// A text of the value, and the escapes written in it.
    Text(Vec<(usize, usize)>),
    /// A map's key, which a rule never changes.
    Key,
    /// A number, as JSON writes it (#11500).
    Number,
}

/// A text, a key or a number of a list or a map stored as its JSON text, and where it is written:
/// `[start, end)` of the JSON text, between a text's quotes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JsonTextPart {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) kind: JsonTextPartKind,
}

/// The texts, keys and numbers of `text`, left to right, when it is the JSON text of a list or a
/// map - as ingest stores an attribute's list, or a map it does not spread into keys of its own
/// (`readStoredText`) - and none for any other text.
pub(super) fn json_text_parts(text: &str) -> Option<Vec<JsonTextPart>> {
    let trimmed = text.trim_start();
    if !(trimmed.starts_with('[') || trimmed.starts_with('{'))
        || !serde_json::from_str::<serde_json::Value>(text)
            .is_ok_and(|value| value.is_array() || value.is_object())
    {
        return None;
    }
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0usize;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'"' {
            let start = index + 1;
            let mut escapes = Vec::new();
            index = start;
            while let Some(&byte) = bytes.get(index) {
                match byte {
                    b'"' => break,
                    b'\\' => {
                        let length = if bytes.get(index + 1) == Some(&b'u') {
                            6
                        } else {
                            2
                        };
                        escapes.push((index, index + length));
                        index += length;
                    }
                    _ => index += 1,
                }
            }
            let end = index;
            index += 1;
            // A key is followed by its colon.
            let is_key = bytes
                .get(index..)
                .unwrap_or_default()
                .iter()
                .find(|byte| !byte.is_ascii_whitespace())
                == Some(&b':');
            let kind = if is_key {
                JsonTextPartKind::Key
            } else {
                JsonTextPartKind::Text(escapes)
            };
            parts.push(JsonTextPart { start, end, kind });
        } else if byte == b'-' || byte.is_ascii_digit() {
            let start = index;
            while bytes.get(index).is_some_and(|byte| {
                byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E')
            }) {
                index += 1;
            }
            parts.push(JsonTextPart {
                start,
                end: index,
                kind: JsonTextPartKind::Number,
            });
        } else {
            index += 1;
        }
    }
    Some(parts)
}

/// The parts of `ranges` - left to right, none overlapping - inside `[start, end)`.
pub(super) fn ranges_inside(
    ranges: &[(usize, usize)],
    start: usize,
    end: usize,
) -> impl Iterator<Item = (usize, usize)> + '_ {
    let first = ranges.partition_point(|&(_, range_end)| range_end <= start);
    ranges
        .get(first..)
        .unwrap_or_default()
        .iter()
        .take_while(move |&&(range_start, _)| range_start < end)
        .map(move |&(range_start, range_end)| (range_start.max(start), range_end.min(end)))
        .filter(|(range_start, range_end)| range_start < range_end)
}

/// What a rule hides in a value held under a key.
#[derive(Debug, Default)]
pub(super) struct FoundUnderKey {
    /// Byte ranges, left to right, none overlapping.
    pub(super) ranges: Vec<(usize, usize)>,
    /// The numbers of a list or a map stored as its JSON text that a range is on (#11500).
    pub(super) numbers: Vec<(usize, usize)>,
}

/// What a rule hides in a value held under `key` (`scrubRegExpUnderKey`, `readsUnderKey`, #11383,
/// #11500, #11502). A rule whose type Data Security also finds by a field's name or a word beside
/// a value - Credit Card, Phone Number, SSN, Postal Code, Coordinates - reads a value as Data
/// Security reads it:
///
/// - a text under a key whose name names the type is read with the name for the word every
///   candidate needs, and whole by the type's shape: a national number alone under `user.phone`,
///   nine digits under `customer.ssn`, `020 1234 5678` under `phone_number`; under any other key, or
///   none, a text is read alone;
/// - a list or a map stored as its JSON text is read as that text too, with its own words - a map's
///   key is a word right beside its value, `[{"system":"phone","value":"02012345678"}]` - and with
///   the key's name when it names the type. What the type's detectors find there is placed on the
///   texts and the numbers that hold it, never on a key or on what JSON writes around them
///   (`placeRangesOnStrings`, `placeRangesOnNumbers`), and each text is read alone as well;
/// - a number sent as one is read as its text under a key that names the type, and under any other
///   key only where the type's detectors find a value in its digits alone, a card number's
///   (`readsNumberAlone`, #11565): a timestamp, a count or an id stays the number it is.
///
/// Every other rule reads a text alone, the texts of a list or a map sent as one one by one, and
/// no number.
pub(super) fn found_under_key(
    input: &str,
    key: Option<&str>,
    held: HeldValue,
    compiled: &CompiledScrubRule,
) -> FoundUnderKey {
    found_under_keys(input, key.as_slice(), held, compiled)
}

/// [`found_under_key`], for a value held under every one of `keys` at once
/// (`scrubRegExpUnderKeys`): the rule reads it as any of them names its type.
pub(super) fn found_under_keys(
    input: &str,
    keys: &[&str],
    held: HeldValue,
    compiled: &CompiledScrubRule,
) -> FoundUnderKey {
    // A rule read as before #11030 reads its own pattern alone, wherever the value is held.
    let finder = built_in_finder(compiled.rule.pattern_type)
        .filter(|finder| finder.reads_under_key() && !compiled.own_pattern_only);
    let is_custom = compiled.rule.pattern_type == ScrubPatternType::Custom;
    let hinted = finder.is_some_and(|finder| {
        keys.iter()
            .any(|key| does_key_name(key, finder.data_type_id()))
    });
    // A text alone, as the rule reads one held anywhere.
    let read_alone = |text: &str| match finder {
        Some(finder) => finder.find(text, false),
        None => scrub_ranges(text, compiled),
    };
    match (held, finder) {
        // A custom pattern reads a number under an attribute it names as its text
        // (`readsNumbersOfNamed`); no other rule without a finder reads a number.
        (HeldValue::Number, None) => {
            return FoundUnderKey {
                ranges: if is_custom {
                    scrub_ranges(input, compiled)
                } else {
                    Vec::new()
                },
                numbers: Vec::new(),
            };
        }
        (HeldValue::Number, Some(finder)) => {
            return FoundUnderKey {
                ranges: if hinted {
                    finder.find(input, true)
                } else {
                    finder.find_by_detectors(input, false)
                },
                numbers: Vec::new(),
            };
        }
        (HeldValue::Text, None) if !is_custom => {
            return FoundUnderKey {
                ranges: scrub_ranges(input, compiled),
                numbers: Vec::new(),
            };
        }
        (HeldValue::Text | HeldValue::Nested, _) => {}
    }
    let Some(parts) = json_text_parts(input) else {
        return FoundUnderKey {
            ranges: match finder {
                Some(finder) => finder.find(input, hinted),
                None => scrub_ranges(input, compiled),
            },
            numbers: Vec::new(),
        };
    };
    // What the type's detectors find in the whole JSON text, by its own words and the key's name.
    // A custom pattern's matches in the whole JSON text, which Data Security reads, placed on the
    // texts and numbers that hold them as the type's detectors' are (`underKey`, #11502).
    let found = match finder {
        Some(finder) => finder.find_by_detectors(input, hinted),
        None if is_custom => scrub_ranges(input, compiled),
        None => Vec::new(),
    };
    let mut placed = FoundUnderKey::default();
    for part in parts {
        match part.kind {
            JsonTextPartKind::Key => {}
            JsonTextPartKind::Number => {
                let before = placed.ranges.len();
                placed
                    .ranges
                    .extend(ranges_inside(&found, part.start, part.end));
                if placed.ranges.len() > before {
                    placed.numbers.push((part.start, part.end));
                }
            }
            JsonTextPartKind::Text(escapes) => {
                // The text read alone, and what the detectors found on it in the whole value.
                let mut ranges: Vec<(usize, usize)> = read_alone(&input[part.start..part.end])
                    .into_iter()
                    .map(|(start, end)| (part.start + start, part.start + end))
                    .collect();
                ranges.extend(ranges_inside(&found, part.start, part.end));
                // A range that starts or ends inside an escape is left out: no escape is cut.
                let cuts_an_escape =
                    |at: usize| escapes.iter().any(|&(start, end)| start < at && at < end);
                placed.ranges.extend(
                    merge_ranges(ranges)
                        .into_iter()
                        .filter(|&(start, end)| !cuts_an_escape(start) && !cuts_an_escape(end)),
                );
            }
        }
    }
    placed
}

/// `input`, a value held under `key` - a text, or a number's text (`held`) - with what `compiled`
/// hides in it replaced, and how many pieces it replaced: as [`scrub_string_with_rule`], read under
/// its key ([`found_under_key`]). A
/// number of a list or a map stored as its JSON text that the rule hides anything in is written as
/// a text - the number with what the rule hides replaced, the rule's text where it hides it all -
/// as Node wrote one (#11500), so the JSON stays JSON.
#[allow(clippy::too_many_arguments)]
pub(super) fn scrub_value_under_key_recording(
    input: &str,
    key: Option<&str>,
    held: HeldValue,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    recorded_addresses: Option<&mut Vec<(String, String)>>,
) -> (String, u64) {
    scrub_value_under_keys_recording(
        input,
        key.as_slice(),
        held,
        compiled,
        project_id,
        secret,
        recorded_addresses,
    )
}

/// [`scrub_value_under_key_recording`], for a value held under every one of `keys` at once.
pub(super) fn scrub_value_under_keys(
    input: &str,
    keys: &[&str],
    held: HeldValue,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
) -> (String, u64) {
    scrub_value_under_keys_recording(input, keys, held, compiled, project_id, secret, None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn scrub_value_under_keys_recording(
    input: &str,
    keys: &[&str],
    held: HeldValue,
    compiled: &CompiledScrubRule,
    project_id: &str,
    secret: &str,
    mut recorded_addresses: Option<&mut Vec<(String, String)>>,
) -> (String, u64) {
    let FoundUnderKey { ranges, numbers } = found_under_keys(input, keys, held, compiled);
    if ranges.is_empty() {
        return (input.to_string(), 0);
    }
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut count = 0u64;
    let mut pending = ranges.as_slice();
    for (number_start, number_end) in numbers {
        while let Some((&(start, end), rest)) = pending
            .split_first()
            .filter(|(&(start, _), _)| start < number_start)
        {
            out.push_str(&input[last..start]);
            out.push_str(&apply_rule_action_recording(
                &input[start..end],
                compiled,
                project_id,
                secret,
                recorded_addresses.as_deref_mut(),
            ));
            last = end;
            count += 1;
            pending = rest;
        }
        let mut text = String::with_capacity(number_end - number_start);
        let mut in_number = number_start;
        while let Some((&(start, end), rest)) = pending
            .split_first()
            .filter(|(&(start, _), _)| start < number_end)
        {
            text.push_str(&input[in_number..start]);
            text.push_str(&apply_rule_action_recording(
                &input[start..end],
                compiled,
                project_id,
                secret,
                recorded_addresses.as_deref_mut(),
            ));
            in_number = end;
            count += 1;
            pending = rest;
        }
        text.push_str(&input[in_number..number_end]);
        out.push_str(&input[last..number_start]);
        out.push_str(&serde_json::Value::String(text).to_string());
        last = number_end;
    }
    for &(start, end) in pending {
        out.push_str(&input[last..start]);
        out.push_str(&apply_rule_action_recording(
            &input[start..end],
            compiled,
            project_id,
            secret,
            recorded_addresses.as_deref_mut(),
        ));
        last = end;
        count += 1;
    }
    out.push_str(&input[last..]);
    (out, count)
}

/// The longest text of a session replay recording the rules read, in UTF-16 code units
/// (`MAX_SCANNED_STRING_LENGTH`): an inlined stylesheet of megabytes is no place a person's text
/// sits, and reading it with every rule of the project is a real cost. Longer ones are counted
/// as skipped, never silently passed over.
pub const MAX_REPLAY_SCANNED_TEXT_UNITS: usize = 64 * 1024;
