//! What a page's call says to voicemail that answers it, once the greeting is over (Node's
//! `Utils/AnsweredBy.ts` and `Utils/VoicemailCallback.ts`). It is written as the call is placed,
//! and waits on the call's log until Twilio reports the voicemail.

use ou_i18n::ServerTranslator;
use serde_json::Value;

use super::call_words::SAY_NUMBER;
use super::{get_call_voice, get_speech_parts, render_speech_as_text, TwimlStep};
use crate::installation_brand::installation_brand;

/// Where the call's log keeps the message and its voice (Node's `VOICEMAIL_MESSAGE_CALL_DATA_KEY`
/// and `VOICEMAIL_VOICE_CALL_DATA_KEY`).
const KEPT_MESSAGE: &str = "voicemailMessage";
const KEPT_VOICE: &str = "voicemailVoice";

/// The last of it, which says what to do.
const CLOSING: &str = "Open OneUptime to respond. Good bye.";

/// The message a call leaves on voicemail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicemailMessage {
    pub text: String,
    /// The voice the call speaks with. None is the default voice of the Twilio account.
    pub voice: Option<String>,
}

impl VoicemailMessage {
    /// Of a call that says `steps` in `language` by `voice`: all it says but the question for a
    /// key, and what to do.
    pub fn of(steps: &[TwimlStep], language: &str, voice: Option<&str>) -> Self {
        let translator = ServerTranslator::plain(Some(language));
        let number = translator.translate_text(SAY_NUMBER);
        // A voice reads "INC-42" as "Incorporated 42", so its letters are spelled.
        let say = |text: &str, record_number: Option<&str>, code: Option<&str>| {
            let parts = get_speech_parts(text, record_number, code, &[], Some(&number));
            as_sentence(render_speech_as_text(&parts).trim())
        };
        let mut said = Vec::new();
        for step in steps {
            match step {
                TwimlStep::Say { message } => said.push(say(message, None, None)),
                TwimlStep::SaySpoken {
                    message,
                    record_number,
                    code,
                } => said.push(say(message, record_number.as_deref(), code.as_deref())),
                TwimlStep::SayAndAsk { sentences, .. } => said.extend(
                    sentences
                        .iter()
                        .map(|said| say(&said.text, said.record_number.as_deref(), None)),
                ),
                TwimlStep::Gather { .. }
                | TwimlStep::Pause { .. }
                | TwimlStep::Dial { .. }
                | TwimlStep::Hangup => {}
            }
        }
        said.retain(|sentence| !sentence.is_empty());
        if said.is_empty() {
            return Self::without_words(voice);
        }
        said.push(translator.translate_text(CLOSING));
        Self {
            text: installation_brand().text(&said.join(" ")).into_owned(),
            voice: voice.map(str::to_owned),
        }
    }

    /// Of a call whose words are not known: who calls, and what to do. That is in English, which
    /// no voice of another language is given.
    fn without_words(voice: Option<&str>) -> Self {
        let text = format!("This is a call from OneUptime about an on-call page. {CLOSING}");
        Self {
            text: installation_brand().text(&text).into_owned(),
            voice: get_call_voice(voice).map(|voice| voice.value.to_owned()),
        }
    }

    /// `call_data`, which is what the log of the call keeps of it, with this message.
    #[must_use]
    pub fn kept_with(&self, mut call_data: Value) -> Value {
        if let Some(kept) = call_data.as_object_mut() {
            kept.insert(KEPT_MESSAGE.to_owned(), self.text.as_str().into());
            if let Some(voice) = self.voice.as_deref() {
                kept.insert(KEPT_VOICE.to_owned(), voice.into());
            }
        }
        call_data
    }

    /// The message that was kept with what the log of a call says of it. None is kept of a call
    /// that says something secret.
    pub fn of_log(call_data: Option<&Value>) -> Self {
        let kept = |name: &str| {
            let text = call_data?.get(name)?.as_str()?.trim();
            (!text.is_empty()).then(|| text.to_owned())
        };
        let voice = kept(KEPT_VOICE);
        match kept(KEPT_MESSAGE) {
            Some(text) => Self { text, voice },
            None => Self::without_words(voice.as_deref()),
        }
    }
}

/// `text` with a full stop where it ends in a word, so that the next sentence is heard as one.
fn as_sentence(text: &str) -> String {
    let end = if text.ends_with(char::is_alphanumeric) {
        "."
    } else {
        ""
    };
    format!("{text}{end}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret_messages::CALL_NOT_LOGGED;
    use crate::voice_sms::CallSentence;
    use serde_json::json;

    const JOANNA: Option<&str> = Some("Polly.Joanna-Neural");
    const VICKI: Option<&str> = Some("Polly.Vicki-Neural");
    const NOBODY_KNOWS: &str =
        "This is a call from OneUptime about an on-call page. Open OneUptime to respond. Good bye.";

    /// The call of a page, which asks for a key.
    fn page(sentences: &[(&str, Option<&str>)]) -> Vec<TwimlStep> {
        let sentence = |(text, record_number): &(&str, Option<&str>)| CallSentence {
            text: (*text).to_owned(),
            record_number: record_number.map(str::to_owned),
            ..CallSentence::default()
        };
        vec![
            TwimlStep::SayAndAsk {
                sentences: sentences.iter().map(sentence).collect(),
                question: "Press 1 to acknowledge.".to_owned(),
                action_url: "https://oneuptime.example.com/key".to_owned(),
                timeout_seconds: 10,
                no_input_message: "No input received.".to_owned(),
            },
            TwimlStep::Hangup,
        ]
    }

    fn message(text: &str, voice: Option<&str>) -> VoicemailMessage {
        VoicemailMessage {
            text: text.to_owned(),
            voice: voice.map(str::to_owned),
        }
    }

    #[test]
    fn voicemail_hears_what_the_call_says_in_its_language_and_not_the_question() {
        let of = VoicemailMessage::of;
        let english = page(&[
            ("This is a call from Acme.", None),
            ("A new Critical Incident: INC-42.", Some("INC-42")),
            ("Checkout is down…", None),
        ]);
        let german = page(&[("Neuer Vorfall: #42.", Some("#42"))]);
        for (left, text, voice) in [
            (
                of(&english, "en", JOANNA),
                "This is a call from Acme. A new Critical Incident: I N C 42. Checkout is down… Open OneUptime to respond. Good bye.",
                JOANNA,
            ),
            (
                of(&german, "de", VICKI),
                "Neuer Vorfall: Nummer 42. Öffnen Sie OneUptime, um zu reagieren. Auf Wiederhören.",
                VICKI,
            ),
            (
                of(&[TwimlStep::Say { message: " Checkout is down ".to_owned() }], "en", None),
                "Checkout is down. Open OneUptime to respond. Good bye.",
                None,
            ),
            // Nobody knows what it says, and it says so in English.
            (of(&[TwimlStep::Hangup], "en", JOANNA), NOBODY_KNOWS, JOANNA),
            (of(&page(&[]), "de", VICKI), NOBODY_KNOWS, None),
        ] {
            assert_eq!(left, message(text, voice));
        }
    }

    #[test]
    fn a_log_keeps_the_message_and_its_voice() {
        for kept in [message("It is down.", VICKI), message("It is down.", None)] {
            let logged = kept.kept_with(json!({ "message": "What it says." }));
            assert_eq!(logged["message"], "What it says.");
            assert_eq!(VoicemailMessage::of_log(Some(&logged)), kept);
        }
        // What a server kept that ran Node.
        let logged =
            json!({ "voicemailMessage": " Es brennt. ", "voicemailVoice": "Polly.Vicki-Neural" });
        let left = VoicemailMessage::of_log(Some(&logged));
        assert_eq!(left, message("Es brennt.", VICKI));

        // A call that says a secret keeps none, and a log may be gone.
        let secret = json!({ "message": CALL_NOT_LOGGED });
        for logged in [Some(&secret), None] {
            let left = VoicemailMessage::of_log(logged);
            assert_eq!(left, message(NOBODY_KNOWS, None));
        }
        assert_eq!(message("x", None).kept_with(json!("text")), json!("text"));
    }
}
