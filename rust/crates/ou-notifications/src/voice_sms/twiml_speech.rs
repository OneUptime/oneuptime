//! TwiML builder (`<= 4,000` chars), spoken voice catalog, speech fallback, and keypad tokens.

use super::*;
use ou_markdown::{
    fit_texts_to_budget, utf16_len, MAX_CALL_TWIML_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN,
};
use serde::{Deserialize, Serialize};

// ============================================================================
// 1. TwiML Builder (Fitted to 4,000 Characters) + Speech Fallback
// ============================================================================

/// One step in a voice call script rendered to TwiML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TwimlStep {
    /// Spoken message (`<Say>`).
    Say {
        /// Text to speak.
        message: String,
    },
    /// Spoken message with optional record number (`INC-42`) and/or verification code
    /// (`482913`) rendered with SSML `<say-as interpret-as="characters">` + `<break>`
    /// for SSML-capable voices and spaced-letter fallback otherwise (`CallSpeech.ts`).
    SaySpoken {
        /// Text to speak.
        message: String,
        /// Optional record number (e.g. `"INC-42"`, `"#42"`) whose prefix is spelled out.
        #[serde(default)]
        record_number: Option<String>,
        /// Optional verification code (e.g. `"482913"`) whose characters are paced out.
        #[serde(default)]
        code: Option<String>,
    },
    /// Silence pause (`<Pause length="N"/>`).
    Pause {
        /// Seconds to pause (`1..=60`).
        seconds: u32,
    },
    /// DTMF keypad gather (`<Gather input="dtmf" ...>`).
    Gather {
        /// Action callback URL invoked when digits are entered.
        action_url: String,
        /// Expected number of digits (`1`).
        num_digits: u32,
        /// Seconds to wait before timing out (`0` for the default `5`, at most `60`).
        timeout_seconds: u32,
        /// Prompt spoken inside `<Gather>`.
        intro_message: String,
        /// Optional fallback message spoken if no digits are pressed.
        no_input_message: Option<String>,
    },
    /// Forward call to phone number (`<Dial><Number>`).
    Dial {
        /// Target E.164 phone number.
        phone_number: String,
        /// Optional caller ID override.
        caller_id: Option<String>,
    },
    /// Terminate call (`<Hangup/>`).
    Hangup,
}

/// Resolved voice & language attributes for Twilio `<Say>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenVoice {
    /// Twilio / Polly voice identifier (e.g. `Polly.Joanna`, `Polly.Vicki`, `alice`).
    pub voice: String,
    /// BCP-47 speech language tag (e.g. `en-US`, `de-DE`).
    pub language: String,
    /// True when the requested language had no TTS voice and fell back to English.
    pub fell_back_to_english: bool,
}

/// Pause between spoken verification code characters (`CALL_CODE_PAUSE`).
pub const CALL_CODE_PAUSE: &str = "500ms";

/// Separator between verification code characters when no SSML is used (`CALL_CODE_CHARACTER_SEPARATOR`).
pub const CALL_CODE_CHARACTER_SEPARATOR: &str = "  ";

/// Spoken form of the product name (`ONEUPTIME_SPOKEN_NAME`).
pub const ONEUPTIME_SPOKEN_NAME: &str = "One Uptime";

/// Default English wording for a bare `#42` record number (`CALL_SPEECH_NUMBER_WORD`).
pub const CALL_SPEECH_NUMBER_WORD: &str = "number";

/// TTS voice provider (`CallVoiceProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallVoiceProvider {
    AmazonPolly,
    Google,
}

/// TTS voice gender (`CallVoiceGender`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallVoiceGender {
    Female,
    Male,
}

/// One voice in OneUptime's Twilio Neural voice catalog (`Common/Types/Call/CallVoice.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogCallVoice {
    /// Twilio `<Say voice="...">` identifier (e.g. `"Polly.Joanna-Neural"`).
    pub value: &'static str,
    /// Display name (e.g. `"Joanna"`).
    pub name: &'static str,
    /// Provider (`AmazonPolly` or `Google`).
    pub provider: CallVoiceProvider,
    /// `<Say language="...">` value (e.g. `"en-US"`, `"de-DE"`, `"cmn-CN"`).
    pub language: &'static str,
    /// OneUptime reader language code (`"en"`, `"de"`, `"zh-CN"`, etc.).
    pub reader_language: &'static str,
    /// Voice gender.
    pub gender: CallVoiceGender,
    /// Whether this voice interprets SSML `<say-as interpret-as="characters">` and `<break>`.
    pub reads_ssml: bool,
}

/// Admin-selectable English Neural voices (`CALL_VOICES` in `CallVoice.ts`).
pub const CALL_VOICES: &[CatalogCallVoice] = &[
    CatalogCallVoice {
        value: "Polly.Joanna-Neural",
        name: "Joanna",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Matthew-Neural",
        name: "Matthew",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Amy-Neural",
        name: "Amy",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-GB",
        reader_language: "en",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Brian-Neural",
        name: "Brian",
        provider: CallVoiceProvider::AmazonPolly,
        language: "en-GB",
        reader_language: "en",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.en-US-Neural2-F",
        name: "Neural2-F",
        provider: CallVoiceProvider::Google,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.en-US-Neural2-J",
        name: "Neural2-J",
        provider: CallVoiceProvider::Google,
        language: "en-US",
        reader_language: "en",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
];

/// Non-English Neural voices mapped by reader language (`CALL_LANGUAGE_VOICES` in `CallVoice.ts`).
pub const CALL_LANGUAGE_VOICES: &[CatalogCallVoice] = &[
    CatalogCallVoice {
        value: "Polly.Vicki-Neural",
        name: "Vicki",
        provider: CallVoiceProvider::AmazonPolly,
        language: "de-DE",
        reader_language: "de",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Daniel-Neural",
        name: "Daniel",
        provider: CallVoiceProvider::AmazonPolly,
        language: "de-DE",
        reader_language: "de",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Lea-Neural",
        name: "Léa",
        provider: CallVoiceProvider::AmazonPolly,
        language: "fr-FR",
        reader_language: "fr",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Remi-Neural",
        name: "Rémi",
        provider: CallVoiceProvider::AmazonPolly,
        language: "fr-FR",
        reader_language: "fr",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Lucia-Neural",
        name: "Lucia",
        provider: CallVoiceProvider::AmazonPolly,
        language: "es-ES",
        reader_language: "es",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Sergio-Neural",
        name: "Sergio",
        provider: CallVoiceProvider::AmazonPolly,
        language: "es-ES",
        reader_language: "es",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Bianca-Neural",
        name: "Bianca",
        provider: CallVoiceProvider::AmazonPolly,
        language: "it-IT",
        reader_language: "it",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Adriano-Neural",
        name: "Adriano",
        provider: CallVoiceProvider::AmazonPolly,
        language: "it-IT",
        reader_language: "it",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Camila-Neural",
        name: "Camila",
        provider: CallVoiceProvider::AmazonPolly,
        language: "pt-BR",
        reader_language: "pt",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Thiago-Neural",
        name: "Thiago",
        provider: CallVoiceProvider::AmazonPolly,
        language: "pt-BR",
        reader_language: "pt",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Laura-Neural",
        name: "Laura",
        provider: CallVoiceProvider::AmazonPolly,
        language: "nl-NL",
        reader_language: "nl",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.nl-NL-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "nl-NL",
        reader_language: "nl",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Sofie-Neural",
        name: "Sofie",
        provider: CallVoiceProvider::AmazonPolly,
        language: "da-DK",
        reader_language: "da",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.da-DK-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "da-DK",
        reader_language: "da",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Ida-Neural",
        name: "Ida",
        provider: CallVoiceProvider::AmazonPolly,
        language: "nb-NO",
        reader_language: "no",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.nb-NO-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "nb-NO",
        reader_language: "no",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Elin-Neural",
        name: "Elin",
        provider: CallVoiceProvider::AmazonPolly,
        language: "sv-SE",
        reader_language: "sv",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.sv-SE-Wavenet-G",
        name: "Wavenet-G",
        provider: CallVoiceProvider::Google,
        language: "sv-SE",
        reader_language: "sv",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ru-RU-Wavenet-A",
        name: "Wavenet-A",
        provider: CallVoiceProvider::Google,
        language: "ru-RU",
        reader_language: "ru",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ru-RU-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "ru-RU",
        reader_language: "ru",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Kazuha-Neural",
        name: "Kazuha",
        provider: CallVoiceProvider::AmazonPolly,
        language: "ja-JP",
        reader_language: "ja",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Takumi-Neural",
        name: "Takumi",
        provider: CallVoiceProvider::AmazonPolly,
        language: "ja-JP",
        reader_language: "ja",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Seoyeon-Neural",
        name: "Seoyeon",
        provider: CallVoiceProvider::AmazonPolly,
        language: "ko-KR",
        reader_language: "ko",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ko-KR-Neural2-C",
        name: "Neural2-C",
        provider: CallVoiceProvider::Google,
        language: "ko-KR",
        reader_language: "ko",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Zhiyu-Neural",
        name: "Zhiyu",
        provider: CallVoiceProvider::AmazonPolly,
        language: "cmn-CN",
        reader_language: "zh-CN",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.cmn-CN-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "cmn-CN",
        reader_language: "zh-CN",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.cmn-TW-Wavenet-A",
        name: "Wavenet-A",
        provider: CallVoiceProvider::Google,
        language: "cmn-TW",
        reader_language: "zh-TW",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.cmn-TW-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "cmn-TW",
        reader_language: "zh-TW",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Polly.Kajal-Neural",
        name: "Kajal",
        provider: CallVoiceProvider::AmazonPolly,
        language: "hi-IN",
        reader_language: "hi",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.hi-IN-Neural2-B",
        name: "Neural2-B",
        provider: CallVoiceProvider::Google,
        language: "hi-IN",
        reader_language: "hi",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ar-XA-Wavenet-A",
        name: "Wavenet-A",
        provider: CallVoiceProvider::Google,
        language: "ar-XA",
        reader_language: "ar",
        gender: CallVoiceGender::Female,
        reads_ssml: true,
    },
    CatalogCallVoice {
        value: "Google.ar-XA-Wavenet-B",
        name: "Wavenet-B",
        provider: CallVoiceProvider::Google,
        language: "ar-XA",
        reader_language: "ar",
        gender: CallVoiceGender::Male,
        reads_ssml: true,
    },
];

/// Looks up an admin-selectable English voice (`CALL_VOICES`).
pub fn get_call_voice(value: Option<&str>) -> Option<&'static CatalogCallVoice> {
    let name = value?.trim();
    CALL_VOICES.iter().find(|v| v.value == name)
}

/// Looks up any voice a call may speak with across `CALL_VOICES` and `CALL_LANGUAGE_VOICES`
/// (`CallVoice.getSpokenCallVoice`).
pub fn get_spoken_call_voice(value: Option<&str>) -> Option<&'static CatalogCallVoice> {
    let name = value?.trim();
    CALL_VOICES
        .iter()
        .chain(CALL_LANGUAGE_VOICES.iter())
        .find(|v| v.value == name)
}

/// Whether `voice` is an SSML-capable voice from OneUptime's catalog (`CallSpeech.isSsmlVoice`).
/// Returns `false` for `None` (account default voice) and unlisted voices.
pub fn is_ssml_voice(voice: Option<&str>) -> bool {
    get_spoken_call_voice(voice).is_some_and(|v| v.reads_ssml)
}

fn normalize_reader_language(raw: Option<&str>) -> String {
    let norm = raw
        .unwrap_or("en")
        .trim()
        .to_ascii_lowercase()
        .replace('_', "-");
    if norm.is_empty() || norm == "en" || norm.starts_with("en-") {
        return "en".to_owned();
    }
    if norm == "zh-cn" || norm == "zh-hans" || norm == "zh" {
        return "zh-CN".to_owned();
    }
    if norm == "zh-tw" || norm == "zh-hant" || norm == "zh-hk" {
        return "zh-TW".to_owned();
    }
    if norm == "nb" || norm == "nb-no" || norm == "nn" || norm == "no-no" {
        return "no".to_owned();
    }
    norm.split('-').next().unwrap_or("en").to_owned()
}

/// Resolves the best neural voice for `reader_language` matching the gender & provider
/// of `chosen` (`CallVoice.getCallVoiceForLanguage`), returning `None` when no voice
/// was chosen or the language has no catalog voice (e.g. Persian `"fa"`).
pub fn get_call_voice_for_language(
    chosen: Option<&CatalogCallVoice>,
    reader_language: Option<&str>,
) -> Option<&'static CatalogCallVoice> {
    let chosen = chosen?;
    let lang = normalize_reader_language(reader_language);
    if lang == "en" {
        return get_spoken_call_voice(Some(chosen.value));
    }
    let score = |v: &CatalogCallVoice| -> u8 {
        (if v.gender == chosen.gender { 2 } else { 0 })
            + (if v.provider == chosen.provider { 1 } else { 0 })
    };
    CALL_LANGUAGE_VOICES
        .iter()
        .filter(|v| v.reader_language == lang)
        .max_by_key(|v| score(v))
}

/// One piece of spoken call speech (`CallSpeech.SpeechPart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechPart {
    /// Text spoken as written.
    Text(String),
    /// Characters spelled one at a time; when `is_paced` is true, each character
    /// is separated by `<break time="500ms"/>` in SSML or double spaces in text.
    Characters { characters: String, is_paced: bool },
}

/// Options controlling how a call's TwiML speaks its words (`CallTwimlSpeech.CallSpeechOptions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSpeechOptions {
    /// Voice from OneUptime's catalog (`Polly.Joanna-Neural`, etc.); `None` or unlisted
    /// emits bare `<Say>` (Twilio account default voice).
    pub voice: Option<String>,
    /// Project record number prefixes (e.g. `["INC-", "ALT-", "#"]`) spelled wherever found.
    pub record_number_prefixes: Vec<String>,
    /// Whether SSML tags may be emitted when `voice` supports SSML (default `true`).
    pub is_ssml_allowed: bool,
    /// Optional template for bare `#42` numbers (default `"number {{number}}"`).
    pub say_number_template: Option<String>,
}

impl Default for CallSpeechOptions {
    fn default() -> Self {
        Self {
            voice: None,
            record_number_prefixes: Vec::new(),
            is_ssml_allowed: true,
            say_number_template: None,
        }
    }
}

/// Replaces standalone `"OneUptime"` with `"One Uptime"` inside TwiML-safe text
/// (`CallSpeech.toSpokenText`).
pub fn to_spoken_text(text: &str) -> String {
    let safe = to_twiml_text(text);
    const NEEDLE: &str = "OneUptime";
    let mut out = String::with_capacity(safe.len() + 8);
    let bytes = safe.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = safe[start..].find(NEEDLE) {
        let idx = start + rel;
        let end = idx + NEEDLE.len();
        let before_word =
            idx > 0 && (bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        let after_word =
            end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if !before_word && !after_word {
            out.push_str(&safe[start..idx]);
            out.push_str(ONEUPTIME_SPOKEN_NAME);
        } else {
            out.push_str(&safe[start..end]);
        }
        start = end;
    }
    out.push_str(&safe[start..]);
    out
}

/// Formats a verification code with double spaces for non-SSML voices (`CallSpeech.writeCodeForCall`).
pub fn write_code_for_call(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join(CALL_CODE_CHARACTER_SEPARATOR)
}

/// Breaks a record number (`INC-42`, `#42`, `P1-42`) into speech parts (`CallSpeech.getRecordNumberSpeech`).
pub fn get_record_number_speech(
    record_number: &str,
    say_number_template: Option<&str>,
) -> Vec<SpeechPart> {
    let value = record_number.trim();
    if value.is_empty() {
        return Vec::new();
    }
    let digit_start = value
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_digit())
        .last()
        .map(|(i, _)| i);
    let Some(digit_start) = digit_start else {
        return vec![SpeechPart::Text(value.to_owned())];
    };
    let prefix = &value[..digit_start];
    let digits = &value[digit_start..];
    let mut runs: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in prefix.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            runs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    if runs.is_empty() {
        let spoken = if prefix.contains('#') {
            match say_number_template {
                Some(tpl) => tpl.replace("{{number}}", digits),
                None => format!("{CALL_SPEECH_NUMBER_WORD} {digits}"),
            }
        } else {
            digits.to_owned()
        };
        return vec![SpeechPart::Text(spoken)];
    }
    let mut parts = Vec::new();
    for (idx, run) in runs.iter().enumerate() {
        if idx > 0 {
            parts.push(SpeechPart::Text(" ".to_owned()));
        }
        parts.push(SpeechPart::Characters {
            characters: run.to_uppercase(),
            is_paced: false,
        });
    }
    let ends_with_digit = runs
        .last()
        .and_then(|r| r.chars().last())
        .is_some_and(|c| c.is_numeric());
    parts.push(SpeechPart::Text(if ends_with_digit {
        format!(", {digits}")
    } else {
        format!(" {digits}")
    }));
    parts
}

enum SentencePiece {
    Text(String),
    RecordNumber(String),
    Code(String),
}

fn split_piece_on_literal(
    pieces: Vec<SentencePiece>,
    needle: &str,
    make_match: impl Fn(&str) -> SentencePiece,
) -> Vec<SentencePiece> {
    if needle.is_empty() {
        return pieces;
    }
    let mut out = Vec::new();
    for piece in pieces {
        match piece {
            SentencePiece::Text(text) => {
                for (idx, segment) in text.split(needle).enumerate() {
                    if idx > 0 {
                        out.push(make_match(needle));
                    }
                    out.push(SentencePiece::Text(segment.to_owned()));
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn split_piece_on_prefixed_numbers(
    pieces: Vec<SentencePiece>,
    prefixes: &[String],
) -> Vec<SentencePiece> {
    let mut usable: Vec<&str> = prefixes
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    usable.sort_by_key(|p| std::cmp::Reverse(p.len()));
    usable.dedup();
    if usable.is_empty() {
        return pieces;
    }

    let mut out = Vec::new();
    for piece in pieces {
        let SentencePiece::Text(text) = piece else {
            out.push(piece);
            continue;
        };
        let mut cursor = 0usize;
        let mut idx = 0usize;
        while idx < text.len() {
            let prev_is_alnum = text[..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            let mut matched_len = None;
            if !prev_is_alnum {
                for prefix in &usable {
                    if text[idx..].starts_with(prefix) {
                        let after_prefix = idx + prefix.len();
                        let digit_bytes: usize = text[after_prefix..]
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .map(char::len_utf8)
                            .sum();
                        if digit_bytes > 0 {
                            let end = after_prefix + digit_bytes;
                            let next_is_alnum = text[end..]
                                .chars()
                                .next()
                                .is_some_and(char::is_alphanumeric);
                            if !next_is_alnum {
                                matched_len = Some(end - idx);
                                break;
                            }
                        }
                    }
                }
            }
            if let Some(len) = matched_len {
                if idx > cursor {
                    out.push(SentencePiece::Text(text[cursor..idx].to_owned()));
                }
                out.push(SentencePiece::RecordNumber(text[idx..idx + len].to_owned()));
                idx += len;
                cursor = idx;
            } else if let Some(ch) = text[idx..].chars().next() {
                idx += ch.len_utf8();
            } else {
                break;
            }
        }
        if cursor < text.len() {
            out.push(SentencePiece::Text(text[cursor..].to_owned()));
        }
    }
    out
}

/// Splits a spoken sentence into plain-text and spelled-character parts (`CallSpeech.getSpeechParts`).
pub fn get_speech_parts(
    text: &str,
    record_number: Option<&str>,
    code: Option<&str>,
    record_number_prefixes: &[String],
    say_number_template: Option<&str>,
) -> Vec<SpeechPart> {
    let mut pieces = vec![SentencePiece::Text(text.to_owned())];
    if let Some(c) = code.map(str::trim).filter(|c| !c.is_empty()) {
        pieces = split_piece_on_literal(pieces, c, |s| SentencePiece::Code(s.to_owned()));
    }
    if let Some(rn) = record_number.map(str::trim).filter(|r| !r.is_empty()) {
        pieces = split_piece_on_literal(pieces, rn, |s| SentencePiece::RecordNumber(s.to_owned()));
    }
    if !record_number_prefixes.is_empty() {
        pieces = split_piece_on_prefixed_numbers(pieces, record_number_prefixes);
    }
    let mut parts = Vec::new();
    for piece in pieces {
        match piece {
            SentencePiece::Text(t) if !t.is_empty() => parts.push(SpeechPart::Text(t)),
            SentencePiece::Code(c) => {
                let compact: String = c.chars().filter(|ch| !ch.is_whitespace()).collect();
                if !compact.is_empty() {
                    parts.push(SpeechPart::Characters {
                        characters: compact,
                        is_paced: true,
                    });
                }
            }
            SentencePiece::RecordNumber(rn) => {
                parts.extend(get_record_number_speech(&rn, say_number_template));
            }
            _ => {}
        }
    }
    parts
}

/// Renders [`SpeechPart`]s as plain text for voices that do not support SSML
/// (`CallSpeech.renderSpeechAsText`): record prefixes become `"I N C 42"` and paced
/// verification codes become `"4  8  2  9  1  3"`.
pub fn render_speech_as_text(parts: &[SpeechPart]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            SpeechPart::Text(t) => out.push_str(t),
            SpeechPart::Characters {
                characters,
                is_paced: true,
            } => out.push_str(&write_code_for_call(characters)),
            SpeechPart::Characters {
                characters,
                is_paced: false,
            } => {
                let spaced: String = characters
                    .chars()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                out.push_str(&spaced);
            }
        }
    }
    out
}

/// Renders [`SpeechPart`]s as XML-escaped TwiML inner markup using SSML
/// `<say-as interpret-as="characters">` and `<break time="500ms"/>` (`CallTwimlSpeech.ts`).
pub fn render_speech_as_twiml_ssml(parts: &[SpeechPart]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            SpeechPart::Text(t) => out.push_str(&escape_twiml_text(t)),
            SpeechPart::Characters {
                characters,
                is_paced: true,
            } => {
                for (idx, ch) in characters.chars().enumerate() {
                    if idx > 0 {
                        out.push_str(&format!(r#"<break time="{CALL_CODE_PAUSE}"/>"#));
                    }
                    out.push_str(r#"<say-as interpret-as="characters">"#);
                    let mut buf = [0u8; 4];
                    out.push_str(&escape_twiml_text(ch.encode_utf8(&mut buf)));
                    out.push_str("</say-as>");
                }
            }
            SpeechPart::Characters {
                characters,
                is_paced: false,
            } => {
                out.push_str(r#"<say-as interpret-as="characters">"#);
                out.push_str(&escape_twiml_text(characters));
                out.push_str("</say-as>");
            }
        }
    }
    out
}

/// Resolves a reader language + optional preferred voice with automatic English fallback.
pub fn resolve_spoken_voice(language: &str, preferred_voice: Option<&str>) -> SpokenVoice {
    let norm = language.trim().to_ascii_lowercase();
    let (default_voice, bcp47, fallback) = match norm.as_str() {
        "" | "en" | "en-us" => ("Polly.Joanna", "en-US", false),
        "en-gb" => ("Polly.Amy", "en-GB", false),
        "de" | "de-de" => ("Polly.Vicki", "de-DE", false),
        "fr" | "fr-fr" => ("Polly.Lea", "fr-FR", false),
        "es" | "es-es" => ("Polly.Lucia", "es-ES", false),
        "pt" | "pt-br" => ("Polly.Camila", "pt-BR", false),
        "ja" | "ja-jp" => ("Polly.Mizuki", "ja-JP", false),
        "zh" | "zh-cn" => ("Polly.Zhiyu", "cmn-CN", false),
        // Unsupported language (e.g. Persian "fa") falls back cleanly to English.
        _ => ("Polly.Joanna", "en-US", true),
    };
    let voice = preferred_voice
        .map(str::trim)
        .filter(|v| !v.is_empty() && !fallback)
        .unwrap_or(default_voice)
        .to_owned();
    SpokenVoice {
        voice,
        language: bcp47.to_owned(),
        fell_back_to_english: fallback,
    }
}

/// `c` if XML 1.0 can carry it and a voice can be given it, else a space (Node
/// `Common/Utils/Call/CallSpeech.ts` `isSpeakable`): tab, line feed, carriage return
/// and everything from space up, but DEL, the C1 controls, U+FFFE and U+FFFF.
fn speakable(c: char) -> char {
    match c {
        '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}'..='\u{9f}' => ' ',
        '\u{fffe}' | '\u{ffff}' => ' ',
        c => c,
    }
}

/// Where the terminal colour or cursor code starting at `start` ends — `ESC [`, its
/// parameters, its intermediates, its final character — if one starts there (Node
/// `CallSpeech.ts` `TERMINAL_CODE`).
fn terminal_code_end(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start..start + 2)? != ['\u{1b}', '['] {
        return None;
    }
    let mut end = start + 2;
    while chars
        .get(end)
        .is_some_and(|c| matches!(c, '\u{30}'..='\u{3f}'))
    {
        end += 1;
    }
    while chars
        .get(end)
        .is_some_and(|c| matches!(c, '\u{20}'..='\u{2f}'))
    {
        end += 1;
    }
    chars
        .get(end)
        .filter(|c| matches!(c, '\u{40}'..='\u{7e}'))
        .map(|_| end + 1)
}

/// `text` in characters TwiML can carry (Node `CallSpeech.ts` `toTwimlText`): a
/// terminal colour code goes whole, and every other character XML has no place for
/// becomes a space. A title copied from a log line would otherwise make the TwiML
/// unreadable to Twilio, and the call would not be made.
pub(super) fn to_twiml_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if let Some(end) = terminal_code_end(&chars, index) {
            index = end;
            continue;
        }
        out.push(speakable(chars[index]));
        index += 1;
    }
    out
}

/// A text node as Twilio's TwiML builder (xmlbuilder) writes it: `&`, `<`, `>` and
/// carriage returns escaped, quotes as they are.
pub(super) fn escape_twiml_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match speakable(c) {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// An attribute value as xmlbuilder writes it: `&`, `<`, `"`, tab, line feed and
/// carriage return escaped.
pub(super) fn escape_twiml_attribute(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match speakable(c) {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// How long a text is once Twilio's builder has escaped it, as Node measures it
/// (`CallService.ts` `getTwimlTextLength`): `&` five characters, `<` and `>` four.
fn twiml_text_length(text: &str) -> usize {
    let escapes: usize = text
        .chars()
        .map(|c| match c {
            '&' => 4,
            '<' | '>' => 3,
            _ => 0,
        })
        .sum();
    utf16_len(text) + escapes
}

/// The seconds a prompt listens for a key: its step's, at most a minute, or 5 when
/// it names none (Node `CallService.ts`: `timeoutInSeconds || 5`).
pub(super) fn prompt_timeout_seconds(timeout_seconds: u32) -> u32 {
    match timeout_seconds {
        0 => CALL_DEFAULT_PROMPT_TIMEOUT_SECONDS,
        seconds => seconds.min(MAX_PROMPT_TIMEOUT_SECONDS),
    }
}

/// Renders `steps` to TwiML with each spoken text as `say` returns it. `say` is handed
/// every text that has words, in characters TwiML carries and in document order; a
/// text without words is no `<Say>` at all (Node `CallTwimlSpeech.ts` `sayInto`).
fn render_twiml(
    steps: &[TwimlStep],
    voice: &SpokenVoice,
    say: &mut dyn FnMut(String) -> String,
) -> String {
    let say_open = format!(
        r#"<Say voice="{}" language="{}">"#,
        escape_twiml_attribute(&voice.voice),
        escape_twiml_attribute(&voice.language)
    );
    let ssml_capable = is_ssml_voice(Some(&voice.voice));
    let mut say_into =
        |out: &mut String, text: &str, record_number: Option<&str>, code: Option<&str>| {
            let text = to_twiml_text(text);
            if !text.trim().is_empty() {
                let spoken = say(text);
                out.push_str(&say_open);
                if record_number.is_some() || code.is_some() {
                    let parts = get_speech_parts(&spoken, record_number, code, &[], None);
                    if ssml_capable {
                        out.push_str(&render_speech_as_twiml_ssml(&parts));
                    } else {
                        out.push_str(&escape_twiml_text(&render_speech_as_text(&parts)));
                    }
                } else {
                    out.push_str(&escape_twiml_text(&spoken));
                }
                out.push_str("</Say>");
            }
        };
    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#);

    for step in steps {
        match step {
            TwimlStep::Say { message } => say_into(&mut out, message, None, None),
            TwimlStep::SaySpoken {
                message,
                record_number,
                code,
            } => say_into(
                &mut out,
                &to_spoken_text(message),
                record_number.as_deref(),
                code.as_deref(),
            ),
            TwimlStep::Pause { seconds } => {
                let secs = (*seconds).clamp(1, 60);
                out.push_str(&format!(r#"<Pause length="{secs}"/>"#));
            }
            TwimlStep::Gather {
                action_url,
                num_digits,
                timeout_seconds,
                intro_message,
                no_input_message,
            } => {
                out.push_str(&format!(
                    r#"<Gather input="dtmf" numDigits="{}" timeout="{}" action="{}" method="POST" finishOnKey="{CALL_KEYPAD_FINISH_ON_KEY}">"#,
                    (*num_digits).max(1),
                    prompt_timeout_seconds(*timeout_seconds),
                    escape_twiml_attribute(action_url)
                ));
                say_into(&mut out, intro_message, None, None);
                out.push_str("</Gather>");
                say_into(
                    &mut out,
                    no_input_message.as_deref().unwrap_or_default(),
                    None,
                    None,
                );
            }
            TwimlStep::Dial {
                phone_number,
                caller_id,
            } => {
                out.push_str("<Dial");
                if let Some(cid) = caller_id.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(r#" callerId="{}""#, escape_twiml_attribute(cid)));
                }
                out.push_str(&format!(
                    "><Number>{}</Number></Dial>",
                    escape_twiml_text(phone_number)
                ));
            }
            TwimlStep::Hangup => out.push_str("<Hangup/>"),
        }
    }

    out.push_str("</Response>");
    out
}

fn render_twiml_with_speech(
    steps: &[TwimlStep],
    speech: &CallSpeechOptions,
    say: &mut dyn FnMut(String) -> String,
) -> String {
    let catalog_voice = get_spoken_call_voice(speech.voice.as_deref());
    let say_open = match catalog_voice {
        Some(v) => format!(
            r#"<Say voice="{}" language="{}">"#,
            escape_twiml_attribute(v.value),
            escape_twiml_attribute(v.language)
        ),
        None => "<Say>".to_owned(),
    };
    let use_ssml = speech.is_ssml_allowed && is_ssml_voice(speech.voice.as_deref());
    let mut say_into =
        |out: &mut String, text: &str, record_number: Option<&str>, code: Option<&str>| {
            let safe = to_spoken_text(text);
            if !safe.trim().is_empty() {
                let spoken = say(safe);
                let parts = get_speech_parts(
                    &spoken,
                    record_number,
                    code,
                    &speech.record_number_prefixes,
                    speech.say_number_template.as_deref(),
                );
                out.push_str(&say_open);
                if use_ssml {
                    out.push_str(&render_speech_as_twiml_ssml(&parts));
                } else {
                    out.push_str(&escape_twiml_text(&render_speech_as_text(&parts)));
                }
                out.push_str("</Say>");
            }
        };

    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#);
    for step in steps {
        match step {
            TwimlStep::Say { message } => say_into(&mut out, message, None, None),
            TwimlStep::SaySpoken {
                message,
                record_number,
                code,
            } => say_into(&mut out, message, record_number.as_deref(), code.as_deref()),
            TwimlStep::Pause { seconds } => {
                let secs = (*seconds).clamp(1, 60);
                out.push_str(&format!(r#"<Pause length="{secs}"/>"#));
            }
            TwimlStep::Gather {
                action_url,
                num_digits,
                timeout_seconds,
                intro_message,
                no_input_message,
            } => {
                out.push_str(&format!(
                    r#"<Gather input="dtmf" numDigits="{}" timeout="{}" action="{}" method="POST" finishOnKey="{CALL_KEYPAD_FINISH_ON_KEY}">"#,
                    (*num_digits).max(1),
                    prompt_timeout_seconds(*timeout_seconds),
                    escape_twiml_attribute(action_url)
                ));
                say_into(&mut out, intro_message, None, None);
                out.push_str("</Gather>");
                say_into(
                    &mut out,
                    no_input_message.as_deref().unwrap_or_default(),
                    None,
                    None,
                );
            }
            TwimlStep::Dial {
                phone_number,
                caller_id,
            } => {
                out.push_str("<Dial");
                if let Some(cid) = caller_id.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(r#" callerId="{}""#, escape_twiml_attribute(cid)));
                }
                out.push_str(&format!(
                    "><Number>{}</Number></Dial>",
                    escape_twiml_text(phone_number)
                ));
            }
            TwimlStep::Hangup => out.push_str("<Hangup/>"),
        }
    }
    out.push_str("</Response>");
    out
}

/// Builds TwiML using Node's `CallTwimlSpeech` rules:
/// - `<Say voice="..." language="...">` only when `speech.voice` is in OneUptime's
///   `CALL_VOICES`/`CALL_LANGUAGE_VOICES` catalog, else bare `<Say>` (account default);
/// - SSML `<say-as interpret-as="characters">` + `<break time="500ms"/>` for record
///   numbers and verification codes when `speech.is_ssml_allowed && is_ssml_voice`,
///   falling back to spaced letters otherwise;
/// - `"OneUptime"` spoken as `"One Uptime"`, fitted strictly within 4,000 UTF-16 chars.
pub fn build_twiml_for_call_with_speech(steps: &[TwimlStep], speech: &CallSpeechOptions) -> String {
    let mut spoken: Vec<String> = Vec::new();
    let twiml = render_twiml_with_speech(steps, speech, &mut |text| {
        spoken.push(text.clone());
        text
    });
    if utf16_len(&twiml) <= MAX_CALL_TWIML_LENGTH {
        return twiml;
    }
    let overhead = utf16_len(&render_twiml_with_speech(steps, speech, &mut |_| {
        "x".to_owned()
    }))
    .saturating_sub(spoken.len());
    let mut budget = MAX_CALL_TWIML_LENGTH.checked_sub(overhead);
    let mut fitted_twiml = twiml;

    for _ in 0..MAX_TWIML_FIT_ATTEMPTS {
        let Some(text_budget) = budget.filter(|b| *b > 0) else {
            break;
        };
        let mut fitted = fit_texts_to_budget(
            &spoken,
            text_budget,
            |text, _| twiml_text_length(text),
            |_| TRUNCATED_TEXT_NOTE_PLAIN,
        )
        .into_iter();
        fitted_twiml =
            render_twiml_with_speech(steps, speech, &mut |_| fitted.next().unwrap_or_default());
        let length = utf16_len(&fitted_twiml);
        if length <= MAX_CALL_TWIML_LENGTH {
            return fitted_twiml;
        }
        budget = text_budget.checked_sub(length - MAX_CALL_TWIML_LENGTH);
    }
    fitted_twiml
}

/// Builds the ordered multi-attempt speech fallback chain matching Node's
/// `CallService.getSpokenCalls` + `getSpeechAttempts` (`#14108`):
///
/// 1. When `language` is non-English and has a matching voice in [`CALL_LANGUAGE_VOICES`],
///    tries that localized voice with SSML (if supported), then without SSML.
/// 2. Tries the chosen English catalog voice (if any) with SSML (if supported), then
///    without SSML.
/// 3. Always ends with the Twilio account default voice (`voice: None`, `is_ssml_allowed: false`)
///    so a voice or SSML issue never prevents an on-call page from being placed.
pub fn build_speech_attempts(
    language: &str,
    preferred_voice: Option<&str>,
    record_number_prefixes: &[String],
) -> Vec<CallSpeechOptions> {
    let mut attempts: Vec<CallSpeechOptions> = Vec::new();
    let mut push_unique = |voice: Option<&str>, is_ssml_allowed: bool| {
        let voice_opt = voice.map(str::to_owned);
        let duplicate = attempts
            .iter()
            .any(|a| a.voice == voice_opt && a.is_ssml_allowed == is_ssml_allowed);
        if !duplicate {
            attempts.push(CallSpeechOptions {
                voice: voice_opt,
                record_number_prefixes: record_number_prefixes.to_vec(),
                is_ssml_allowed,
                say_number_template: None,
            });
        }
    };

    let chosen = get_spoken_call_voice(preferred_voice);
    let norm_lang = normalize_reader_language(Some(language));

    if norm_lang != "en" {
        if let Some(localized) = get_call_voice_for_language(chosen, Some(language)) {
            if localized.reads_ssml {
                push_unique(Some(localized.value), true);
            }
            push_unique(Some(localized.value), false);
        }
    }

    if let Some(en_voice) = chosen {
        if en_voice.reads_ssml {
            push_unique(Some(en_voice.value), true);
        }
        push_unique(Some(en_voice.value), false);
    }

    // Final guaranteed fallback: bare `<Say>` (Twilio account default English voice, no SSML).
    push_unique(None, false);
    attempts
}

/// Builds TwiML from the first speech attempt in [`build_speech_attempts`] that fits
/// cleanly within [`MAX_CALL_TWIML_LENGTH`], falling back to the final bare `<Say>`
/// attempt if every earlier attempt's markup exceeds the limit (`CallService.buildFirstSpokenTwiml`).
pub fn build_first_spoken_twiml(
    steps: &[TwimlStep],
    language: &str,
    preferred_voice: Option<&str>,
    record_number_prefixes: &[String],
) -> (String, CallSpeechOptions) {
    let attempts = build_speech_attempts(language, preferred_voice, record_number_prefixes);
    let mut last_result: Option<(String, CallSpeechOptions)> = None;
    for attempt in attempts {
        let twiml = build_twiml_for_call_with_speech(steps, &attempt);
        if utf16_len(&twiml) <= MAX_CALL_TWIML_LENGTH {
            return (twiml, attempt);
        }
        last_result = Some((twiml, attempt));
    }
    last_result.unwrap_or_else(|| {
        let fallback = CallSpeechOptions {
            voice: None,
            record_number_prefixes: record_number_prefixes.to_vec(),
            is_ssml_allowed: false,
            say_number_template: None,
        };
        let twiml = build_twiml_for_call_with_speech(steps, &fallback);
        (twiml, fallback)
    })
}

/// Returns `true` when Twilio rejected a call specifically due to TwiML, SSML, or voice
/// incompatibility (never for invalid recipient phone numbers, auth failures, or transport errors).
pub fn is_twilio_twiml_or_voice_error(err: &TelephonyError) -> bool {
    let TelephonyError::Provider {
        status_code,
        message,
        ..
    } = err
    else {
        return false;
    };
    if *status_code != 400 {
        return false;
    }
    let lower = message.to_ascii_lowercase();
    // Explicit Twilio TwiML / Say / voice error codes:
    // 12100 Document parse failure, 12200 Schema validation warning,
    // 13520 Say invalid text/SSML/voice, 21626 Invalid TwiML parameter.
    if lower.contains("12100")
        || lower.contains("12200")
        || lower.contains("13520")
        || lower.contains("21626")
    {
        return true;
    }
    lower.contains("twiml")
        || lower.contains("ssml")
        || lower.contains("unsupported voice")
        || lower.contains("invalid voice")
        || lower.contains("say-as")
        || lower.contains("<say")
}

/// Builds a complete TwiML XML document fitted within `MAX_CALL_TWIML_LENGTH`
/// (`4,000` characters, which Twilio refuses to exceed) as Node's
/// `CallService.generateFittedTwiml` does: when the TwiML is over, its spoken texts
/// are cut to about the same length with water-level shrinking, each ending with
/// [`TRUNCATED_TEXT_NOTE_PLAIN`], measured as Twilio's builder escapes them; the TwiML
/// is built again and its texts cut shorter by what it is still over, at most 4 times.
/// TwiML whose markup alone is over the limit is returned as it is.
pub fn build_twiml_for_call(
    steps: &[TwimlStep],
    language: &str,
    preferred_voice: Option<&str>,
) -> String {
    let voice = resolve_spoken_voice(language, preferred_voice);
    let mut spoken: Vec<String> = Vec::new();
    let twiml = render_twiml(steps, &voice, &mut |text| {
        spoken.push(text.clone());
        text
    });
    if utf16_len(&twiml) <= MAX_CALL_TWIML_LENGTH {
        return twiml;
    }

    // What the TwiML takes besides its texts: each text one character.
    let overhead = utf16_len(&render_twiml(steps, &voice, &mut |_| "x".to_owned())) - spoken.len();
    let mut budget = MAX_CALL_TWIML_LENGTH.checked_sub(overhead);
    let mut fitted_twiml = twiml;

    for _ in 0..MAX_TWIML_FIT_ATTEMPTS {
        // No cut of the texts fits markup that alone is over the limit.
        let Some(text_budget) = budget.filter(|b| *b > 0) else {
            break;
        };
        let mut fitted = fit_texts_to_budget(
            &spoken,
            text_budget,
            |text, _| twiml_text_length(text),
            |_| TRUNCATED_TEXT_NOTE_PLAIN,
        )
        .into_iter();
        fitted_twiml = render_twiml(steps, &voice, &mut |_| fitted.next().unwrap_or_default());
        let length = utf16_len(&fitted_twiml);
        if length <= MAX_CALL_TWIML_LENGTH {
            return fitted_twiml;
        }
        budget = text_budget.checked_sub(length - MAX_CALL_TWIML_LENGTH);
    }

    fitted_twiml
}

#[cfg(test)]
mod twiml_speech_unit_tests {
    use super::*;

    #[test]
    fn speech_voices_options_dial_pause_templates_and_twiml_budget_fitting() {
        // zh-CN, zh-TW, no, en language voice resolution
        let en_voice = get_call_voice(Some("Polly.Joanna-Neural"));
        assert!(en_voice.is_some());
        assert_eq!(
            get_call_voice_for_language(en_voice, Some("zh-Hans")).map(|v| v.reader_language),
            Some("zh-CN")
        );
        assert_eq!(
            get_call_voice_for_language(en_voice, Some("zh-TW")).map(|v| v.reader_language),
            Some("zh-TW")
        );
        assert_eq!(
            get_call_voice_for_language(en_voice, Some("nb")).map(|v| v.reader_language),
            Some("no")
        );
        assert!(get_call_voice_for_language(en_voice, Some("en")).is_some());
        let with_pref = resolve_spoken_voice("en", Some("Polly.Matthew"));
        assert!(!with_pref.voice.is_empty());

        let def_opts = CallSpeechOptions::default();
        assert!(def_opts.is_ssml_allowed);
        assert!(def_opts.voice.is_none());

        // get_record_number_speech with {{number}} template + empty/no-prefix cases
        let parts = get_record_number_speech("INC-1234", Some("number {{number}}"));
        assert!(!parts.is_empty());
        assert!(get_record_number_speech("", None).is_empty());
        assert_eq!(get_record_number_speech("INC-42", None).len(), 2);

        let speech = CallSpeechOptions {
            voice: Some("Polly.Joanna".to_owned()),
            record_number_prefixes: vec!["INC".to_owned()],
            is_ssml_allowed: false,
            say_number_template: Some("number {{number}}".to_owned()),
        };

        // TwimlStep::Say, Pause (clamped), Dial (with & without caller_id)
        let steps = vec![
            TwimlStep::Say {
                message: "Hello INC-42".to_owned(),
            },
            TwimlStep::Pause { seconds: 99 },
            TwimlStep::Dial {
                phone_number: "+15551234567".to_owned(),
                caller_id: Some("+15550000001".to_owned()),
            },
            TwimlStep::Dial {
                phone_number: "+15559876543".to_owned(),
                caller_id: None,
            },
        ];
        let xml = build_twiml_for_call(&steps, "en", None);
        assert!(xml.contains("Hello INC-42</Say>"));
        assert!(xml.contains(r#"<Pause length="60"/>"#));
        assert!(
            xml.contains(r#"<Dial callerId="+15550000001"><Number>+15551234567</Number></Dial>"#)
        );
        assert!(xml.contains("<Dial><Number>+15559876543</Number></Dial>"));
        let xml_speech_steps = build_twiml_for_call_with_speech(&steps, &def_opts);
        assert!(xml_speech_steps.contains("<Say>Hello INC-42</Say>"));

        // Exercise MAX_CALL_TWIML_LENGTH fitting loop in BOTH build_twiml_for_call_with_speech
        // and build_twiml_for_call!
        let huge = "Outage alert on checkout service. ".repeat(300);
        let long_steps = vec![
            TwimlStep::SaySpoken {
                message: huge.clone(),
                record_number: Some("INC-1234".to_owned()),
                code: None,
            },
            TwimlStep::SaySpoken {
                message: huge,
                record_number: None,
                code: Some("482913".to_owned()),
            },
        ];
        let fitted_speech = build_twiml_for_call_with_speech(&long_steps, &speech);
        assert!(utf16_len(&fitted_speech) <= MAX_CALL_TWIML_LENGTH);
        let fitted_plain = build_twiml_for_call(&long_steps, "en", None);
        assert!(utf16_len(&fitted_plain) <= MAX_CALL_TWIML_LENGTH);

        // Exercise build_first_spoken_twiml fallback (both fitting and oversized non-trimmable Dial list)
        let (twiml_fb, _opts_fb) =
            build_first_spoken_twiml(&long_steps, "en", None, &["INC".to_owned()]);
        assert!(!twiml_fb.is_empty());
        let oversized_dials: Vec<TwimlStep> = (0..80)
            .map(|_| TwimlStep::Dial {
                phone_number: "+15551234567".to_owned(),
                caller_id: Some("+15559999999".to_owned()),
            })
            .collect();
        let (over_twiml, over_opts) =
            build_first_spoken_twiml(&oversized_dials, "fr", Some("Polly.Lea-Neural"), &[]);
        assert!(utf16_len(&over_twiml) > MAX_CALL_TWIML_LENGTH);
        assert!(over_opts.voice.is_none());
    }
}
