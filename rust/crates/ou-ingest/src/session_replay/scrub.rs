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

/// The sign that a recorder writes in place of what it hides, and how many: for a value, and for
/// a short, a medium and a long text.
const HIDDEN_SIGN: char = '•';
const HIDDEN_LENGTHS: [usize; 4] = [3, 4, 16, 40];

/// `signs` signs in place of `text`. What the recorder hid stays as it is.
fn hidden(text: &str, signs: usize) -> String {
    let is_hidden = text.chars().all(|sign| sign == HIDDEN_SIGN)
        && HIDDEN_LENGTHS.contains(&text.chars().count());
    if text.is_empty() || is_hidden {
        text.to_string()
    } else {
        HIDDEN_SIGN.to_string().repeat(signs)
    }
}

/// What stands in place of a value: nothing of it tells how long the value was
/// (`maskInputValue`).
fn mask_value_text(text: &str) -> String {
    hidden(text, 3)
}

/// What stands in place of a text of the page: enough of it that the page keeps its shape
/// (`maskText`).
fn mask_page_text(text: Option<&mut Value>) {
    let Some(Value::String(text)) = text else {
        return;
    };
    let signs = match text.trim().chars().take(33).count() {
        0 => return,
        1..=8 => 4,
        9..=32 => 16,
        _ => 40,
    };
    *text = hidden(text, signs);
}

/// The attributes whose value is a text that a person can read (`TEXT_LIKE_ATTRIBUTES`).
const TEXT_ATTRIBUTES: [&str; 9] = [
    "alt",
    "title",
    "placeholder",
    "label",
    "aria-label",
    "aria-description",
    "aria-valuetext",
    "aria-placeholder",
    "aria-roledescription",
];

/// The elements whose `value` is a text of the page (`VALUE_IS_TEXT_TAGS`).
const TEXT_VALUE_TAGS: [&str; 3] = ["option", "data", "button"];

/// The elements whose `href` is a link that somebody follows (`LINK_TAGS`).
const LINK_TAGS: [&str; 2] = ["a", "area"];

/// What the address of a person begins with (`CONTACT_HREF_PATTERN`).
const CONTACT_SCHEMES: [&str; 5] = ["mailto", "tel", "sms", "callto", "facetime"];

/// Whether the value of a `data-*` attribute is a short code, by which a style sheet tells
/// elements apart (`SESSION_REPLAY_READABLE_VALUE_PATTERN`).
fn is_short_code(value: &str) -> bool {
    value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'/' | b'-'))
}

/// Takes out of an address the person that it reaches, and out of a link what no address of a
/// page is stored with (`maskHref`). Any other address stays whole: it can be that of a style
/// sheet or an icon, which the page is drawn with.
fn mask_address(address: &mut String, is_link: bool) {
    let said = address.trim_start();
    let scheme = said.split_once(':').map(|(scheme, _)| scheme);
    let is = |known: &str| scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case(known));
    let contact = CONTACT_SCHEMES.into_iter().find(|known| is(known));
    let is_page = is_link && (said.starts_with('/') || is("http") || is("https"));
    if let Some(contact) = contact {
        *address = format!("{contact}:{REDACTED}");
    } else if is_page {
        *address = scrub_replay_url(address);
    }
}

/// Hides the texts that stand in the attributes of an element, as the recorder does under "Mask
/// all text" (`Masking.maskAttributeValue`). What the page is drawn with stays. There is no `tag`
/// for the attributes that a page changes: a change names its node by the id alone, by which the
/// node's `value` is hidden.
fn mask_text_attributes(tag: Option<&str>, attributes: &mut Map<String, Value>) {
    let is_of = |tags: &[&str]| tag.is_some_and(|tag| tags.contains(&tag));
    for (name, value) in attributes {
        let Value::String(text) = value else {
            continue;
        };
        let is = |known: &str| name.eq_ignore_ascii_case(known);
        let is_data = name
            .get(..5)
            .is_some_and(|start| start.eq_ignore_ascii_case("data-"));
        let is_text = TEXT_ATTRIBUTES.into_iter().any(is)
            || (is("value") && is_of(&TEXT_VALUE_TAGS))
            || (is("content") && tag.is_none_or(|tag| tag == "meta"))
            || (is_data && !is_short_code(text));
        if is_text {
            mask_page_text(Some(value));
        } else if is("srcdoc") {
            // A document of its own, in whose place the player draws an empty frame.
            text.clear();
        } else if is("href") {
            mask_address(text, is_of(&LINK_TAGS));
        }
    }
}

/// What the server hides of a piece of a recording.
#[derive(Debug, Clone, Copy)]
pub(super) struct Masking<'a> {
    /// The application's masking mode, which says what is hidden of the page's values.
    mode: &'a str,
    /// Whether the texts of the page are hidden.
    hides_texts: bool,
}

impl<'a> Masking<'a> {
    /// Under "Mask all text" a recorder hides every text but those that the page shows. Such a
    /// piece keeps its texts. Those of a recorder that hid less are hidden here: the mode can
    /// have been made stricter during a visit.
    pub(super) fn new(mode: &'a str, has_hidden_texts: bool) -> Self {
        let hides_texts = mode == "MaskAllText" && !has_hidden_texts;
        Self { mode, hides_texts }
    }
}

/// The types of an input field that nobody types into: what stands on a button, and what a box
/// or a circle to tick stands for.
const LABELLED_INPUT_TYPES: [&str; 5] = ["submit", "button", "reset", "checkbox", "radio"];

/// What the value of an input field is.
fn value_of_input(attributes: &Map<String, Value>) -> NodeValue {
    let input_type = attributes.get("type").and_then(Value::as_str);
    let is_labelled = LABELLED_INPUT_TYPES
        .iter()
        .any(|known| input_type.is_some_and(|said| said.eq_ignore_ascii_case(known)));
    if is_labelled {
        NodeValue::Label
    } else {
        NodeValue::Typed
    }
}

/// Whether the attributes of a form field say that what is typed into it is a secret.
fn is_sensitive_field(attributes: &Map<String, Value>) -> bool {
    [
        "type",
        "name",
        "id",
        "autocomplete",
        "placeholder",
        "aria-label",
        "data-testid",
    ]
    .into_iter()
    .any(|key| {
        attributes
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| {
                (key == "type" && value.eq_ignore_ascii_case("password"))
                    || is_sensitive_field_name(value)
            })
    })
}

fn mask_value_attribute(attributes: &mut Map<String, Value>) {
    if let Some(Value::String(value)) = attributes.get_mut("value") {
        *value = mask_value_text(value);
    }
}

fn inspect_and_scrub_dom_node(
    node: &mut Value,
    masking: Masking<'_>,
    form_fields: &mut ReplayFormFields,
) {
    let Some(obj) = node.as_object_mut() else {
        return;
    };
    let node_type = obj.get("type").and_then(Value::as_i64).unwrap_or(-1);
    let node_id = obj.get("id").and_then(Value::as_i64);

    if node_type == 3 && masking.hides_texts {
        mask_page_text(obj.get_mut("textContent"));
    }

    let mut below = masking;
    // Whether the text below the node is its value.
    let mut hides_text = false;
    if node_type == 2 {
        let tag = obj
            .get("tagName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut none = Map::new();
        let attributes = obj
            .get_mut("attributes")
            .and_then(Value::as_object_mut)
            .unwrap_or(&mut none);
        match tag.as_str() {
            "input" | "textarea" | "select" => {
                let value = if tag == "input" {
                    value_of_input(attributes)
                } else {
                    NodeValue::Typed
                };
                let mut is_hidden = is_sensitive_field(attributes);
                if let Some(id) = node_id {
                    form_fields.remember(id, attributes, value, is_hidden);
                    is_hidden = form_fields.is_hidden(node_id, masking.mode);
                }
                if is_hidden || value.is_hidden_in(masking.mode) {
                    mask_value_attribute(attributes);
                    hides_text = tag == "textarea";
                }
            }
            // The one that is chosen is the value of its list.
            "option" if NodeValue::Typed.is_hidden_in(masking.mode) => {
                attributes.remove("selected");
            }
            // What stands below says how the page looks.
            "style" => below.hides_texts = false,
            // The value of these is a number that the page shows, and no text: it may change.
            "progress" | "meter" | "li" => {
                let is_shown = tag != "li" || attributes.contains_key("value");
                if let Some(id) = node_id.filter(|_| is_shown) {
                    form_fields.remember(id, &Map::new(), NodeValue::Number, false);
                }
            }
            _ => {}
        }
        // After the fields: a placeholder can say that a field holds a secret.
        if masking.hides_texts {
            mask_text_attributes(Some(tag.as_str()), attributes);
        }
    }

    if let Some(children) = obj.get_mut("childNodes").and_then(Value::as_array_mut) {
        for child in children {
            if hides_text {
                if let Some(Value::String(text)) = child.get_mut("textContent") {
                    *text = mask_value_text(text);
                }
            }
            inspect_and_scrub_dom_node(child, below, form_fields);
        }
    }
}

/// Scrubs an rrweb event array in place according to `masking`, and adds its form fields to
/// the page's `form_fields`. What is typed into a field names it by its id alone: when no piece so
/// far serialized the field, the text is hidden, since nothing says that it is no secret (#17814).
pub(super) fn scrub_rrweb_events(
    events: &mut [Value],
    masking: Masking<'_>,
    form_fields: &mut ReplayFormFields,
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
                    inspect_and_scrub_dom_node(node, masking, form_fields);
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
                                inspect_and_scrub_dom_node(node, masking, form_fields);
                            }
                        }
                    }
                    if masking.hides_texts {
                        if let Some(texts) = data.get_mut("texts").and_then(Value::as_array_mut) {
                            for t in texts {
                                mask_page_text(t.get_mut("value"));
                            }
                        }
                    }
                    if let Some(attrs) = data.get_mut("attributes").and_then(Value::as_array_mut) {
                        for entry in attrs {
                            let id = entry.get("id").and_then(Value::as_i64);
                            let Some(changed) =
                                entry.get_mut("attributes").and_then(Value::as_object_mut)
                            else {
                                continue;
                            };
                            if form_fields.is_hidden(id, masking.mode) {
                                mask_value_attribute(changed);
                            }
                            if masking.hides_texts {
                                mask_text_attributes(None, changed);
                            }
                        }
                    }
                } else if source == 5 {
                    let id = data.get("id").and_then(Value::as_i64);
                    if let Some(Value::String(text)) = data.get_mut("text") {
                        if form_fields.is_hidden(id, masking.mode) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Scrubs a piece whose recorder hid nothing itself.
    fn scrub(events: &mut [Value], masking_mode: &str, fields: &mut ReplayFormFields) {
        scrub_rrweb_events(events, Masking::new(masking_mode, false), fields);
    }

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
        let mut fields = ReplayFormFields::default();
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
        scrub(&mut events, "MaskAllText", &mut fields);
        assert!(fields.is_hidden(Some(10), "MaskSensitiveInputsOnly"));
        assert!(fields.is_hidden(Some(11), "MaskSensitiveInputsOnly"));
        assert_eq!(
            events[1]["data"]["node"]["childNodes"][0]["textContent"],
            "••••••••••••••••"
        );
        assert_eq!(events[2]["data"]["texts"][0]["value"], "••••••••••••••••");
        assert_eq!(
            events[2]["data"]["attributes"][0]["attributes"]["value"],
            "•••"
        );
        assert_eq!(events[3]["data"]["text"], "•••");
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
        let mut default_events = vec![
            json!({ "type": 3, "data": { "source": 0, "adds": [
                { "node": { "type": 2, "id": 999, "tagName": "input", "attributes": { "name": "note" } } }
            ] } }),
            json!({ "type": 3, "data": { "source": 5, "id": 999, "text": "123-45-6789" } }),
        ];
        scrub(&mut default_events, "MaskSensitiveInputsOnly", &mut fields);
        assert_eq!(default_events[1]["data"]["text"], "***-**-****");
    }

    /// The value a page changes, as the server keeps it: what was typed into a field that no piece
    /// of the recording serialized is hidden, and so is any other value of a node it has not seen.
    /// A number that the page shows is left as it is.
    #[test]
    fn a_value_is_kept_only_of_a_node_that_the_server_has_seen() {
        let page = json!({ "type": 2, "data": { "node": { "type": 0, "id": 1, "childNodes": [
            { "type": 2, "id": 2, "tagName": "input", "attributes": { "name": "city" } },
            { "type": 2, "id": 3, "tagName": "select" },
            { "type": 2, "id": 4, "tagName": "progress", "attributes": { "max": "100" } },
            { "type": 2, "id": 5, "tagName": "meter", "attributes": { "value": "0.4" } },
            { "type": 2, "id": 6, "tagName": "li", "attributes": { "value": "3" } },
            { "type": 2, "id": 7, "tagName": "li", "attributes": {} },
            { "type": 2, "id": 8, "tagName": "input",
              "attributes": { "type": "password", "value": "hunter2" } }
        ] } } });
        // The password is shown, and the page recorded whole once more.
        let shown = json!({ "type": 2, "data": { "node": { "type": 2, "id": 8, "tagName": "input",
            "attributes": { "type": "text", "value": "hunter2" } } } });
        let mut fields = ReplayFormFields::default();
        let mut pages = [page, shown];
        scrub(&mut pages, "MaskSensitiveInputsOnly", &mut fields);
        assert_eq!(
            pages[1]["data"]["node"]["attributes"]["value"],
            mask_value_text("hunter2")
        );

        for (id, is_kept) in [
            (json!(2), true),
            (json!(3), true),
            (json!(4), true),
            (json!(5), true),
            (json!(6), true),
            (json!(7), false),
            (json!(8), false),
            (json!(9), false),
            (Value::Null, false),
        ] {
            let mut events = [
                json!({ "type": 3, "data": { "source": 5, "id": id, "text": "12" } }),
                json!({ "type": 3, "data": { "source": 0, "attributes": [
                    { "id": id, "attributes": { "value": "12", "title": "12" } }
                ] } }),
            ];
            scrub(&mut events, "MaskSensitiveInputsOnly", &mut fields);
            let kept = if is_kept { "12" } else { "•••" };
            assert_eq!(events[0]["data"]["text"], kept, "{id}");
            let changed = &events[1]["data"]["attributes"][0]["attributes"];
            assert_eq!(changed["value"], kept, "{id}");
            assert_eq!(changed["title"], "12", "{id}");
        }
    }

    /// What each masking mode leaves of a page's values: as the page has them at first, as it
    /// changes them, and as somebody types them.
    #[test]
    fn a_masking_mode_hides_the_values_that_it_says_wherever_they_are() {
        // Kept with "Mask sensitive inputs only", with "Mask inputs only", with "Mask all text".
        const TYPED: [bool; 3] = [true, false, false];
        const LABEL: [bool; 3] = [true, true, false];
        const NUMBER: [bool; 3] = [true, true, true];
        const SECRET: [bool; 3] = [false, false, false];
        const MODES: [&str; 3] = ["MaskSensitiveInputsOnly", "MaskInputsOnly", "MaskAllText"];
        assert_eq!(
            MODES.map(|mode| parse_masking_mode(Some(&json!(mode)))),
            MODES
        );
        for (tag, input_type, kept) in [
            ("input", None, TYPED),
            ("INPUT", Some("text"), TYPED),
            ("input", Some("number"), TYPED),
            ("input", Some("hidden"), TYPED),
            ("textarea", None, TYPED),
            ("select", None, TYPED),
            ("input", Some("submit"), LABEL),
            ("input", Some("Button"), LABEL),
            ("input", Some("reset"), LABEL),
            ("input", Some("checkbox"), LABEL),
            ("input", Some("radio"), LABEL),
            ("progress", None, NUMBER),
            ("meter", None, NUMBER),
            ("li", None, NUMBER),
            ("input", Some("password"), SECRET),
        ] {
            for (mode, is_kept) in MODES.into_iter().zip(kept) {
                let mut attributes = json!({ "value": "Springfield" });
                if let Some(input_type) = input_type {
                    attributes["type"] = json!(input_type);
                }
                let mut events = [
                    json!({ "type": 2, "data": { "node": { "type": 0, "id": 1, "childNodes": [
                        { "type": 2, "id": 2, "tagName": tag, "attributes": attributes }
                    ] } } }),
                    json!({ "type": 3, "data": { "source": 0, "attributes": [
                        { "id": 2, "attributes": { "value": "Springfield" } }
                    ] } }),
                    json!({ "type": 3, "data": { "source": 5, "id": 2, "text": "Springfield" } }),
                ];
                scrub(&mut events, mode, &mut ReplayFormFields::default());
                let expected = if is_kept { "Springfield" } else { "•••" };
                let node = &events[0]["data"]["node"]["childNodes"][0];
                let changed = &events[1]["data"]["attributes"][0]["attributes"];
                let stored = [
                    &node["attributes"]["value"],
                    &changed["value"],
                    &events[2]["data"]["text"],
                ];
                assert_eq!(stored, [expected; 3], "{tag} {input_type:?}: {mode}");
            }
        }
    }

    /// The value of a text area is the text below it until somebody types, and that of a list the
    /// option that is chosen.
    #[test]
    fn a_value_that_stands_below_its_field_is_hidden_with_it() {
        for (mode, text, is_chosen, value) in [
            ("MaskSensitiveInputsOnly", "Dear Alice", true, "1"),
            ("MaskInputsOnly", "•••", false, "1"),
            ("MaskAllText", "•••", false, "••••"),
        ] {
            let page = json!({ "type": 0, "childNodes": [
                { "type": 2, "id": 2, "tagName": "textarea", "childNodes": [
                    { "type": 3, "id": 3, "textContent": "Dear Alice" }
                ] },
                { "type": 2, "id": 4, "tagName": "select", "childNodes": [
                    { "type": 2, "id": 5, "tagName": "option",
                      "attributes": { "value": "1", "selected": true } }
                ] }
            ] });
            let mut events = [json!({ "type": 2, "data": { "node": page } })];
            scrub(&mut events, mode, &mut ReplayFormFields::default());
            let fields = &events[0]["data"]["node"]["childNodes"];
            assert_eq!(fields[0]["childNodes"][0]["textContent"], text, "{mode}");
            let option = &fields[1]["childNodes"][0]["attributes"];
            assert_eq!(option["selected"] == true, is_chosen, "{mode}");
            assert_eq!(option["value"], value, "{mode}");
        }
    }

    /// Whatever is hidden, what stands in its place does not tell how long it was, and what the
    /// recorder hid stays as it wrote it.
    #[test]
    fn what_stands_in_place_of_a_value_does_not_tell_its_length() {
        for (value, kept) in [
            ("", ""),
            ("7", "•••"),
            ("4111 1111 1111 1111", "•••"),
            ("a passphrase of many words, longer than any other", "•••"),
            ("•••", "•••"),
            ("••••••••••••••••", "••••••••••••••••"),
            // Dots that a page shows of a value of its own.
            ("•••••••••••", "•••"),
        ] {
            assert_eq!(mask_value_text(value), kept, "{value}");
        }
    }

    /// The texts that a page shows with the class `oneuptime-unmask` stay as they are when the
    /// recorder says that it hid the others: those the page has at first, adds and changes. Of
    /// one that hid less, every text is hidden, and how the page looks is not.
    #[test]
    fn a_page_shows_its_words_when_the_recorder_hid_the_others() {
        let long = "a".repeat(33);
        for (has_hidden_texts, text, kept) in [
            (true, "Orders", "Orders"),
            (true, "••••", "••••"),
            (false, "Orders", "••••"),
            (false, "Place the order", "••••••••••••••••"),
            (
                false,
                long.as_str(),
                "••••••••••••••••••••••••••••••••••••••••",
            ),
            (false, "••••••••••••••••", "••••••••••••••••"),
            (false, " \n", " \n"),
        ] {
            let mut events = [
                json!({ "type": 2, "data": { "node": { "type": 0, "id": 1, "childNodes": [
                    { "type": 2, "id": 2, "tagName": "h1",
                      "attributes": { "class": "oneuptime-unmask" },
                      "childNodes": [{ "type": 3, "id": 3, "textContent": text }] },
                    { "type": 2, "id": 4, "tagName": "style", "attributes": {},
                      "childNodes": [{ "type": 3, "id": 5, "textContent": "h1 { color: red }" }] }
                ] } } }),
                json!({ "type": 3, "data": { "source": 0,
                    "adds": [{ "parentId": 2, "node": { "type": 3, "id": 6, "textContent": text } }],
                    "texts": [{ "id": 3, "value": text }]
                } }),
            ];
            let masking = Masking::new("MaskAllText", has_hidden_texts);
            scrub_rrweb_events(&mut events, masking, &mut ReplayFormFields::default());
            let page = &events[0]["data"]["node"]["childNodes"];
            let change = &events[1]["data"];
            let stored = [
                &page[0]["childNodes"][0]["textContent"],
                &change["adds"][0]["node"]["textContent"],
                &change["texts"][0]["value"],
            ];
            assert_eq!(stored, [kept; 3], "{has_hidden_texts} {text}");
            let style = &page[1]["childNodes"][0]["textContent"];
            assert_eq!(style, "h1 { color: red }");
        }
    }

    /// Under "Mask all text" a text is hidden in an attribute as it is on the page: at first, in
    /// what the page adds and in what it changes. What the page is drawn with stays, and so does
    /// all of a piece whose recorder hid the texts itself.
    #[test]
    fn a_text_is_hidden_in_an_attribute_too() {
        const WORDS: &str = "Alice Smith, 12 Elm Street";
        const MASK: &str = "••••••••••••••••";
        const PAGE: &str = "https://shop.example.com/orders/507f1f77bcf86cd799439011?by=alice";
        let long_code = "a".repeat(33);
        let long_mask = HIDDEN_SIGN.to_string().repeat(40);
        // An element, an attribute and its value; what is stored of it when the page has it or
        // adds it, and when the page changes it.
        for (tag, name, value, at_first, changed) in [
            ("img", "alt", WORDS, MASK, MASK),
            ("a", "title", WORDS, MASK, MASK),
            ("input", "placeholder", WORDS, MASK, MASK),
            ("optgroup", "label", WORDS, MASK, MASK),
            ("nav", "aria-label", WORDS, MASK, MASK),
            ("div", "aria-description", WORDS, MASK, MASK),
            ("progress", "aria-valuetext", WORDS, MASK, MASK),
            ("div", "aria-placeholder", WORDS, MASK, MASK),
            ("div", "ARIA-RoleDescription", WORDS, MASK, MASK),
            ("option", "value", WORDS, MASK, "•••"),
            ("button", "value", WORDS, MASK, "•••"),
            ("DATA", "value", WORDS, MASK, "•••"),
            ("meta", "content", WORDS, MASK, MASK),
            ("div", "data-customer", WORDS, MASK, MASK),
            ("div", "Data-Email", "alice@example.com", MASK, MASK),
            ("div", "data-key", &long_code, &long_mask, &long_mask),
            ("iframe", "srcdoc", "<p>Alice Smith</p>", "", ""),
            (
                "a",
                "href",
                "mailto:alice@example.com",
                "mailto:[redacted]",
                "mailto:[redacted]",
            ),
            (
                "area",
                "href",
                " TEL:+1-555-0100",
                "tel:[redacted]",
                "tel:[redacted]",
            ),
            (
                "a",
                "href",
                PAGE,
                "https://shop.example.com/orders/[redacted]",
                PAGE,
            ),
            (
                "a",
                "href",
                "/orders?by=alice",
                "/orders",
                "/orders?by=alice",
            ),
        ]
        .into_iter()
        .chain(
            [
                ("img", "src", "/people/alice.png?size=2"),
                ("img", "srcset", "/a.png 1x, /b.png 2x"),
                ("video", "poster", "/cover.png?size=2"),
                ("p", "class", "note is wide"),
                ("p", "style", "color: red"),
                ("p", "id", "the first note"),
                ("div", "data-state", "open"),
                ("div", "data-part", &long_code[1..]),
                ("link", "href", "https://shop.example.com/app.css?v=3"),
                ("use", "href", "/icons.svg#sun"),
                ("a", "href", "#top"),
                ("a", "title", " "),
            ]
            .map(|(tag, name, value)| (tag, name, value, value, value)),
        ) {
            for has_hidden_texts in [false, true] {
                let element = |id: i64| json!({ "type": 2, "id": id, "tagName": tag, "attributes": { name: value } });
                let mut events = [
                    json!({ "type": 2, "data": { "node": { "type": 0, "id": 1, "childNodes": [element(2)] } } }),
                    json!({ "type": 3, "data": { "source": 0,
                        "adds": [{ "parentId": 1, "node": element(3) }],
                        "attributes": [{ "id": 2, "attributes": { name: value } }]
                    } }),
                ];
                let masking = Masking::new("MaskAllText", has_hidden_texts);
                scrub_rrweb_events(&mut events, masking, &mut ReplayFormFields::default());
                let change = &events[1]["data"];
                let stored = [
                    &events[0]["data"]["node"]["childNodes"][0]["attributes"][name],
                    &change["adds"][0]["node"]["attributes"][name],
                    &change["attributes"][0]["attributes"][name],
                ];
                // The value of a node that is no field is hidden by its id, whoever recorded it.
                let expected = match (has_hidden_texts, name) {
                    (false, _) => [at_first, at_first, changed],
                    (true, "value") => [value, value, changed],
                    (true, _) => [value; 3],
                };
                assert_eq!(stored, expected, "{tag} {name}: {value} {has_hidden_texts}");
            }
        }
    }

    /// What a field is called can say that it holds a secret. The server knows that also when it
    /// hides what the field is called.
    #[test]
    fn a_secret_field_is_known_by_the_placeholder_that_is_hidden() {
        let mut fields = ReplayFormFields::default();
        let mut events = [
            json!({ "type": 2, "data": { "node": { "type": 2, "id": 2, "tagName": "input",
            "attributes": { "placeholder": "Your password" } } } }),
        ];
        scrub(&mut events, "MaskAllText", &mut fields);
        assert_eq!(
            events[0]["data"]["node"]["attributes"]["placeholder"],
            "••••••••••••••••"
        );
        assert!(fields.is_hidden(Some(2), "MaskSensitiveInputsOnly"));
    }
}
