//! What a script asks its host for, call by call. `engine/prelude/` of `ou-js-engine` has the other
//! side of each.

use super::formats::Formats;
use super::waiting::Waiting;
use super::{addresses, hashes};
use crate::crypto_host::random_uuid;
use crate::error::SandboxError;
use crate::host::{HostRuntime, MAX_LOG_MESSAGE_CHARACTERS};
use ou_config::js_json;
use ou_js_engine::{Answer, Failure, Host, Refusal, RefusalKind, Stop};
use ou_js_values::date;
use ou_js_values::utf16::utf16_to_byte_floor;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

/// Texts up to here are answered without a look at the memory that is left.
const SMALL_BYTES: usize = 64 * 1024;
/// All that the engine can address. It says that there is no room when a script asks for more.
const ENGINE_BYTES: usize = u32::MAX as usize;
/// What `oneuptime.getTotpCode` fails with outside a monitor's script.
const NO_TOTP_CODES_MESSAGE: &str = "oneuptime.getTotpCode works only in a monitor's script, where the monitor's one-time code (TOTP) secrets are.";
/// How many times as long as what it was given an answer is at most, with what is held on the way.
const COPIES: usize = 4;

impl From<SandboxError> for Failure {
    /// What a script can catch is an error for it, and any other ends its run.
    fn from(error: SandboxError) -> Self {
        match error {
            SandboxError::RuntimeError(words) | SandboxError::HttpError(words) => {
                refusal(&words).into()
            }
            error => Self::Stopped(Box::new(error)),
        }
    }
}

/// The error for a script whose words may begin with its class.
pub(super) fn refusal(words: &str) -> Refusal {
    let kinds = [
        ("TypeError: ", RefusalKind::Type),
        ("RangeError: ", RefusalKind::Range),
        ("SyntaxError: ", RefusalKind::Syntax),
    ];
    for (name, kind) in kinds {
        if let Some(message) = words.strip_prefix(name) {
            return Refusal::of(kind, message);
        }
    }
    Refusal::new(words)
}

/// What a call of the prelude hands over.
#[derive(Debug, Clone, Copy)]
pub(super) struct Given<'a>(&'a [&'a [u8]]);

impl<'a> Given<'a> {
    pub(super) fn bytes(self, at: usize) -> &'a [u8] {
        self.0.get(at).copied().unwrap_or_default()
    }

    pub(super) fn text(self, at: usize) -> Cow<'a, str> {
        text_of(self.bytes(at))
    }

    /// The texts from one place on.
    pub(super) fn texts_from(self, at: usize) -> impl Iterator<Item = Cow<'a, str>> {
        self.0.iter().skip(at).map(|part| text_of(part))
    }

    fn number(self, at: usize) -> f64 {
        self.text(at).parse().unwrap_or(f64::NAN)
    }

    /// The number by which a call that takes time is settled.
    pub(super) fn id(self) -> i32 {
        self.text(0).parse().unwrap_or_default()
    }
}

/// A text of the script. Half of a character that takes two, which UTF-8 cannot hold, becomes
/// U+FFFD.
fn text_of(bytes: &[u8]) -> Cow<'_, str> {
    let mut rest = bytes;
    let mut text = String::new();
    loop {
        match std::str::from_utf8(rest) {
            Ok(valid) if text.is_empty() => return Cow::Borrowed(valid),
            Ok(valid) => {
                text.push_str(valid);
                return Cow::Owned(text);
            }
            Err(error) => {
                let (valid, invalid) = rest.split_at(error.valid_up_to());
                text.push_str(std::str::from_utf8(valid).unwrap_or_default());
                text.push('\u{fffd}');
                let length = match invalid {
                    [0xed, 0xa0..=0xbf, 0x80..=0xbf, ..] => 3,
                    _ => error.error_len().unwrap_or(invalid.len()),
                };
                rest = invalid.get(length..).unwrap_or_default();
            }
        }
    }
}

/// The host of one script.
#[derive(Debug)]
pub(super) struct Doors {
    host: Arc<HostRuntime>,
    waiting: Arc<Mutex<Waiting>>,
    formats: Formats,
}

/// Maximum JSON byte length accepted for metric attributes before deserializing.
const MAX_METRIC_ATTRIBUTE_BYTES: usize = 64 * 1024;

impl Doors {
    pub(super) fn new(host: Arc<HostRuntime>, waiting: Arc<Mutex<Waiting>>) -> Self {
        Self {
            host,
            waiting,
            formats: Formats::default(),
        }
    }

    fn metric(&self, given: Given<'_>) {
        let raw_attrs = given.bytes(2);
        let attributes = if raw_attrs.len() <= MAX_METRIC_ATTRIBUTE_BYTES {
            match js_json::from_str(&given.text(2)) {
                Ok(Value::Object(attributes)) => Some(attributes),
                _ => None,
            }
        } else {
            None
        };
        self.host
            .record_metric(&given.text(0), given.number(1), attributes);
    }

    fn one_time_code(&self, name: &str) -> Result<String, SandboxError> {
        let provider = self
            .host
            .totp_provider
            .as_ref()
            .ok_or_else(|| SandboxError::RuntimeError(NO_TOTP_CODES_MESSAGE.to_string()))?;
        let code = provider.get_code(name)?;
        Ok(json!({ "code": code }).to_string())
    }
}

impl Host for Doors {
    fn call(&mut self, name: &str, parts: &[&[u8]]) -> Result<Answer, Failure> {
        let size: usize = parts.iter().map(|part| part.len()).sum();
        // A hash is made of the data where it is.
        if size > SMALL_BYTES && !matches!(name, "hash" | "hmac") {
            self.host.memory.ensure_room(size.saturating_mul(COPIES))?;
        }
        let given = Given(parts);
        let text = |text: String| Ok(Answer::from(text));
        match name {
            "log" => {
                let mut message = given.text(0).into_owned();
                message.truncate(utf16_to_byte_floor(&message, MAX_LOG_MESSAGE_CHARACTERS));
                self.host.record_log(message);
                Ok(Answer::nothing())
            }
            "metric" => {
                self.metric(given);
                Ok(Answer::nothing())
            }
            "code" => text(self.one_time_code(&given.text(0))?),
            "sleep" => {
                let delay = given.number(1).max(0.0) as u64;
                let delay = Duration::from_millis(delay.min(self.host.timeout_ms));
                self.waiting.lock().sleep(given.id(), delay)?;
                Ok(Answer::nothing())
            }
            "wake" => {
                self.waiting.lock().wake(given.id());
                Ok(Answer::nothing())
            }
            "request" => {
                self.waiting.lock().send(given)?;
                Ok(Answer::nothing())
            }
            "body" => Ok(self.waiting.lock().body(given.id())?),
            "date" => Ok(Answer::Number(date::parse(&given.text(0)))),
            "hash size" => Ok(hashes::check_size(&given.text(0), given.number(1))?),
            "hash name" => {
                hashes::algorithm(&given.text(0), &given.text(1))?;
                Ok(Answer::nothing())
            }
            "hash" => Ok(hashes::digest(given, None)?),
            "hmac" => Ok(hashes::digest(given, Some(given.bytes(3)))?),
            "random bytes" => text(hashes::random_hex(given.number(0))?),
            "random uuid" => text(random_uuid()),
            "random number" => {
                let number = hashes::random_number(given.number(0), given.number(1))?;
                Ok(Answer::Number(number))
            }
            "utf-8" => text(given.text(0).into_owned()),
            "encoding" => text(hashes::encoding(&given.text(0))?.name().to_lowercase()),
            "decode" => {
                let flags = given.text(1);
                let (is_strict, keeps_mark) = (flags.contains('f'), flags.contains('b'));
                text(hashes::decoded(
                    &given.text(0),
                    given.bytes(2),
                    is_strict,
                    keeps_mark,
                )?)
            }
            "url" => text(addresses::parsed(&given.text(0), &given.text(1))?),
            "url part" => text(addresses::changed(
                &given.text(0),
                &given.text(1),
                &given.text(2),
            )?),
            "query" => text(addresses::pairs_of(given.bytes(0), &self.host.memory)?),
            "query of" => text(addresses::query_of(&given.text(0))),
            "no room" => {
                self.host.memory.ensure_room(ENGINE_BYTES)?;
                Ok(Answer::nothing())
            }
            _ => self
                .formats
                .answer(name, given, &self.host.memory)
                .unwrap_or_else(|| Err(Refusal::new(format!("There is no {name}.")).into())),
        }
    }

    fn grow(&mut self, bytes: usize) -> Result<(), Stop> {
        Ok(self.host.memory.allocate(bytes)?)
    }

    fn tick(&mut self) -> Result<(), Stop> {
        self.host.check_budget(0)?;
        self.waiting.lock().go_on();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_characters_become_one_mark_each() {
        assert_eq!(text_of("äöü".as_bytes()), "äöü");
        assert_eq!(text_of(b"a\xed\xa0\x80b\xed\xb0\x80"), "a\u{fffd}b\u{fffd}");
        assert_eq!(text_of(b"\xffa\xc3"), "\u{fffd}a\u{fffd}");
        assert_eq!(text_of(b""), "");
    }

    #[test]
    fn the_words_of_an_error_say_its_class() {
        let range = Refusal::of(RefusalKind::Range, "too far");
        assert_eq!(refusal("RangeError: too far"), range);
        assert_eq!(refusal("no such thing"), Refusal::new("no such thing"));
    }
}
