//! What the server's own SMS and calls go out through ([`ServerTelephonyConfig`]), high-risk
//! country pricing, GSM-7 owner SMS shortening (`NotificationSms`), owner email burst bundling
//! (`EmailRollupWriter`), user-local timestamp formatting, and channel verification message
//! builders (`#14451`, `#14454`, `#14455`, `#14422`).

use std::sync::LazyLock;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_i18n::ServerTranslator;
use ou_wire::is_empty_error_phrase;
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::email_templates::{EmailEnvelope, ONEUPTIME_PRODUCT_NAME};
use crate::installation_brand::installation_brand;
use crate::rollup_category::may_roll_up;
/// The category (`RollupCategory`'s stored value) an email of a
/// `UserNotificationSetting.eventType` rolls up in, from Node's table.
pub use crate::rollup_category::rollup_category_for_event;
use crate::voice_sms::{write_code_for_call, TwimlStep};

mod call_voice;
mod server;
mod twilio_variables;

pub use call_voice::projects_choose_call_voice;
pub(crate) use server::is_kept_encrypted;
pub use server::{
    provider_environment_answer, telephony_environment_warnings, SentThrough, ServerTelegramConfig,
    ServerTelephonyConfig, ServerWhatsAppConfig,
};
pub use twilio_variables::server_twilio_environment_answer;

// ============================================================================
// 1. High-Risk Country Dialing Codes (#14454 Finding 5)
// ============================================================================

/// Country dialing codes flagged as high-risk for IRSF / SMS pumping fraud
/// (exact parity with `packages/Common/Types/Call/CallRequest.ts:94-126`).
pub const HIGH_RISK_COUNTRY_DIALING_CODES: [&str; 16] = [
    "+92",  // Pakistan
    "+27",  // South Africa
    "+213", // Algeria
    "+371", // Latvia
    "+370", // Lithuania
    "+372", // Estonia
    "+252", // Somalia
    "+232", // Sierra Leone
    "+231", // Liberia
    "+53",  // Cuba
    "+960", // Maldives
    "+992", // Tajikistan
    "+880", // Bangladesh
    "+62",  // Indonesia
    "+84",  // Vietnam
    "+95",  // Myanmar
];

/// Returns `true` when `phone_number` begins with one of OneUptime's 16 high-risk
/// country dialing prefixes (`isHighRiskPhoneNumber`).
pub fn is_high_risk_phone_number(phone_number: &str) -> bool {
    let trimmed = phone_number.trim();
    HIGH_RISK_COUNTRY_DIALING_CODES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

// ============================================================================
// 2. GSM-7 Owner SMS Shortening (`NotificationSms.ts` + `Gsm7Text.ts`, #14422 Finding 4)
// ============================================================================

/// Standard footer appended to team-member notification SMS (`NOTIFICATION_SMS_TURN_OFF`).
pub const NOTIFICATION_SMS_TURN_OFF: &str = "Turn off in User Settings > Notification Settings.";

/// Formats a team-member notification SMS:
/// `"OneUptime: <sentence> Turn off in User Settings > Notification Settings."`
pub fn build_notification_sms(sentence: &str) -> String {
    format!("OneUptime: {} {NOTIFICATION_SMS_TURN_OFF}", sentence.trim())
}

fn is_gsm7_basic_char(ch: char) -> bool {
    matches!(
        ch,
        '@' | '£'
            | '$'
            | '¥'
            | 'è'
            | 'é'
            | 'ù'
            | 'ì'
            | 'ò'
            | 'Ç'
            | '\n'
            | 'Ø'
            | 'ø'
            | '\r'
            | 'Å'
            | 'å'
            | 'Δ'
            | '_'
            | 'Φ'
            | 'Γ'
            | 'Λ'
            | 'Ω'
            | 'Π'
            | 'Ψ'
            | 'Σ'
            | 'Θ'
            | 'Ξ'
            | 'Æ'
            | 'æ'
            | 'ß'
            | 'É'
            | ' '
            | '!'
            | '"'
            | '#'
            | '¤'
            | '%'
            | '&'
            | '\''
            | '('
            | ')'
            | '*'
            | '+'
            | ','
            | '-'
            | '.'
            | '/'
            | '0'..='9'
            | ':'
            | ';'
            | '<'
            | '='
            | '>'
            | '?'
            | '¡'
            | 'A'..='Z'
            | 'Ä'
            | 'Ö'
            | 'Ñ'
            | 'Ü'
            | '§'
            | '¿'
            | 'a'..='z'
            | 'ä'
            | 'ö'
            | 'ñ'
            | 'ü'
            | 'à'
    )
}

fn is_gsm7_extended_char(ch: char) -> bool {
    matches!(ch, '^' | '{' | '}' | '\\' | '[' | '~' | ']' | '|' | '€')
}

/// Counts SMS segments using GSM-7 (`160/153`) vs UCS-2 (`70/67`).
pub fn count_sms_segments(text: &str) -> u32 {
    if text.is_empty() {
        return 1;
    }
    let mut is_gsm7 = true;
    let mut gsm_units: usize = 0;
    let mut utf16_units: usize = 0;
    for ch in text.chars() {
        utf16_units = utf16_units.saturating_add(ch.len_utf16());
        if is_gsm7_basic_char(ch) {
            gsm_units = gsm_units.saturating_add(1);
        } else if is_gsm7_extended_char(ch) {
            gsm_units = gsm_units.saturating_add(2);
        } else {
            is_gsm7 = false;
        }
    }
    let (units, single, multi) = if is_gsm7 {
        (gsm_units, 160usize, 153usize)
    } else {
        (utf16_units, 70usize, 67usize)
    };
    if units <= single {
        1
    } else {
        u32::try_from(units.div_ceil(multi).max(1)).unwrap_or(u32::MAX)
    }
}

/// Replaces common typographic punctuation, dashes, bullets, arrows, math signs,
/// and non-GSM7 Latin diacritics with GSM-7 look-alikes while preserving URLs and
/// non-Latin scripts (`Gsm7Text.ts` `toGsm7Message`).
pub fn to_gsm7_message(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in split_preserving_urls(text) {
        if token.starts_with("http://") || token.starts_with("https://") {
            out.push_str(token);
            continue;
        }
        for ch in token.chars() {
            if is_gsm7_basic_char(ch) || is_gsm7_extended_char(ch) {
                out.push(ch);
                continue;
            }
            if let Some(repl) = gsm7_look_alike(ch) {
                out.push_str(repl);
                continue;
            }
            // Strip invisible formatters and common pictographic emoji; keep non-Latin scripts.
            let cp = ch as u32;
            if is_stripped_symbol_or_emoji(cp) {
                continue;
            }
            out.push(ch);
        }
    }
    // Collapse repeated spaces introduced by stripping emojis/bullets.
    let mut cleaned = String::with_capacity(out.len());
    let mut prev_space = false;
    for ch in out.chars() {
        if ch == ' ' {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            prev_space = false;
            cleaned.push(ch);
        }
    }
    cleaned.trim().to_owned()
}

// ============================================================================
// 2b. A whole text message as OneUptime writes its own (`Gsm7Text.writeSmsMessage`, #15502)
// ============================================================================

/// A whole text message as OneUptime writes its own (a status page's to its subscribers,
/// `SubscriberSms.writeDefaultSubscriberSms`): in GSM-7's characters wherever a character has
/// a look-alike ([`to_gsm7_message`]), when that leaves none GSM-7 lacks outside its links; a
/// text in another script - Cyrillic, Japanese, Persian - goes out in UCS-2 whatever its
/// punctuation, so it keeps every character as written ([`to_ucs2_message`]): there a
/// look-alike costs as much and only reads worse. No space at either end.
pub fn write_sms_message(text: &str) -> String {
    let gsm7 = to_gsm7_message(text);
    let gsm7 = gsm7.trim();
    if is_gsm7_outside_links(gsm7) {
        gsm7.to_owned()
    } else {
        to_ucs2_message(text).trim().to_owned()
    }
}

/// Whether a message's words are all GSM-7's characters, its links aside
/// (`isGsm7OutsideLinks`): a link goes out exactly as written, whatever it holds, so it does not
/// decide how the words around it are written.
pub fn is_gsm7_outside_links(text: &str) -> bool {
    fn word_is_gsm7(word: &mut String) -> bool {
        let gsm7 = is_link_word(word) || word.chars().all(is_gsm7_char);
        word.clear();
        gsm7
    }
    let mut word = String::new();
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            if !word_is_gsm7(&mut word) || !is_gsm7_char(ch) {
                return false;
            }
            continue;
        }
        word.push(ch);
    }
    word_is_gsm7(&mut word)
}

/// A whole message as [`to_ucs2_text`] writes it, but for its links, which go out exactly as
/// written (`toUcs2Message`). Spaces are single, and none is left where a character was left out.
pub fn to_ucs2_message(text: &str) -> String {
    fn flush(written: &mut String, word: &mut String) {
        if is_link_word(word) {
            written.push_str(word);
        } else {
            written.push_str(&to_ucs2_text(word));
        }
        word.clear();
    }
    let mut written = String::new();
    let mut word = String::new();
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            flush(&mut written, &mut word);
            let mut buf = [0u8; 4];
            written.push_str(&to_ucs2_text(ch.encode_utf8(&mut buf)));
            continue;
        }
        word.push(ch);
    }
    flush(&mut written, &mut word);
    collapse_spaces(&written)
}

/// A text that goes out in UCS-2 whatever its punctuation (`toUcs2Text`): every character as
/// written (in NFC) but for what says nothing - an emoji (a sign with a look-alike, such as
/// (c) or <->, is text and stays), invisible formatting (a joiner between two letters of a
/// script it shapes stays, and so do the marks that keep a value's own direction in a sentence
/// read from the right), control and private-use characters, and a mark with nothing before it
/// to carry it. A space of any kind, and a tab, is a space.
pub fn to_ucs2_text(text: &str) -> String {
    let characters: Vec<char> = text.nfc().collect();
    let mut written = String::new();
    for (index, &ch) in characters.iter().enumerate() {
        if ch == '\n' || ch == '\r' {
            written.push(ch);
            continue;
        }
        if ch == '\t' || is_space_character(ch) {
            written.push(' ');
            continue;
        }
        if ch == ZERO_WIDTH_JOINER || ch == ZERO_WIDTH_NON_JOINER {
            // Kept only between two letters of a script that is kept as written.
            let before = index
                .checked_sub(1)
                .and_then(|i| characters.get(i))
                .copied();
            let after = characters.get(index + 1).copied();
            if is_kept_script_letter(before) && is_kept_script_letter(after) {
                written.push(ch);
            }
            continue;
        }
        if BIDI_MARKS.contains(&ch) {
            written.push(ch);
            continue;
        }
        if (is_emoji_part(ch) && gsm7_look_alike(ch).is_none())
            || has_unicode_class(&FORMAT_CHARACTER, ch)
            || has_unicode_class(&CONTROL_CHARACTER, ch)
            || has_unicode_class(&PRIVATE_USE_CHARACTER, ch)
        {
            continue;
        }
        if has_unicode_class(&MARK, ch) && written.is_empty() {
            continue;
        }
        written.push(ch);
    }
    written
}

/// Joiners that shape the letters of some scripts (Persian, the Indic ones).
const ZERO_WIDTH_NON_JOINER: char = '\u{200C}';
const ZERO_WIDTH_JOINER: char = '\u{200D}';

/// The invisible marks that say which way a run of text reads (`BIDI_MARKS`): the isolates a
/// Persian sentence puts around an English title, the left-to-right, right-to-left and Arabic
/// letter marks.
const BIDI_MARKS: [char; 7] = [
    '\u{200E}', '\u{200F}', '\u{061C}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];

static PICTOGRAPH: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\p{Extended_Pictographic}").ok());
static EMOJI_MODIFIER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\p{Emoji_Modifier}").ok());
static REGIONAL_INDICATOR: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\p{Regional_Indicator}").ok());
static FORMAT_CHARACTER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\p{Cf}").ok());
static CONTROL_CHARACTER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\p{Cc}").ok());
/// A private-use character (an icon font's glyph): nothing a reader can read. (A lone
/// surrogate, Node's other unreadable character, is no `char`.)
static PRIVATE_USE_CHARACTER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\p{Co}").ok());
static SPACE_CHARACTER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{Zs}\p{Zl}\p{Zp}]").ok());
static MARK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\p{M}").ok());
static LETTER_OR_MARK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{L}\p{M}]").ok());

/// Whether `ch` is of the Unicode class `class` matches, as Node's `/\p{...}/u` tests it.
fn has_unicode_class(class: &LazyLock<Option<Regex>>, ch: char) -> bool {
    let mut buf = [0u8; 4];
    let text: &str = ch.encode_utf8(&mut buf);
    class.as_ref().is_some_and(|regex| regex.is_match(text))
}

fn is_space_character(ch: char) -> bool {
    has_unicode_class(&SPACE_CHARACTER, ch)
}

/// What JavaScript's `\s` matches.
fn is_js_whitespace(ch: char) -> bool {
    ou_config::js::is_whitespace(ch)
}

fn is_gsm7_char(ch: char) -> bool {
    is_gsm7_basic_char(ch) || is_gsm7_extended_char(ch)
}

/// Whether the character is part of an emoji: a pictograph or what dresses one (`isEmojiPart`).
fn is_emoji_part(ch: char) -> bool {
    has_unicode_class(&PICTOGRAPH, ch)
        || has_unicode_class(&EMOJI_MODIFIER, ch)
        || has_unicode_class(&REGIONAL_INDICATOR, ch)
        || matches!(
            ch,
            '\u{FE0E}' | '\u{FE0F}' | '\u{20E3}' | '\u{E0020}'..='\u{E007F}'
        )
}

/// A letter (or mark) GSM-7 lacks, of a script the text keeps as written: the neighbours a
/// joiner shapes (`isKeptScriptLetter`).
fn is_kept_script_letter(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| {
        has_unicode_class(&LETTER_OR_MARK, ch) && !is_gsm7_char(ch) && !is_emoji_part(ch)
    })
}

/// Whether a word of a message is (or starts with) a link (`isLinkWord`): after an opening
/// bracket or quote, `https://` or `http://`.
fn is_link_word(word: &str) -> bool {
    let rest = word.trim_start_matches(['(', '<', '[', '"', '\'']);
    let lower = rest.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// The text with every run of spaces one space, and no space at the start or end of a line
/// (`collapseSpaces`).
fn collapse_spaces(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut pending_space = false;
    let mut last: Option<char> = None;
    for ch in text.chars() {
        if ch == ' ' {
            pending_space = true;
            continue;
        }
        if ch == '\n' || ch == '\r' {
            pending_space = false;
            collapsed.push(ch);
            last = Some(ch);
            continue;
        }
        if pending_space {
            if last.is_some_and(|last| last != '\n' && last != '\r') {
                collapsed.push(' ');
            }
            pending_space = false;
        }
        collapsed.push(ch);
        last = Some(ch);
    }
    collapsed
}

fn split_preserving_urls(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let url_start = match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(start) = url_start else {
            parts.push(rest);
            break;
        };
        if start > 0 {
            parts.push(&rest[..start]);
        }
        let after_start = &rest[start..];
        let url_end = after_start
            .find(char::is_whitespace)
            .unwrap_or(after_start.len());
        parts.push(&after_start[..url_end]);
        rest = &after_start[url_end..];
    }
    parts
}

fn gsm7_look_alike(ch: char) -> Option<&'static str> {
    Some(match ch {
        '\t' | '\u{00A0}' | '\u{2002}' | '\u{2003}' | '\u{2009}' | '\u{202F}' => " ",
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' | '\u{2035}' | '`' | '´'
        | '‹' | '›' => "'",
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' | '\u{2036}' | '«' | '»' => {
            "\""
        }
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
        | '\u{2043}' | '\u{2212}' | '\u{2022}' | '\u{2023}' | '\u{2027}' | '\u{00B7}'
        | '\u{2219}' => "-",
        '\u{2026}' => "...",
        '\u{2044}' | '\u{2215}' | '÷' => "/",
        '×' => "x",
        '±' => "+/-",
        '≤' => "<=",
        '≥' => ">=",
        '≠' => "!=",
        '≈' => "~",
        '→' | '⟶' | '➔' | '➜' | '➡' => "->",
        '←' | '⟵' | '⬅' => "<-",
        '↔' => "<->",
        '⇒' => "=>",
        '⇐' => "<=",
        '⇔' => "<=>",
        '©' => "(c)",
        '®' => "(R)",
        '™' => "TM",
        '‼' => "!!",
        '⁉' => "!?",
        '¢' => "c",
        '‰' => " per mille",
        'µ' => "u",
        'á' | 'â' | 'ã' | 'ā' | 'ă' | 'ą' => "a",
        'Á' | 'Â' | 'Ã' | 'À' | 'Ā' | 'Ă' | 'Ą' => "A",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'đ' | 'ď' => "d",
        'Đ' | 'Ď' => "D",
        'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'È' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ł' | 'ĺ' | 'ļ' | 'ľ' => "l",
        'Ł' | 'Ĺ' | 'Ļ' | 'Ľ' => "L",
        'ń' | 'ņ' | 'ň' | 'ŋ' => "n",
        'Ń' | 'Ņ' | 'Ň' | 'Ŋ' => "N",
        'ó' | 'ô' | 'õ' | 'ō' | 'ŏ' | 'ő' => "o",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ō' | 'Ŏ' | 'Ő' => "O",
        'œ' => "oe",
        'Œ' => "OE",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'Ș' => "S",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
        'Ţ' | 'Ť' | 'Ŧ' | 'Ț' => "T",
        'ú' | 'û' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ù' | 'Ú' | 'Û' | 'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'Ý' | 'Ÿ' | 'Ŷ' => "Y",
        'ź' | 'ż' | 'ž' => "z",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'þ' => "th",
        'Þ' => "TH",
        _ => return None,
    })
}

fn is_stripped_symbol_or_emoji(cp: u32) -> bool {
    matches!(
        cp,
        0x200B..=0x200F
            | 0x202A..=0x202E
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xE000..=0xF8FF
            | 0x1F300..=0x1FAFF
            | 0x2600..=0x27BF
    )
}

/// Prepares an owner notification SMS for sending (`fitNotificationSmsForSending`,
/// `#14422` Finding 4): converts to GSM-7 look-alikes, drops the turn-off footer
/// when doing so fits the message into 1 SMS segment, and caps extremely long owner
/// SMS texts to at most 3 GSM-7 segments (~459 chars) while preserving any trailing URL.
/// It is made to fit with the installation's own name in it, as it goes out.
pub fn fit_notification_sms_for_sending(message: &str) -> String {
    let written = installation_brand()
        .text(&to_gsm7_message(message))
        .into_owned();
    if count_sms_segments(&written) <= 1 {
        return written;
    }
    let ending = format!(" {NOTIFICATION_SMS_TURN_OFF}");
    let trimmed_footer = if let Some(without_turn_off) = written.strip_suffix(&ending) {
        if count_sms_segments(without_turn_off) <= 1 {
            return without_turn_off.to_owned();
        }
        without_turn_off.to_owned()
    } else {
        written.clone()
    };

    // Cap overly long owner SMS messages at 3 segments (~459 GSM-7 chars), keeping any trailing URL.
    const MAX_OWNER_SMS_CHARS: usize = 459;
    if trimmed_footer.chars().count() <= MAX_OWNER_SMS_CHARS {
        return trimmed_footer;
    }
    if let Some(url_idx) = trimmed_footer
        .rfind("https://")
        .or_else(|| trimmed_footer.rfind("http://"))
    {
        let prefix = trimmed_footer[..url_idx].trim_end();
        let url_part = trimmed_footer[url_idx..].trim();
        let url_chars = url_part.chars().count();
        if url_chars + 16 < MAX_OWNER_SMS_CHARS {
            let budget = MAX_OWNER_SMS_CHARS - url_chars - 5;
            let short_prefix: String = prefix.chars().take(budget).collect();
            return format!("{}... {}", short_prefix.trim_end(), url_part);
        }
    }
    let mut clipped: String = trimmed_footer
        .chars()
        .take(MAX_OWNER_SMS_CHARS - 3)
        .collect();
    clipped.push_str("...");
    clipped
}

// ============================================================================
// 3. Owner Email Burst Bundling (`EmailRollupWriter.ts`, #14422 Finding 4)
// ============================================================================

/// First N owner emails per `(project, user, address, category)` in 30 minutes go immediately.
pub const EMAIL_ROLLUP_BURST_THRESHOLD: i64 = 4;

/// Sliding window in minutes for owner email burst counting.
pub const EMAIL_ROLLUP_BURST_WINDOW_MINUTES: i64 = 30;

/// Maximum stored subject length in `UserNotificationEmailRollupItem`.
pub const EMAIL_ROLLUP_SUBJECT_MAX_LENGTH: usize = 500;

const KNOWN_ROLLUP_LINK_VARS: [&str; 15] = [
    "incidentViewLink",
    "alertViewLink",
    "episodeViewLink",
    "incidentEpisodeViewLink",
    "alertEpisodeViewLink",
    "monitorViewLink",
    "scheduledMaintenanceViewLink",
    "statusPageViewLink",
    "sloViewLink",
    "viewProbesLink",
    "viewProbeLink",
    "viewAIAgentsLink",
    "viewAIAgentLink",
    "deviceViewLink",
    "onCallPolicyViewLink",
];

/// Extracts the primary absolute HTTP(S) deep link from an email template's vars map.
pub fn extract_rollup_view_link(vars: &Map<String, Value>) -> Option<String> {
    for key in KNOWN_ROLLUP_LINK_VARS {
        if let Some(val) = vars.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return Some(trimmed.to_owned());
            }
        }
    }
    for (key, val) in vars {
        if key.ends_with("Link") {
            if let Some(s) = val.as_str() {
                let trimmed = s.trim();
                if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

fn strip_handlebars_braces(text: &str) -> String {
    text.replace("{{", "").replace("}}", "")
}

fn sanitize_hex_color(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    let hex = trimmed.strip_prefix('#')?;
    if (hex.len() == 6 || hex.len() == 3) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Decision made by [`record_or_defer_owner_email`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailRollupDecision {
    /// Send the individual email immediately (below burst threshold, user disabled rollup,
    /// or fail-open on bookkeeping error).
    SendNow,
    /// Deferred into `UserNotificationEmailRollupItem` (`sentAt IS NULL`); the flush job
    /// (`EmailRollup:FlushDueRollups`) will send it in a single bundled digest email.
    DeferredToRollup,
}

/// Records an owner email in `UserNotificationEmailRollupItem` and decides whether to
/// send it immediately or defer it into the user's burst rollup (`EmailRollupWriter.ts`,
/// `#14422` Finding 4). One that cannot wait ([`may_roll_up`]) is sent and not recorded, so it
/// does not count towards the rollup of the others.
///
/// Fails open (`EmailRollupDecision::SendNow`) on any database error so broken rollup
/// bookkeeping can NEVER drop a notification.
pub async fn record_or_defer_owner_email(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    to_email: &str,
    event_type: &str,
    envelope: &EmailEnvelope,
    now: DateTime<Utc>,
) -> EmailRollupDecision {
    if !may_roll_up(event_type) {
        return EmailRollupDecision::SendNow;
    }
    // 1. Respect user opt-out in `UserNotificationEmailRollupSetting`.
    let setting_enabled: Option<bool> = match sqlx::query_scalar(
        r#"SELECT "isEnabled"
           FROM "UserNotificationEmailRollupSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(error = %err, "EmailRollup setting lookup failed; failing open");
            return EmailRollupDecision::SendNow;
        }
    };

    if setting_enabled == Some(false) {
        return EmailRollupDecision::SendNow;
    }

    let category = rollup_category_for_event(event_type);
    let normalized_email = to_email.trim().to_ascii_lowercase();
    let window_start = now - ChronoDuration::minutes(EMAIL_ROLLUP_BURST_WINDOW_MINUTES);

    // 2. Count recent rollup-tracked items for (projectId, userId, toEmail, rollupCategory).
    let recent_count: i64 = match sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "UserNotificationEmailRollupItem"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND LOWER("toEmail") = $3
             AND "rollupCategory" = $4
             AND "createdAt" >= $5
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(&normalized_email)
    .bind(category)
    .bind(window_start)
    .fetch_one(pool)
    .await
    {
        Ok(cnt) => cnt,
        Err(err) => {
            tracing::warn!(error = %err, "EmailRollup count failed; failing open");
            return EmailRollupDecision::SendNow;
        }
    };

    let deferred = recent_count >= EMAIL_ROLLUP_BURST_THRESHOLD;
    let safe_subject = clip_text(
        &strip_handlebars_braces(envelope.subject.trim()),
        EMAIL_ROLLUP_SUBJECT_MAX_LENGTH,
    );
    let view_link = extract_rollup_view_link(&envelope.vars);
    let severity_var = match category {
        "alerts" => Some("alertSeverity"),
        "incidents" => Some("incidentSeverity"),
        "alert-episodes" | "incident-episodes" => Some("episodeSeverity"),
        _ => None,
    };
    let severity = severity_var
        .and_then(|k| envelope.vars.get(k))
        .and_then(Value::as_str)
        .map(|s| clip_text(s.trim(), 100))
        .filter(|s| !s.is_empty());
    let severity_color = severity_var
        .and_then(|k| envelope.vars.get(&format!("{k}Color")))
        .and_then(Value::as_str);
    let severity_color = sanitize_hex_color(severity_color);
    let current_state = envelope
        .vars
        .get("currentState")
        .or_else(|| envelope.vars.get("currentStatus"))
        .and_then(Value::as_str)
        .map(|s| clip_text(s.trim(), 100))
        .filter(|s| !s.is_empty());
    let current_state_color = sanitize_hex_color(
        envelope
            .vars
            .get("currentStateColor")
            .or_else(|| envelope.vars.get("currentStatusColor"))
            .and_then(Value::as_str),
    );
    let sent_at: Option<DateTime<Utc>> = if deferred { None } else { Some(now) };

    let insert_res = sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupItem" (
               "_id", "createdAt", "updatedAt", "version",
               "projectId", "userId", "toEmail", "eventType", "rollupCategory",
               "subject", "viewLink", "severity", "severityColor",
               "currentState", "currentStateColor", "sentAt", "createdByActorType"
           ) VALUES (
               $1, $2, $2, 1,
               $3, $4, $5, $6, $7,
               $8, $9, $10, $11,
               $12, $13, $14, 'System'
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(user_id)
    .bind(&normalized_email)
    .bind(event_type)
    .bind(category)
    .bind(&safe_subject)
    .bind(view_link.as_deref())
    .bind(severity.as_deref())
    .bind(severity_color.as_deref())
    .bind(current_state.as_deref())
    .bind(current_state_color.as_deref())
    .bind(sent_at)
    .execute(pool)
    .await;

    if let Err(err) = insert_res {
        tracing::warn!(error = %err, "EmailRollup insert failed; failing open to SendNow");
        return EmailRollupDecision::SendNow;
    }

    if deferred {
        EmailRollupDecision::DeferredToRollup
    } else {
        EmailRollupDecision::SendNow
    }
}

/// Takes back what [`record_or_defer_owner_email`] recorded at `now` of an email to be sent at
/// once, which no mail server took: it does not count towards the rollup of the others, nor of its
/// own next try.
pub async fn forget_unsent_owner_email(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    to_email: &str,
    event_type: &str,
    now: DateTime<Utc>,
) {
    let forgotten = sqlx::query(
        r#"DELETE FROM "UserNotificationEmailRollupItem"
           WHERE "projectId" = $1 AND "userId" = $2 AND "toEmail" = $3 AND "eventType" = $4
             AND "createdAt" = $5 AND "sentAt" IS NOT NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(to_email.trim().to_ascii_lowercase())
    .bind(event_type)
    .bind(now)
    .execute(pool)
    .await;
    if let Err(error) = forgotten {
        tracing::warn!(%error, "An email that was not sent counts towards the rollup of the others");
    }
}

// ============================================================================
// 4. User-Local Timestamp Formatting (#14422 Finding 2)
// =====================================================================// 5. Channel Verification Message & Telegram Linking Helpers (#14451 Findings 1 & 2)
// ============================================================================

/// Dashboard-compatible response payload for Telegram linking dialog
/// (`packages/Common/Server/API/UserTelegramAPI.ts:132-140`, `#14451` Finding 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramVerificationInfo {
    pub item_id: String,
    pub verification_code: String,
    pub telegram_bot_username: String,
    pub deep_link_url: String,
    pub start_command: String,
    pub is_verified: bool,
    pub chat_id: Option<String>,
}

/// Builds the exact fields the Dashboard Telegram linking dialog reads (`#14451` Finding 2).
pub fn build_telegram_verification_info(
    item_id: &str,
    verification_code: &str,
    bot_username: Option<&str>,
    is_verified: bool,
    chat_id: Option<String>,
) -> TelegramVerificationInfo {
    let clean_bot = bot_username
        .unwrap_or("")
        .trim()
        .trim_start_matches('@')
        .to_owned();
    let code = verification_code.trim().to_owned();
    let deep_link_url = if !clean_bot.is_empty() && !code.is_empty() {
        format!("https://t.me/{clean_bot}?start={code}")
    } else {
        String::new()
    };
    let start_command = if !code.is_empty() {
        format!("/start {code}")
    } else {
        String::new()
    };
    TelegramVerificationInfo {
        item_id: item_id.to_owned(),
        verification_code: code,
        telegram_bot_username: clean_bot,
        deep_link_url,
        start_command,
        is_verified,
        chat_id,
    }
}

/// Builds the `VerificationCode.hbs` email envelope sent when adding or resending a
/// `UserEmail` verification code (`UserEmailService.ts`, `#14451` Finding 1).
pub fn build_channel_verification_email(code: &str) -> EmailEnvelope {
    let subject = "Verify this email address";
    let mut vars = Map::new();
    vars.insert("code".to_owned(), Value::String(code.trim().to_owned()));
    // The title in the email.
    vars.insert("subject".to_owned(), Value::String(subject.to_owned()));
    EmailEnvelope {
        subject: subject.to_owned(),
        is_subject_literal: true,
        template_type: Some("VerificationCode.hbs".to_owned()),
        vars,
        body: None,
        language: None,
    }
}

/// The SMS that verifies a number for somebody's pages, in their language
/// (`VerificationCodeSms.ts`).
pub fn build_channel_verification_sms(translator: ServerTranslator, code: &str) -> String {
    verification_sms(
        translator,
        "This message is from {{product}}. Your verification code is {{code}}",
        code,
    )
}

/// The SMS that verifies a number for incoming calls: it says what for, as the same person may be
/// verifying the number for their pages too.
pub fn build_incoming_call_number_verification_sms(
    translator: ServerTranslator,
    code: &str,
) -> String {
    verification_sms(
        translator,
        "This message is from {{product}}. Your verification code for incoming call routing is {{code}}",
        code,
    )
}

fn verification_sms(translator: ServerTranslator, sentence: &str, code: &str) -> String {
    write_sms_message(&translator.translate_template(
        sentence,
        &[("product", ONEUPTIME_PRODUCT_NAME), ("code", code.trim())],
    ))
}

/// What the call that verifies a number says, in one text and step by step: the code three times,
/// a digit at a time (`VerificationCodeCall.ts`).
pub fn build_channel_verification_call(
    translator: ServerTranslator,
    code: &str,
) -> (String, Vec<TwimlStep>) {
    let code = write_code_for_call(code.trim());
    let say = |sentence: &str, name: &str, value: &str| {
        translator.translate_template(sentence, &[(name, value)])
    };
    let opening = say(
        "This is a call from {{project}}.",
        "project",
        ONEUPTIME_PRODUCT_NAME,
    );
    let the_code = say("Your verification code is {{code}}.", "code", &code);
    let goodbye = say(
        "Thank you for using {{product}}. Good bye.",
        "product",
        ONEUPTIME_PRODUCT_NAME,
    );
    let sentences = [&opening, &the_code, &the_code, &the_code, &goodbye];
    let steps = sentences
        .iter()
        .map(|sentence| TwimlStep::SaySpoken {
            message: (*sentence).clone(),
            record_number: None,
            code: Some(code.clone()),
        })
        .chain([TwimlStep::Hangup])
        .collect();
    (sentences.map(String::as_str).join(" "), steps)
}

/// What somebody is told when their code did not go out: where it was to go, and `reason` as its
/// sender gave it (`ChannelVerification.getSendFailureException`).
pub fn code_not_sent_message(destination: &str, reason: &str) -> String {
    let reason = reason.trim();
    let (reason, stop) = if is_empty_error_phrase(reason) {
        (
            "The message service did not say why. Try again in a moment.",
            "",
        )
    } else if reason.ends_with(['.', '!', '?']) {
        (reason, "")
    } else {
        (reason, ".")
    };
    format!("The verification code was not sent to {destination}. {reason}{stop}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_hunt_s_email_rolls_up_with_hunts_and_never_with_scheduled_maintenance() {
        // Node's `ROLLUP_CATEGORY_BY_EVENT_TYPE`: a scheduled hunt's find is a Security Hunts
        // email, though its event names security events.
        assert_eq!(
            rollup_category_for_event(
                "Send notification when a scheduled hunt that names me or my team finds security events"
            ),
            "security-hunts"
        );
        // Scheduled maintenance's events and security cases' are still filed as Node filed them.
        for event in [
            "Send event created notification when I am the owner of the event",
            "Send event state changed notification when I am the owner of the event",
            "Send reminder notification when a scheduled maintenance event I own is still not complete",
        ] {
            assert_eq!(rollup_category_for_event(event), "scheduled-maintenance", "{event}");
        }
        assert_eq!(
            rollup_category_for_event(
                "Send notification when a security case is assigned to me or to a team I am on"
            ),
            "security-cases"
        );
    }

    #[test]
    fn high_risk_phone_numbers_match_node_list() {
        assert!(is_high_risk_phone_number("+923001234567"));
        assert!(is_high_risk_phone_number("+628123456789"));
        assert!(is_high_risk_phone_number("+27111234567"));
        assert!(!is_high_risk_phone_number("+14155551234"));
        assert!(!is_high_risk_phone_number("+442071234567"));
    }

    #[test]
    fn notification_sms_folds_curly_quotes_and_drops_footer_for_single_segment() {
        let raw = build_notification_sms(
            "Incident #42 (“Checkout API — down”) is now Acknowledged. View: https://app.example.com/i/42",
        );
        let fitted = fit_notification_sms_for_sending(&raw);
        assert!(!fitted.contains('“'));
        assert!(!fitted.contains('—'));
        assert!(fitted.contains("https://app.example.com/i/42"));
        assert_eq!(count_sms_segments(&fitted), 1);
    }

    #[test]
    fn long_owner_sms_is_shortened_preserving_url() {
        let long_title = "A".repeat(600);
        let raw =
            format!("OneUptime: Incident #9 ({long_title}). View: https://app.example.com/i/9");
        let fitted = fit_notification_sms_for_sending(&raw);
        assert!(fitted.len() <= 459);
        assert!(fitted.ends_with("https://app.example.com/i/9"));
        assert!(count_sms_segments(&fitted) <= 3);
    }

    #[test]
    fn telegram_verification_info_matches_dashboard_fields() {
        let info = build_telegram_verification_info(
            "item-1",
            "abc123",
            Some("@oneuptime_bot"),
            false,
            None,
        );
        let json = serde_json::to_value(&info).unwrap_or_default();
        assert_eq!(json["verificationCode"], "abc123");
        assert_eq!(json["telegramBotUsername"], "oneuptime_bot");
        assert_eq!(
            json["deepLinkUrl"],
            "https://t.me/oneuptime_bot?start=abc123"
        );
        assert_eq!(json["startCommand"], "/start abc123");
    }

    #[test]
    fn the_unicode_classes_node_s_sms_writer_reads_are_known() {
        for (class, sample) in [
            (&PICTOGRAPH, '🔥'),
            (&EMOJI_MODIFIER, '\u{1F3FB}'),
            (&REGIONAL_INDICATOR, '\u{1F1E9}'),
            (&FORMAT_CHARACTER, '\u{200B}'),
            (&CONTROL_CHARACTER, '\u{0007}'),
            (&PRIVATE_USE_CHARACTER, '\u{E000}'),
            (&SPACE_CHARACTER, '\u{3000}'),
            (&MARK, '\u{0301}'),
            (&LETTER_OR_MARK, 'Ж'),
        ] {
            assert!(class.is_some(), "a class did not compile");
            assert!(has_unicode_class(class, sample), "{sample:?}");
            assert!(!has_unicode_class(class, '1'), "{sample:?}");
        }
    }

    /// Node's `writeSmsMessage`: a text GSM-7 can carry once its punctuation has look-alikes
    /// is written with them; a text in another script keeps its punctuation as written,
    /// dropping only what says nothing; links go out exactly as written either way.
    #[test]
    fn a_text_in_another_script_keeps_its_punctuation_as_node_wrote_it() {
        // German: the curly quotes and the dash have look-alikes, and nothing else is missing.
        assert_eq!(
            write_sms_message("„Kasse“ – gestört 🔥 https://status.example/x?a=1"),
            "\"Kasse\" - gestört https://status.example/x?a=1"
        );
        // Japanese: a full-width colon and brackets stay; the emoji goes.
        assert_eq!(
            write_sms_message("事件：Acme（欧洲）🚨 https://status.example/i/1"),
            "事件：Acme（欧洲） https://status.example/i/1"
        );
        // Russian: its guillemets and its dash stay as written.
        assert_eq!(
            write_sms_message("Подтвердите подписку на «Acme» — https://status.example/c?t=1"),
            "Подтвердите подписку на «Acme» — https://status.example/c?t=1"
        );
        // Persian: the isolates around an English title and the joiner between two letters
        // stay; a zero-width space and a joiner after a space do not.
        assert_eq!(
            write_sms_message(
                "وضعیت \u{2068}Acme (Critical)\u{2069}\u{200B} می\u{200C}شود \u{200C}x"
            ),
            "وضعیت \u{2068}Acme (Critical)\u{2069} می\u{200C}شود x"
        );
        // A mark with nothing before it, a tab, and spaces left by an emoji.
        assert_eq!(to_ucs2_message("\u{0301}Ж\tЖ 🚨  Ж\n"), "Ж Ж Ж\n");
        // NFC: a letter and its combining accent are one character.
        assert_eq!(to_ucs2_text("Cafe\u{0301} Ж"), "Caf\u{00E9} Ж");
        // Signs with a look-alike are text, and stay in UCS-2.
        assert_eq!(to_ucs2_text("© ™ ↔"), "© ™ ↔");
    }

    #[test]
    fn a_message_s_links_do_not_decide_how_its_words_are_written() {
        assert!(is_gsm7_outside_links(
            "Confirm: https://status.example/ü?x=é"
        ));
        assert!(is_gsm7_outside_links(
            "(https://a.example/é) [http://b.example/ß]"
        ));
        assert!(!is_gsm7_outside_links("Ж https://status.example"));
        assert!(!is_gsm7_outside_links("tab\there"));
        assert!(is_gsm7_outside_links("Line one\nLine two"));
        assert!(is_gsm7_outside_links(""));
    }

    #[test]
    fn telephony_config_transliteration_and_segments() {
        // GSM-7 extended chars + UCS-2 fallback in count_sms_segments
        assert_eq!(count_sms_segments("hello ^€{}[]~|"), 1);
        assert!(count_sms_segments(&"€".repeat(90)) >= 2);
        assert!(count_sms_segments(&"Ж".repeat(80)) >= 2);

        // Full diacritic & symbol transliteration table coverage
        let diacritics = "ÁÂÃÀĀĂĄ çćĉċč ĆĈĊČ đď ĐĎ êëēĕėęě ÈÊËĒĔĖĘĚ íîïĩīĭįı ÌÍÎÏĨĪĬĮİ łĺļľ ŁĹĻĽ ńņňŋ ŃŅŇŊ óôõōŏő ÒÓÔÕŌŎŐ œ Œ ŕŗř ŔŖŘ śŝşšș ŚŜŞŠȘ ţťŧț ŢŤŦȚ úûũūŭůűų ÙÚÛŨŪŬŮŰŲ ýÿŷ ÝŸŶ źżž ŹŻŽ þ Þ \t\u{2018}\u{2026}\u{2044}×±≤≥≠≈";
        let normalized = write_sms_message(diacritics);
        assert!(normalized.contains("AAAAAAA"));
        assert!(normalized.contains("OE"));
        assert!(normalized.contains("TH"));
        assert!(normalized.contains("..."));
        assert!(normalized.contains("+/-"));

        // extract_rollup_view_link
        let mut vars = Map::new();
        vars.insert(
            "incidentViewLink".to_owned(),
            json!("https://app.test/inc/1"),
        );
        assert_eq!(
            extract_rollup_view_link(&vars).as_deref(),
            Some("https://app.test/inc/1")
        );

        // SMS segment trimming edge cases & empty message
        assert_eq!(count_sms_segments(""), 1);
        let short_with_footer = fit_notification_sms_for_sending(
            "Alert fired! Reply STOP to turn off SMS notifications in User Settings.",
        );
        assert!(!short_with_footer.is_empty());
        assert_eq!(
            fit_notification_sms_for_sending(
                "You can turn off SMS notifications in User Settings."
            ),
            "You can turn off SMS notifications in User Settings."
        );
    }

    #[tokio::test]
    async fn telephony_config_email_rollup_categories_and_fail_open(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'TC Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("tc-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'TC User', 'tc@example.test', $2, NOW(), NOW(), 1)"#,
        )
        .bind(user_id)
        .bind(format!("tcu-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        // How severe the record of each email is and how it stands is written down for the rollup.
        const ALERT: &str = "Send alert created notification when I am the owner of the alert";
        let now = Utc::now();
        for (ev, sev_key) in [
            (ALERT, "alertSeverity"),
            (
                "Send alert episode created notification when I am the owner of the alert episode",
                "episodeSeverity",
            ),
            (
                "Send incident episode created notification when I am the owner of the incident episode",
                "episodeSeverity",
            ),
            (
                "Send event created notification when I am the owner of the event",
                "other",
            ),
        ] {
            let mut vars = Map::new();
            vars.insert(sev_key.to_owned(), json!("Critical"));
            vars.insert(format!("{sev_key}Color"), json!("#ff0000"));
            vars.insert("currentStatus".to_owned(), json!("Triggered"));
            vars.insert("currentStatusColor".to_owned(), json!("#00ff00"));
            let env = EmailEnvelope {
                subject: format!("Subject {ev}"),
                is_subject_literal: true,
                template_type: None,
                vars,
                body: None,
                language: None,
            };
            let dec = record_or_defer_owner_email(
                &pool,
                project_id,
                user_id,
                "tc@example.test",
                ev,
                &env,
                now,
            )
            .await;
            assert_eq!(dec, EmailRollupDecision::SendNow);
        }
        type Written = (String, Option<String>, Option<String>, String, String);
        let written: Vec<Written> = sqlx::query_as(
            r#"SELECT "rollupCategory", "severity", "severityColor", "currentState", "currentStateColor"
               FROM "UserNotificationEmailRollupItem" WHERE "projectId" = $1
               ORDER BY "rollupCategory""#,
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await?;
        let line = |category: &str, severity: Option<(&str, &str)>| -> Written {
            let (severity, color) = severity.unzip();
            (
                category.to_owned(),
                severity.map(str::to_owned),
                color.map(str::to_owned),
                "Triggered".to_owned(),
                "#00ff00".to_owned(),
            )
        };
        let critical = Some(("Critical", "#ff0000"));
        assert_eq!(
            written,
            [
                line("alert-episodes", critical),
                line("alerts", critical),
                line("incident-episodes", critical),
                line("scheduled-maintenance", None),
            ]
        );

        // Closed pool exercises fail-open DB error branch cleanly
        pool.close().await;
        let closed_env = EmailEnvelope {
            subject: "Closed".to_owned(),
            is_subject_literal: true,
            template_type: None,
            vars: Map::new(),
            body: None,
            language: None,
        };
        assert_eq!(
            record_or_defer_owner_email(
                &pool,
                project_id,
                user_id,
                "tc@example.test",
                ALERT,
                &closed_env,
                now,
            )
            .await,
            EmailRollupDecision::SendNow
        );

        Ok(())
    }
}
