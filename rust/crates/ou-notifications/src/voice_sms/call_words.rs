//! What a call says to somebody, in which language and by which voice
//! (`Utils/Call/CallLanguage.ts`).

use ou_i18n::{to_reader_language, ServerTranslator, DEFAULT_LANGUAGE};

use crate::installation_brand::installation_brand;

use super::{
    get_call_voice, get_call_voice_for_language, is_ssml_voice, CallSpeechOptions,
    GatewayInLanguage, Sender, TelephonyProviderKind, TwimlStep,
};

/// A call's words in one language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenCall {
    /// As OneUptime names it: "en", "de".
    pub language: &'static str,
    /// The voice of a Twilio account that says them; none is the account's default voice.
    pub voice: Option<&'static str>,
    /// All that is said but the question for a key: what a log keeps, and a gateway is told.
    pub plain: String,
    pub steps: Vec<TwimlStep>,
    /// For a gateway: the same for somebody who reads another language than English. It alone
    /// knows which languages it has a voice for, so it is told both.
    pub in_language: Option<GatewayInLanguage>,
    /// How it is said when it cannot be said so: by another voice, in words for that one. Twilio
    /// refuses some, and OneUptime's own gateway may have none for a language.
    pub otherwise: Option<Box<SpokenCall>>,
}

/// What a call says when nothing is known any more of what it was to say.
pub(crate) fn words_of_an_unknown_call() -> String {
    installation_brand()
        .text("OneUptime alert notification.")
        .into_owned()
}

/// How a call says the number of a record in a project without prefixes: "#42".
pub(super) const SAY_NUMBER: &str = "number {{number}}";

impl SpokenCall {
    /// Every way Twilio may say it, in the order they are tried. A voice that understands marks
    /// in a text is asked with them first. The last way is in English by the account's default
    /// voice, which every account has.
    pub(super) fn each_way(&self) -> impl Iterator<Item = (&Self, CallSpeechOptions)> {
        let calls = std::iter::successors(Some(self), |call| call.otherwise.as_deref());
        calls.flat_map(|call| {
            let translator = ServerTranslator::plain(Some(call.language));
            let with_marks: &[bool] = if is_ssml_voice(call.voice) {
                &[true, false]
            } else {
                &[false]
            };
            with_marks.iter().map(move |is_ssml_allowed| {
                let speech = CallSpeechOptions {
                    voice: call.voice.map(str::to_owned),
                    record_number_prefixes: Vec::new(),
                    is_ssml_allowed: *is_ssml_allowed,
                    say_number_template: Some(translator.translate_text(SAY_NUMBER)),
                };
                (call, speech)
            })
        })
    }
}

/// Writes a call in the translator's language: all of it but the question for a key, and step by
/// step.
type WriteCall<'a> = dyn Fn(ServerTranslator, Speaker) -> (String, Vec<TwimlStep>) + Sync + 'a;

/// Who says a call.
#[derive(Debug, Clone, Copy, Default)]
pub struct Speaker {
    /// The voice of a Twilio account. It says the answer to a pressed key too.
    pub voice: Option<&'static str>,
    /// Whether 3 resolves what a page is about: on a call of OneUptime's own gateway alone.
    pub takes_resolve_key: bool,
}

impl Speaker {
    fn with_voice(voice: Option<&'static str>) -> Self {
        Self {
            voice,
            ..Self::default()
        }
    }
}

/// What a call says. It is written once it is known who places the call: the default voice of a
/// Twilio account speaks English alone, and no language's words are given to another's voice.
#[derive(Clone, Copy)]
pub struct CallWords<'a> {
    /// The language of the person it calls.
    pub language: &'a str,
    pub write: &'a WriteCall<'a>,
}

impl std::fmt::Debug for CallWords<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallWords")
            .field("language", &self.language)
            .finish_non_exhaustive()
    }
}

impl CallWords<'_> {
    fn written(&self, language: &'static str, speaker: Speaker) -> SpokenCall {
        let (plain, steps) = (self.write)(ServerTranslator::plain(Some(language)), speaker);
        let brand = installation_brand();
        SpokenCall {
            language,
            voice: speaker.voice,
            plain: brand.text(&plain).into_owned(),
            steps: brand.steps(&steps),
            in_language: None,
            otherwise: None,
        }
    }

    /// In English, which every call has words in.
    pub fn in_english(&self) -> SpokenCall {
        self.written(DEFAULT_LANGUAGE, Speaker::default())
    }

    /// As it is said when it goes out through `sender`: in the language of the person it calls
    /// where there is a voice for it, else in English.
    pub fn through(&self, sender: &Sender) -> SpokenCall {
        let language = to_reader_language(Some(self.language));
        match sender {
            Sender::Twilio(twilio) => {
                let chosen = get_call_voice(twilio.account.call_voice.as_deref());
                let english = SpokenCall {
                    otherwise: chosen.map(|_| Box::new(self.in_english())),
                    ..self.written(
                        DEFAULT_LANGUAGE,
                        Speaker::with_voice(chosen.map(|voice| voice.value)),
                    )
                };
                let of_theirs = get_call_voice_for_language(chosen, Some(language))
                    .filter(|_| language != DEFAULT_LANGUAGE);
                match of_theirs {
                    Some(voice) => SpokenCall {
                        otherwise: Some(Box::new(english)),
                        ..self.written(language, Speaker::with_voice(Some(voice.value)))
                    },
                    None => english,
                }
            }
            Sender::Other(other) if other.kind == TelephonyProviderKind::Gateway => SpokenCall {
                in_language: (language != DEFAULT_LANGUAGE).then(|| GatewayInLanguage {
                    language: language.to_owned(),
                    message: self.written(language, Speaker::default()).plain,
                }),
                ..self.in_english()
            },
            Sender::Other(other) if other.kind == TelephonyProviderKind::SipVoiceGateway => {
                let gateway = Speaker {
                    takes_resolve_key: true,
                    ..Speaker::default()
                };
                let english = || Box::new(self.written(DEFAULT_LANGUAGE, gateway));
                SpokenCall {
                    otherwise: (language != DEFAULT_LANGUAGE).then(english),
                    ..self.written(language, gateway)
                }
            }
            Sender::Other(other) if other.has_voice_for(language) => {
                self.written(language, Speaker::default())
            }
            Sender::Other(_) => self.in_english(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::twilio_numbers::TwilioNumbers;
    use crate::voice_sms::{
        AlternativeProviderConfig, ProviderOwner, ProviderSettings, TwilioAccount, TwilioSender,
    };
    use serde_json::{Map, Value};

    const JOANNA: Option<&str> = Some("Polly.Joanna-Neural");

    /// A Twilio account whose calls speak with `voice`.
    fn twilio(voice: Option<&str>) -> Sender {
        Sender::Twilio(Box::new(TwilioSender {
            account: TwilioAccount {
                owner: ProviderOwner::Server,
                account_sid: "AC1".to_owned(),
                auth_token: "token".to_owned(),
                numbers: TwilioNumbers::default(),
                call_voice: voice.map(str::to_owned),
            },
            from: "+14155550100".to_owned(),
        }))
    }

    /// An account with another provider, whose settings choose `voice`.
    fn another(kind: TelephonyProviderKind, voice: Option<&str>) -> Result<Sender, &'static str> {
        let voice = voice.map(|voice| ("callVoice".to_owned(), Value::from(voice)));
        let settings = ProviderSettings::new(voice.into_iter().collect(), Map::new());
        let config = AlternativeProviderConfig::from_saved(kind, ProviderOwner::Server, settings);
        let config = config.ok_or("that is Twilio")?;
        Ok(Sender::Other(Box::new(config)))
    }

    /// Words that are the language they are written in, and the voice they are written for.
    fn write(translator: ServerTranslator, speaker: Speaker) -> (String, Vec<TwimlStep>) {
        let said = format!(
            "{} by {}",
            translator.language(),
            speaker.voice.unwrap_or("none")
        );
        (said, vec![TwimlStep::Hangup])
    }

    #[test]
    fn no_language_s_words_are_given_to_another_s_voice() -> Result<(), &'static str> {
        use TelephonyProviderKind as Kind;

        for (language, sender, said) in [
            ("en", twilio(JOANNA), "en by Polly.Joanna-Neural"),
            ("de", twilio(JOANNA), "de by Polly.Vicki-Neural"),
            ("de-AT", twilio(JOANNA), "de by Polly.Vicki-Neural"),
            // The account's default voice speaks English alone, and Persian has no voice.
            ("de", twilio(None), "en by none"),
            ("de", twilio(Some("Polly.Nobody")), "en by none"),
            ("fa", twilio(JOANNA), "en by Polly.Joanna-Neural"),
            // These choose the voice by the language, or OneUptime does for them.
            ("de", another(Kind::SipVoiceGateway, None)?, "de by none"),
            (
                "de",
                another(Kind::AwsEndUserMessaging, None)?,
                "de by none",
            ),
            ("de", another(Kind::AzureAcs, None)?, "de by none"),
            (
                "fa",
                another(Kind::AwsEndUserMessaging, None)?,
                "en by none",
            ),
            ("fa", another(Kind::AzureAcs, None)?, "en by none"),
            // The settings chose a voice, which speaks one language.
            (
                "de",
                another(Kind::AwsEndUserMessaging, Some("Vicki"))?,
                "de by none",
            ),
            (
                "de",
                another(Kind::AwsEndUserMessaging, Some("Joanna"))?,
                "en by none",
            ),
            (
                "de",
                another(Kind::AzureAcs, Some("de-DE-ConradNeural"))?,
                "de by none",
            ),
            (
                "de",
                another(Kind::AzureAcs, Some("en-US-GuyNeural"))?,
                "en by none",
            ),
            // These know their languages by other names, "de-DE".
            ("de", another(Kind::Plivo, None)?, "en by none"),
            ("de", another(Kind::Telnyx, None)?, "en by none"),
            ("de", another(Kind::Vonage, None)?, "en by none"),
            ("de", another(Kind::Sinch, None)?, "en by none"),
            ("de", another(Kind::HttpTemplate, None)?, "en by none"),
            ("en", another(Kind::AzureAcs, None)?, "en by none"),
            ("en", another(Kind::Gateway, None)?, "en by none"),
        ] {
            let write = &write;
            let spoken = CallWords { language, write }.through(&sender);
            assert_eq!(spoken.plain, said, "{language} through {sender:?}");
            assert!(said.starts_with(spoken.language), "{language}");
            assert!(said.ends_with(spoken.voice.unwrap_or("none")), "{language}");
            assert_eq!(spoken.in_language, None, "{language}");
        }
        // OneUptime's own gateway says it in English when it has no voice for their language.
        for (language, english) in [
            ("de", Some("en by none")),
            ("fa", Some("en by none")),
            ("en", None),
        ] {
            let write = &write;
            let spoken =
                CallWords { language, write }.through(&another(Kind::SipVoiceGateway, None)?);
            assert_eq!(spoken.plain, format!("{language} by none"));
            let otherwise = spoken.otherwise.map(|call| call.plain);
            assert_eq!(otherwise.as_deref(), english);
        }
        // A gateway may have a voice for any language, so it is told the words in both.
        for language in ["de", "fa"] {
            let write = &write;
            let spoken = CallWords { language, write }.through(&another(Kind::Gateway, None)?);
            assert_eq!(
                (spoken.language, spoken.plain.as_str()),
                ("en", "en by none")
            );
            let told = spoken
                .in_language
                .ok_or("the gateway is told one language")?;
            assert_eq!(told.language, language);
            assert_eq!(told.message, format!("{language} by none"));
        }
        Ok(())
    }

    /// Twilio may refuse a voice: the next is given words of its own language, and the last is
    /// the one that every account has.
    #[test]
    fn what_twilio_refuses_is_said_in_another_way() {
        let ways = |language: &str, voice: Option<&str>| {
            let write = &write;
            let spoken = CallWords { language, write }.through(&twilio(voice));
            let ways = spoken.each_way().map(|(call, speech)| {
                assert_eq!(speech.voice.as_deref(), call.voice);
                let number = speech.say_number_template.unwrap_or_default();
                (call.plain.clone(), speech.is_ssml_allowed, number)
            });
            ways.collect::<Vec<_>>()
        };
        let way = |said: &str, has_marks: bool, number: &str| {
            (said.to_owned(), has_marks, number.to_owned())
        };
        let in_english = [
            way("en by Polly.Joanna-Neural", true, "number {{number}}"),
            way("en by Polly.Joanna-Neural", false, "number {{number}}"),
            way("en by none", false, "number {{number}}"),
        ];
        assert_eq!(ways("en", JOANNA), in_english);
        assert_eq!(ways("fa", JOANNA), in_english);
        assert_eq!(ways("de", None), in_english[2..]);
        let mut in_german = vec![
            way("de by Polly.Vicki-Neural", true, "Nummer {{number}}"),
            way("de by Polly.Vicki-Neural", false, "Nummer {{number}}"),
        ];
        in_german.extend(in_english);
        assert_eq!(ways("de", JOANNA), in_german);
    }
}
