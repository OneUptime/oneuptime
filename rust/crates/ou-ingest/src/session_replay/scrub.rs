//! URL scrubbing, identity derivation, and rrweb DOM payload masking.

use super::*;

// ============================================================================
// 1b. URL Scrubbing, Identity Derivation & Payload Masking (`UrlScrubber` /
//     `SessionReplayIdentity` / `SessionReplayScrub` / `SessionReplayFormFields`)
// ============================================================================

pub(super) const REDACTED: &str = "[redacted]";

pub(super) fn is_uuid_segment(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub(super) fn is_object_id_segment(s: &str) -> bool {
    s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn is_email_segment(s: &str) -> bool {
    let Some((local, rest)) = s.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || local.contains(char::is_whitespace) {
        return false;
    }
    let Some((domain, tld)) = rest.rsplit_once('.') else {
        return false;
    };
    !domain.is_empty()
        && domain.len() <= 253
        && !domain.contains('@')
        && !domain.contains(char::is_whitespace)
        && !tld.is_empty()
        && tld.len() <= 63
        && !tld.contains('@')
        && !tld.contains(char::is_whitespace)
}

pub(super) fn is_long_digit_segment(s: &str) -> bool {
    s.len() >= 9 && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn is_opaque_token_segment(s: &str) -> bool {
    let stripped = s
        .strip_suffix("==")
        .or_else(|| s.strip_suffix('='))
        .unwrap_or(s);
    stripped.len() >= 32
        && stripped
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'/' | b'-'))
}

pub(super) fn is_jwt_segment(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("eyJ") else {
        return false;
    };
    let mut parts = rest.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.len() < 8
        || !first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return false;
    }
    let tail: Vec<&str> = parts.collect();
    if tail.is_empty() || tail.len() > 4 {
        return false;
    }
    tail.iter().all(|part| {
        part.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

pub(super) fn should_redact_segment(segment: &str) -> bool {
    let mut decoded = segment.to_string();
    for _ in 0..2 {
        if let Some(d) = decode_uri_component(&decoded) {
            decoded = d;
        }
        if is_uuid_segment(&decoded)
            || is_object_id_segment(&decoded)
            || is_email_segment(&decoded)
            || is_long_digit_segment(&decoded)
            || is_opaque_token_segment(&decoded)
            || is_jwt_segment(&decoded)
        {
            return true;
        }
    }
    false
}

/// A path in the one spelling the URL parser writes for its words
/// (`UrlScrubber.normalizePathSpelling`): escapes in upper-case hex, and
/// escaped characters beyond ASCII composed (NFC), so "/caf%c3%a9",
/// "/cafe%CC%81" and "/café" are all "/caf%C3%A9", one page. Every other
/// escape keeps its place: "/a%2Fb" is not "/a/b". Running it over its own
/// result changes nothing.
pub(super) fn normalize_path_spelling(path: &str) -> String {
    let bytes = path.as_bytes();
    if !bytes.iter().any(|b| *b == b'%' || !b.is_ascii()) {
        return path.to_string();
    }
    let escaped = |at: usize| -> Option<u8> {
        let hex = path.get(at + 1..at + 3)?;
        (bytes.get(at) == Some(&b'%') && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u8::from_str_radix(hex, 16).ok())
            .flatten()
    };
    let escape = |into: &mut String, byte: u8| into.push_str(&format!("%{byte:02X}"));
    let spell = |words: &str, into: &mut String| {
        for ch in words.nfc() {
            if ch.is_ascii() {
                into.push(ch);
            } else {
                ch.encode_utf8(&mut [0; 4])
                    .bytes()
                    .for_each(|byte| escape(into, byte));
            }
        }
    };
    let mut spelled = String::new();
    // The words since the last escape kept as written, decoded.
    let mut words = String::new();
    let mut at = 0;
    while let Some(ch) = path.get(at..).and_then(|rest| rest.chars().next()) {
        let Some(lead) = escaped(at) else {
            words.push(ch);
            at += ch.len_utf8();
            continue;
        };
        // A character's escapes: 2 to 4 bytes, as many as its first says.
        let width = match lead {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        let character = (0..width)
            .map(|byte| escaped(at + 3 * byte))
            .collect::<Option<Vec<u8>>>()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            // One that would be composed into ASCII stays escaped.
            .filter(|text| !text.is_empty() && text.nfc().all(|c| !c.is_ascii()));
        if let Some(character) = character {
            words.push_str(&character);
            at += 3 * width;
            continue;
        }
        spell(&words, &mut spelled);
        words.clear();
        escape(&mut spelled, lead);
        at += 3;
    }
    spell(&words, &mut spelled);
    spelled
}

/// A path with its identifier-shaped segments redacted, in its one spelling
/// (`UrlScrubber.scrubPath`).
pub(crate) fn scrub_path(pathname: &str) -> String {
    if pathname.is_empty() || pathname == "/" {
        return "/".to_string();
    }
    normalize_path_spelling(pathname)
        .split('/')
        .map(|seg| {
            if seg.is_empty() {
                ""
            } else if should_redact_segment(seg) {
                REDACTED
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The path of a hash router's route, without the query a route can carry:
/// "#/orders/42?tab=open" and "#!/orders/42" are "/orders/42"; none when the
/// fragment is no route (`UrlScrubber.getHashRoute`).
pub(crate) fn hash_route(hash: &str) -> Option<&str> {
    let fragment = hash.strip_prefix('#')?;
    let route = fragment.strip_prefix('!').unwrap_or(fragment);
    route
        .starts_with('/')
        .then(|| route.split('?').next().unwrap_or(route))
}

/// A hash router's route scrubbed as a path is, after its "#"; empty for any
/// other fragment, given without its "#" (`UrlScrubber.scrubHashRoute`).
pub(crate) fn scrub_hash_route(fragment: Option<&str>) -> String {
    let Some(frag) = fragment else {
        return String::new();
    };
    let (prefix, rest) = if let Some(r) = frag.strip_prefix("!/") {
        ("#!", r)
    } else if let Some(r) = frag.strip_prefix('/') {
        ("#", r)
    } else {
        return String::new();
    };
    let path_only = rest.split('?').next().unwrap_or(rest);
    let route = format!("/{path_only}");
    format!("{prefix}{}", scrub_path(&route))
}

/// Scrubs a URL identically to `Common/Utils/Rum/UrlScrubber.ts::scrub`: drops
/// query strings and non-route fragments, and redacts UUIDs, ObjectIDs, emails,
/// 9+ digit runs, opaque tokens, and JWTs from path segments.
pub fn scrub_replay_url(raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let sentinel = "https://redacted.invalid";
    let (parsed, is_relative) = match Url::parse(trimmed) {
        Ok(u) => (u, false),
        Err(_) => match Url::parse(sentinel).and_then(|base| base.join(trimmed)) {
            // One without its scheme ("//cdn.example.com/a") names a site too.
            Ok(u) => {
                let is_relative = u.host_str() == Some("redacted.invalid");
                (u, is_relative)
            }
            Err(_) => return REDACTED.to_string(),
        },
    };
    let hash_route = scrub_hash_route(parsed.fragment());
    let path = scrub_path(parsed.path());
    if is_relative {
        return format!("{path}{hash_route}");
    }
    let scheme = parsed.scheme();
    let base = if matches!(scheme, "http" | "https" | "ws" | "wss") {
        let host = parsed.host_str().unwrap_or("");
        let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        format!("{scheme}://{host}{port}{path}")
    } else if let Some(host) = parsed.host_str() {
        let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        format!("{scheme}://{host}{port}{path}")
    } else if !parsed.path().starts_with('/') {
        format!("{scheme}:{REDACTED}")
    } else {
        format!("{scheme}:{path}")
    };
    format!("{base}{hash_route}")
}

/// Derives `identifiedUserKey` identically to `SessionReplayIdentity.buildUserKey`:
/// `HMAC-SHA256(key = "{encryption_secret}:{project_id}", message = user_ref.trim())`.
pub fn derive_identified_user_key(
    encryption_secret: &str,
    project_id: &str,
    user_ref: &str,
) -> String {
    let key = format!("{encryption_secret}:{project_id}");
    Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .map(|mut mac| {
            mac.update(user_ref.trim().as_bytes());
            hex::encode(mac.finalize().into_bytes())
        })
        .unwrap_or_default()
}

pub(super) fn is_sensitive_field_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const SENSITIVE_SUBSTRINGS: &[&str] = &[
        "password",
        "passwd",
        "pwd",
        "passcode",
        "secret",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "authorization",
        "auth",
        "credit",
        "card",
        "cc-number",
        "cc-csc",
        "cc-exp",
        "cvv",
        "cvc",
        "ssn",
        "social_security",
        "social-security",
        "iban",
        "routing",
        "account_number",
        "account-number",
        "pin",
        "private_key",
        "private-key",
        "phone",
        "tel",
        "email",
    ];
    SENSITIVE_SUBSTRINGS.iter().any(|pat| lower.contains(pat))
}

pub(super) fn scrub_inline_sensitive_text(text: &str) -> String {
    // Mask bearer tokens, JWTs, SSNs (NNN-NN-NNNN), and 13..=19 digit card runs.
    let mut out = text.to_string();
    if let Some(pos) = out.to_ascii_lowercase().find("bearer ") {
        let start = pos + 7;
        let end = out[start..]
            .find(char::is_whitespace)
            .map_or(out.len(), |i| start + i);
        if end > start + 8 {
            out.replace_range(start..end, REDACTED);
        }
    }
    // Check for SSN (###-##-####) or long digit runs (>= 13 digits ignoring spaces/hyphens).
    let digits_only: usize = out.bytes().filter(u8::is_ascii_digit).count();
    if (13..=19).contains(&digits_only) {
        let non_card_chars = out
            .bytes()
            .any(|b| !b.is_ascii_digit() && !matches!(b, b' ' | b'-'));
        if !non_card_chars {
            return "***".to_string();
        }
    }
    let bytes = out.as_bytes();
    if bytes.len() == 11
        && bytes[3] == b'-'
        && bytes[6] == b'-'
        && bytes[..3].iter().all(u8::is_ascii_digit)
        && bytes[4..6].iter().all(u8::is_ascii_digit)
        && bytes[7..].iter().all(u8::is_ascii_digit)
    {
        return "***-**-****".to_string();
    }
    if is_jwt_segment(out.trim()) {
        return REDACTED.to_string();
    }
    out
}

pub(super) fn mask_value_text(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        "*".repeat(text.chars().count().clamp(3, 32))
    }
}

pub(super) fn inspect_and_scrub_dom_node(
    node: &mut Value,
    masking_mode: &str,
    sensitive_nodes: &mut HashSet<i64>,
) {
    let Some(obj) = node.as_object_mut() else {
        return;
    };
    let node_type = obj.get("type").and_then(Value::as_i64).unwrap_or(-1);
    let node_id = obj.get("id").and_then(Value::as_i64);

    if node_type == 3 && masking_mode == "MaskAllText" {
        if let Some(Value::String(text)) = obj.get_mut("textContent") {
            if !text.trim().is_empty() {
                *text = mask_value_text(text);
            }
        }
    }

    if node_type == 2 {
        let tag = obj
            .get("tagName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_form_field = matches!(tag.as_str(), "input" | "textarea" | "select");
        if is_form_field {
            let mut is_sensitive = false;
            if let Some(attrs) = obj.get("attributes").and_then(Value::as_object) {
                for key in [
                    "type",
                    "name",
                    "id",
                    "autocomplete",
                    "placeholder",
                    "aria-label",
                    "data-testid",
                ] {
                    if let Some(v) = attrs.get(key).and_then(Value::as_str) {
                        if (key == "type" && v.eq_ignore_ascii_case("password"))
                            || is_sensitive_field_name(v)
                        {
                            is_sensitive = true;
                            break;
                        }
                    }
                }
            }
            if is_sensitive {
                if let Some(id) = node_id {
                    if sensitive_nodes.len() < MAX_FORM_FIELDS_PER_SESSION {
                        sensitive_nodes.insert(id);
                    }
                }
            }
            let mask_input =
                is_sensitive || masking_mode == "MaskAllInputs" || masking_mode == "MaskAllText";
            if mask_input {
                if let Some(attrs) = obj.get_mut("attributes").and_then(Value::as_object_mut) {
                    if let Some(Value::String(v)) = attrs.get_mut("value") {
                        if !v.is_empty() {
                            *v = mask_value_text(v);
                        }
                    }
                }
            }
        }
    }

    if let Some(children) = obj.get_mut("childNodes").and_then(Value::as_array_mut) {
        for child in children {
            inspect_and_scrub_dom_node(child, masking_mode, sensitive_nodes);
        }
    }
}

/// Scrubs an rrweb event array in place according to `masking_mode` and the
/// session's remembered sensitive form field node IDs.
pub(super) fn scrub_rrweb_events(
    events: &mut [Value],
    masking_mode: &str,
    sensitive_nodes: &mut HashSet<i64>,
) {
    for ev in events {
        let Some(obj) = ev.as_object_mut() else {
            continue;
        };
        let ev_type = obj.get("type").and_then(Value::as_i64).unwrap_or(-1);
        match ev_type {
            // FullSnapshot: inspect DOM tree for form fields & mask according to policy.
            2 => {
                if let Some(node) = obj.get_mut("data").and_then(|d| d.get_mut("node")) {
                    inspect_and_scrub_dom_node(node, masking_mode, sensitive_nodes);
                }
            }
            // IncrementalSnapshot: mutations (source=0) and inputs (source=5).
            3 => {
                let Some(data) = obj.get_mut("data").and_then(Value::as_object_mut) else {
                    continue;
                };
                let source = data.get("source").and_then(Value::as_i64).unwrap_or(-1);
                if source == 0 {
                    if let Some(adds) = data.get_mut("adds").and_then(Value::as_array_mut) {
                        for add in adds {
                            if let Some(node) = add.get_mut("node") {
                                inspect_and_scrub_dom_node(node, masking_mode, sensitive_nodes);
                            }
                        }
                    }
                    if masking_mode == "MaskAllText" {
                        if let Some(texts) = data.get_mut("texts").and_then(Value::as_array_mut) {
                            for t in texts {
                                if let Some(Value::String(v)) = t.get_mut("value") {
                                    if !v.trim().is_empty() {
                                        *v = mask_value_text(v);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(attrs) = data.get_mut("attributes").and_then(Value::as_array_mut) {
                        for entry in attrs {
                            let id = entry.get("id").and_then(Value::as_i64);
                            let mask_input = masking_mode == "MaskAllInputs"
                                || masking_mode == "MaskAllText"
                                || id.is_some_and(|nid| sensitive_nodes.contains(&nid));
                            if mask_input {
                                if let Some(map) =
                                    entry.get_mut("attributes").and_then(Value::as_object_mut)
                                {
                                    if let Some(Value::String(v)) = map.get_mut("value") {
                                        if !v.is_empty() {
                                            *v = mask_value_text(v);
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if source == 5 {
                    let id = data.get("id").and_then(Value::as_i64);
                    let mask_input = masking_mode == "MaskAllInputs"
                        || masking_mode == "MaskAllText"
                        || id.is_some_and(|nid| sensitive_nodes.contains(&nid));
                    if let Some(Value::String(text)) = data.get_mut("text") {
                        if mask_input {
                            *text = mask_value_text(text);
                        } else {
                            *text = scrub_inline_sensitive_text(text);
                        }
                    }
                }
            }
            // Meta: scrub href URL.
            4 => {
                if let Some(Value::String(href)) =
                    obj.get_mut("data").and_then(|d| d.get_mut("href"))
                {
                    *href = scrub_replay_url(href);
                }
            }
            // Custom event: scrub URLs in network & route events.
            5 => {
                let Some(data) = obj.get_mut("data").and_then(Value::as_object_mut) else {
                    continue;
                };
                let tag = data
                    .get("tag")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(payload) = data.get_mut("payload").and_then(Value::as_object_mut) {
                    if tag == "oneuptime.network" {
                        if let Some(Value::String(u)) = payload.get_mut("url") {
                            *u = scrub_replay_url(u);
                        }
                    } else if tag == "oneuptime.route" {
                        if let Some(Value::String(u)) = payload.get_mut("from") {
                            *u = scrub_replay_url(u);
                        }
                        if let Some(Value::String(u)) = payload.get_mut("to") {
                            *u = scrub_replay_url(u);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Monotonic provisional session header carry across chunks of one session
/// (matches Node's `SessionHeaderCarry` in `SessionReplayIngestService.ts`).
#[derive(Debug, Clone, Default)]
pub(super) struct SessionHeaderCarry {
    pub(super) error_count: i32,
    pub(super) rage_click_count: i32,
    pub(super) dead_click_count: i32,
    pub(super) error_click_count: i32,
    pub(super) refresh_rage_count: i32,
    pub(super) custom_signal_count: i32,
    pub(super) custom_signal_frustration_count: i32,
    pub(super) custom_signal_names: Vec<String>,
    pub(super) page_count: i32,
    pub(super) click_count: i32,
    pub(super) custom_event_count: i32,
    pub(super) event_count: i64,
    pub(super) payload_bytes: i64,
    pub(super) chunk_count: i32,
    pub(super) max_chunk_index: i32,
    pub(super) chunk_end_offset_ms: u64,
    /// Where the last chunk ends that there is something to play in.
    pub(super) footage_end_offset_ms: u64,
    pub(super) routes: Vec<String>,
    pub(super) trace_ids: Vec<String>,
    pub(super) fidelity_notices: Vec<String>,
    pub(super) full_snapshot_chunk_indexes: Vec<i32>,
    pub(super) entry_url: String,
    pub(super) exit_url: String,
    pub(super) browser_name: String,
    pub(super) browser_version: String,
    pub(super) os_name: String,
    pub(super) device_type: String,
    pub(super) viewport_width: i32,
    pub(super) viewport_height: i32,
    pub(super) app_version: String,
    pub(super) trigger_reason: String,
    pub(super) visitor_id: String,
    pub(super) identified_user_key: String,
    pub(super) identified_user_label: String,
    pub(super) identified_user_traits: BTreeMap<String, String>,
    pub(super) tags: BTreeMap<String, String>,
    pub(super) capabilities: Vec<String>,
    pub(super) session_start: Option<DateTime<Utc>>,
}

/// Bounded LRU cache keyed by session identifier. When capacity is reached on a
/// new key, evicts only the oldest 10% (at least 1) idle entries by last-touch
/// sequence number so active sessions never lose their tracked DOM form-field
/// masking indexes or header carry state.
#[derive(Debug)]
pub(super) struct BoundedLruMap<V> {
    entries: HashMap<String, (u64, V)>,
    clock: u64,
    capacity: usize,
}

impl<V> Default for BoundedLruMap<V> {
    fn default() -> Self {
        Self::with_capacity(MAX_IN_PROCESS_SESSIONS)
    }
}

impl<V> BoundedLruMap<V> {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
            capacity: capacity.max(1),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn evict_oldest(&mut self) {
        if self.entries.len() < self.capacity {
            return;
        }
        let evict_count = (self.capacity / 10).max(1).min(self.entries.len());
        let mut by_age: Vec<(u64, String)> = self
            .entries
            .iter()
            .map(|(k, (ts, _))| (*ts, k.clone()))
            .collect();
        by_age.sort_unstable_by_key(|(ts, _)| *ts);
        for (_, key) in by_age.into_iter().take(evict_count) {
            self.entries.remove(&key);
        }
    }

    pub(super) fn get_or_insert_default(&mut self, key: String) -> &mut V
    where
        V: Default,
    {
        let tick = self.next_tick();
        if !self.entries.contains_key(&key) {
            self.evict_oldest();
        }
        let entry = self
            .entries
            .entry(key)
            .or_insert_with(|| (tick, V::default()));
        entry.0 = tick;
        &mut entry.1
    }

    pub(super) fn insert(&mut self, key: String, value: V) {
        let tick = self.next_tick();
        if !self.entries.contains_key(&key) {
            self.evict_oldest();
        }
        self.entries.insert(key, (tick, value));
    }

    pub(super) fn remove(&mut self, key: &str) -> Option<V> {
        self.entries.remove(key).map(|(_, v)| v)
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }
}

#[derive(Debug, Default)]
pub(super) struct SessionReplayRuntimeMemo {
    pub(super) carries: BoundedLruMap<SessionHeaderCarry>,
    pub(super) form_fields: BoundedLruMap<HashSet<i64>>,
    /// Each session's form fields and the names their values are read under by the project's
    /// scrub rules (`SessionReplayFormFields`, #11563).
    pub(super) rule_form_fields: BoundedLruMap<ReplayFormFieldNames>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replay_scrub_urls_segments_inline_secrets_and_rrweb_events_cover_all_branches() {
        // Segment detectors edge cases
        assert!(!is_uuid_segment("12345678_1234-1234-1234-1234567890ab"));
        assert!(!is_uuid_segment("12345678-1234-1234-1234-1234567890az"));
        assert!(!is_email_segment("@example.com"));
        assert!(!is_email_segment("user@nodot"));
        assert!(is_email_segment("alice@example.com"));
        assert!(!is_jwt_segment("eyJshort.b"));
        assert!(!is_jwt_segment("eyJ12345678"));
        assert!(!is_jwt_segment("eyJ12345678.a.b.c.d.e"));
        assert!(is_jwt_segment("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig"));
        assert!(is_opaque_token_segment(
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ012345=="
        ));
        assert!(is_object_id_segment("507f1f77bcf86cd799439011"));
        assert!(is_long_digit_segment("1234567890"));
        assert!(!is_sensitive_field_name("   "));
        assert!(is_sensitive_field_name("credit_card_number"));

        // scrub_replay_url: empty, relative, hash route, custom scheme with/without host, mailto
        assert_eq!(scrub_replay_url("   "), "");
        assert_eq!(
            scrub_replay_url("/users/507f1f77bcf86cd799439011?q=1#!/items/123456789"),
            "/users/[redacted]#!/items/[redacted]"
        );
        assert_eq!(
            scrub_replay_url("ftp://files.example.com:2121/alice@example.com"),
            "ftp://files.example.com:2121/[redacted]"
        );
        assert_eq!(
            scrub_replay_url("mailto:alice@example.com"),
            "mailto:[redacted]"
        );
        assert_eq!(
            scrub_replay_url("file:///tmp/123456789"),
            "file:/tmp/[redacted]"
        );

        // scrub_inline_sensitive_text: bearer, credit card, SSN, JWT, normal
        assert_eq!(
            scrub_inline_sensitive_text("Bearer secret_token_12345 ok"),
            "Bearer [redacted] ok"
        );
        assert_eq!(scrub_inline_sensitive_text("4111-1111-1111-1111"), "***");
        assert_eq!(scrub_inline_sensitive_text("123-45-6789"), "***-**-****");
        assert_eq!(
            scrub_inline_sensitive_text("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig"),
            "[redacted]"
        );
        assert_eq!(scrub_inline_sensitive_text("hello world"), "hello world");
        assert_eq!(mask_value_text(""), "");

        // scrub_rrweb_events across MaskAllText and Default modes: FullSnapshot, Incremental mutations + texts + attrs + inputs, Meta, Custom network/route
        let mut sensitive = HashSet::new();
        let mut events = vec![
            json!("non-object"),
            json!({
                "type": 2,
                "data": {
                    "node": {
                        "type": 2,
                        "id": 1,
                        "tagName": "form",
                        "childNodes": [
                            { "type": 3, "id": 2, "textContent": "Hello world" },
                            {
                                "type": 2,
                                "id": 10,
                                "tagName": "input",
                                "attributes": { "type": "password", "value": "mysecret" }
                            }
                        ]
                    }
                }
            }),
            json!({
                "type": 3,
                "data": {
                    "source": 0,
                    "adds": [{ "node": { "type": 2, "id": 11, "tagName": "textarea", "attributes": { "name": "email", "value": "a@b.com" } } }],
                    "texts": [{ "id": 2, "value": "Updated text" }],
                    "attributes": [{ "id": 10, "attributes": { "value": "changed-secret" } }]
                }
            }),
            json!({
                "type": 3,
                "data": { "source": 5, "id": 10, "text": "typed-secret" }
            }),
            json!({
                "type": 4,
                "data": { "href": "https://app.example.com/u/alice@example.com?tok=1" }
            }),
            json!({
                "type": 5,
                "data": {
                    "tag": "oneuptime.network",
                    "payload": { "url": "https://api.example.com/123456789?k=v" }
                }
            }),
            json!({
                "type": 5,
                "data": {
                    "tag": "oneuptime.route",
                    "payload": {
                        "from": "https://app.example.com/a/123456789",
                        "to": "https://app.example.com/b/alice@example.com"
                    }
                }
            }),
        ];
        scrub_rrweb_events(&mut events, "MaskAllText", &mut sensitive);
        assert!(sensitive.contains(&10));
        assert!(sensitive.contains(&11));
        assert_eq!(
            events[1]["data"]["node"]["childNodes"][0]["textContent"],
            "***********"
        );
        assert_eq!(events[2]["data"]["texts"][0]["value"], "************");
        assert_eq!(
            events[2]["data"]["attributes"][0]["attributes"]["value"],
            "**************"
        );
        assert_eq!(events[3]["data"]["text"], "************");
        assert_eq!(
            events[4]["data"]["href"],
            "https://app.example.com/u/[redacted]"
        );
        assert_eq!(
            events[5]["data"]["payload"]["url"],
            "https://api.example.com/[redacted]"
        );
        assert_eq!(
            events[6]["data"]["payload"]["from"],
            "https://app.example.com/a/[redacted]"
        );
        assert_eq!(
            events[6]["data"]["payload"]["to"],
            "https://app.example.com/b/[redacted]"
        );

        // Non-sensitive input under Default mode still runs inline secret scrubber
        let mut default_events = vec![json!({
            "type": 3,
            "data": { "source": 5, "id": 999, "text": "123-45-6789" }
        })];
        scrub_rrweb_events(&mut default_events, "MaskSensitiveInputs", &mut sensitive);
        assert_eq!(default_events[0]["data"]["text"], "***-**-****");
    }
}
