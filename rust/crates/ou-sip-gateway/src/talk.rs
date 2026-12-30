//! What a page's call says once somebody picks it up, and what comes of the keys they press:
//! OneUptime is asked that while the call waits, and the call says its answer.

use std::time::Duration;

use ou_i18n::ServerTranslator;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::time::{timeout, Instant};

use crate::callbacks::{post_signed, read_bounded_response_text, MAX_WEBHOOK_RESPONSE_BYTES};
use crate::client::SipCallInput;
use crate::js;
use crate::leg::{Leg, LAST_SOUND_ARRIVES_WITHIN};
use crate::rtp::RtpSession;
use crate::tts::{Speech, Spoken, TtsEngine};
use crate::GatewayError;

/// How long a call waits to hear what came of a key.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// A telephone system may tell of one press twice, beside the sound and in it, but not later.
const ONE_PRESS: Duration = Duration::from_secs(1);

/// How long a call stays after its last words, which are still on their way to the phone.
const LAST_WORDS_ARRIVE_WITHIN: Duration = Duration::from_millis(500);

/// Said when OneUptime does not answer. It is told of the key with the call's status then.
const NOT_KNOWN: &str =
    "It is not known yet whether your key was taken. Please check in the dashboard. Good bye.";

/// The keys a call takes, as OneUptime tells of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Keypad {
    /// Where a key is brought.
    pub url: String,
    /// How often the call says all of it while nobody presses a key.
    #[serde(default)]
    pub times: u64,
    /// How long it waits for a key each time.
    pub wait_ms: u64,
    /// What it says when nobody pressed one.
    pub no_key: Option<String>,
}

/// What a call goes on with after a key.
#[derive(Debug, Deserialize)]
struct AfterKey {
    say: String,
    language: Option<String>,
    /// Asked again after a key that does nothing. Without it, the call ends.
    keypad: Option<Keypad>,
}

/// A key that somebody pressed on a call.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyPressed<'a> {
    pub(crate) call_id: &'a str,
    pub(crate) digit: &'a str,
}

impl Keypad {
    /// Brings OneUptime `key`: what the call goes on with, or why nobody knows.
    async fn bring(
        &self,
        call_id: &str,
        key: char,
        secret: Option<&str>,
    ) -> Result<AfterKey, String> {
        let pressed = KeyPressed {
            call_id,
            digit: &key.to_string(),
        };
        let body = serde_json::to_string(&pressed).map_err(|error| error.to_string())?;
        let asked = async {
            let answer = post_signed(&self.url, body, secret).await?;
            if !answer.status().is_success() {
                return Err(format!("it answered {}", answer.status()));
            }
            let text = read_bounded_response_text(answer, MAX_WEBHOOK_RESPONSE_BYTES).await?;
            serde_json::from_str(&text).map_err(|error| format!("its answer is unclear: {error}"))
        };
        timeout(ANSWERS_WITHIN, asked)
            .await
            .unwrap_or_else(|_| Err("it did not answer in time".to_string()))
    }
}

/// A call that is picked up.
pub(crate) struct Talk<'a> {
    pub(crate) call_id: &'a str,
    pub(crate) input: &'a SipCallInput,
    pub(crate) tts: &'a TtsEngine,
    pub(crate) rtp: &'a RtpSession,
    pub(crate) leg: &'a Leg,
}

/// The keys somebody pressed on a call.
pub(crate) struct Keys {
    pressed: UnboundedReceiver<(char, Instant)>,
    last: Option<(char, Instant)>,
    /// Whether the call said what came of the last one.
    pub(crate) is_answered: bool,
}

impl Keys {
    /// The keys that `rtp` hears from now on.
    pub(crate) fn heard_by(rtp: &RtpSession) -> Self {
        let (press, pressed) = unbounded_channel();
        rtp.on_dtmf(move |key| {
            // Nobody listens any more once the call is over.
            let _ = press.send((key, Instant::now()));
        });
        Self {
            pressed,
            last: None,
            is_answered: false,
        }
    }

    /// The last key that counted.
    pub(crate) fn last(&self) -> Option<char> {
        self.last.map(|(key, _)| key)
    }

    /// The key that is still on its way from somebody who hung up.
    async fn last_on_its_way(&mut self) -> Option<char> {
        timeout(LAST_SOUND_ARRIVES_WITHIN, self.next())
            .await
            .ok()
            .flatten()
    }

    async fn next(&mut self) -> Option<char> {
        while let Some((key, at)) = self.pressed.recv().await {
            let is_told_again = self
                .last
                .is_some_and(|(last, then)| last == key && at < then + ONE_PRESS);
            if !is_told_again {
                self.last = Some((key, at));
                self.is_answered = false;
                return Some(key);
            }
        }
        None
    }
}

impl Talk<'_> {
    /// Says the page, and what came of each key, until there is nothing more to say. A call
    /// without an address for its keys ends with the first one, which its status tells of.
    pub(crate) async fn go_on(&self, page: Spoken, keys: &mut Keys) -> Result<(), GatewayError> {
        let english = self.input.english.as_ref().filter(|_| page.in_english);
        let (mut keypad, language) = match english {
            Some(english) => (english.keypad.clone(), Some("en")),
            None => (self.input.keypad.clone(), self.input.language.as_deref()),
        };
        let mut said = page.samples;
        loop {
            let (times, wait) = match &keypad {
                Some(keypad) => (keypad.times.max(1), Duration::from_millis(keypad.wait_ms)),
                None => (
                    js::loop_count(js::max(1.0, self.input.repeat_count.unwrap_or(1.0))),
                    Duration::from_millis(js::timer_delay_ms(
                        self.input.dtmf_timeout_ms.unwrap_or(8_000.0),
                    )),
                ),
            };
            let key = self.asks(&said, times, wait, keys).await?;
            let Some(asked) = keypad.take() else {
                return Ok(());
            };
            let Some(key) = key else {
                let words = asked.no_key.unwrap_or_default();
                return self.ends_with(&words, language, None).await;
            };
            // Also for somebody who has hung up since.
            let secret = self.input.gateway_secret.as_deref();
            let after = match asked.bring(self.call_id, key, secret).await {
                Ok(after) => after,
                Err(why) => {
                    let call_id = self.call_id;
                    tracing::warn!(
                        "Call {call_id}: OneUptime did not say what came of a key: {why}"
                    );
                    let words = ServerTranslator::plain(language).translate_text(NOT_KNOWN);
                    return self.ends_with(&words, language, Some(NOT_KNOWN)).await;
                }
            };
            keys.is_answered = true;
            let language = after.language.as_deref().or(language);
            if after.keypad.is_none() {
                return self.ends_with(&after.say, language, None).await;
            }
            let Some(again) = self.speaks(&after.say, language, None).await else {
                return Ok(());
            };
            (said, keypad) = (again, after.keypad);
        }
    }

    /// Says `said` so many times, and waits for a key each time. The first one stops it at once.
    async fn asks(
        &self,
        said: &[i16],
        times: u64,
        wait: Duration,
        keys: &mut Keys,
    ) -> Result<Option<char>, GatewayError> {
        let speech = async {
            for _ in 0..times {
                self.plays(said, wait).await?;
            }
            Ok(None)
        };
        tokio::select! {
            biased;
            key = keys.next() => Ok(key),
            () = self.leg.hung_up() => Ok(keys.last_on_its_way().await),
            nobody_pressed = speech => nobody_pressed,
        }
    }

    /// Says `words` before the call ends.
    async fn ends_with(
        &self,
        words: &str,
        language: Option<&str>,
        english: Option<&str>,
    ) -> Result<(), GatewayError> {
        if words.is_empty() {
            return Ok(());
        }
        let Some(said) = self.speaks(words, language, english).await else {
            return Ok(());
        };
        tokio::select! {
            () = self.leg.hung_up() => Ok(()),
            played = self.plays(&said, LAST_WORDS_ARRIVE_WITHIN) => played,
        }
    }

    /// Plays `said`, and `wait`s after it.
    async fn plays(&self, said: &[i16], wait: Duration) -> Result<(), GatewayError> {
        let interval = self.input.frame_interval_ms;
        self.rtp.stream_pcm16_audio(said, interval).await?;
        self.rtp.listens_for(wait).await;
        Ok(())
    }

    /// `text` as sound, for somebody who is still there. The call ends without it, and what its
    /// keys did counts.
    async fn speaks(
        &self,
        text: &str,
        language: Option<&str>,
        english: Option<&str>,
    ) -> Option<Vec<i16>> {
        if self.leg.is_over() {
            return None;
        }
        let speech = Speech {
            text,
            language,
            english,
        };
        match self.tts.speak(&speech).await {
            Ok(spoken) => Some(spoken.samples),
            Err(why) => {
                tracing::error!(
                    "Call {}: it ends without its last words. {why}",
                    self.call_id
                );
                None
            }
        }
    }
}
