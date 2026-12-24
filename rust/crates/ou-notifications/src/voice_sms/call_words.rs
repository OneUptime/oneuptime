//! What a call says to somebody, in which language and by which voice
//! (`Utils/Call/CallLanguage.ts`).

use ou_i18n::{to_reader_language, ServerTranslator, DEFAULT_LANGUAGE};

use super::{
    get_call_voice, get_call_voice_for_language, GatewayInLanguage, Sender, TelephonyProviderKind,
    TwimlStep,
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
}

/// Writes a call in the translator's language: all of it but the question for a key, and step by
/// step. The voice says the answer to a pressed key too.
type WriteCall<'a> = dyn Fn(ServerTranslator, Option<&str>) -> (String, Vec<TwimlStep>) + Sync + 'a;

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
    fn written(&self, language: &'static str, voice: Option<&'static str>) -> SpokenCall {
        let (plain, steps) = (self.write)(ServerTranslator::plain(Some(language)), voice);
        SpokenCall {
            language,
            voice,
            plain,
            steps,
            in_language: None,
        }
    }

    /// In English, which every call has words in.
    pub fn in_english(&self) -> SpokenCall {
        self.written(DEFAULT_LANGUAGE, None)
    }

    /// As it is said when it goes out through `sender`: in the language of the person it calls
    /// where there is a voice for it, else in English.
    pub fn through(&self, sender: &Sender) -> SpokenCall {
        let language = to_reader_language(Some(self.language));
        match sender {
            Sender::Twilio(twilio) => {
                let chosen = get_call_voice(twilio.account.call_voice.as_deref());
                let of_theirs = get_call_voice_for_language(chosen, Some(language))
                    .filter(|_| language != DEFAULT_LANGUAGE);
                match of_theirs {
                    Some(voice) => self.written(language, Some(voice.value)),
                    None => self.written(DEFAULT_LANGUAGE, chosen.map(|voice| voice.value)),
                }
            }
            Sender::Other(other) if other.kind == TelephonyProviderKind::Gateway => SpokenCall {
                in_language: (language != DEFAULT_LANGUAGE).then(|| GatewayInLanguage {
                    language: language.to_owned(),
                    message: self.written(language, None).plain,
                }),
                ..self.in_english()
            },
            Sender::Other(_) => self.written(language, None),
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

    fn another(kind: TelephonyProviderKind) -> Option<Sender> {
        let owner = ProviderOwner::Server;
        let config =
            AlternativeProviderConfig::from_saved(kind, owner, ProviderSettings::default());
        config.map(|config| Sender::Other(Box::new(config)))
    }

    #[test]
    fn no_language_s_words_are_given_to_another_s_voice() -> Result<(), &'static str> {
        // The words are the language they are written in, and the voice they are written for.
        let write = |translator: ServerTranslator, voice: Option<&str>| {
            let said = format!("{} by {}", translator.language(), voice.unwrap_or("none"));
            (said, vec![TwimlStep::Hangup])
        };
        let gateway = another(TelephonyProviderKind::Gateway).ok_or("no gateway")?;
        let plivo = another(TelephonyProviderKind::Plivo).ok_or("no Plivo")?;
        const JOANNA: &str = "Polly.Joanna-Neural";
        for (language, sender, said) in [
            ("en", twilio(Some(JOANNA)), "en by Polly.Joanna-Neural"),
            ("de", twilio(Some(JOANNA)), "de by Polly.Vicki-Neural"),
            ("de-AT", twilio(Some(JOANNA)), "de by Polly.Vicki-Neural"),
            // The account's default voice speaks English alone, and Persian has no voice.
            ("de", twilio(None), "en by none"),
            ("de", twilio(Some("Polly.Nobody")), "en by none"),
            ("fa", twilio(Some(JOANNA)), "en by Polly.Joanna-Neural"),
            ("de", plivo.clone(), "de by none"),
            ("en", plivo, "en by none"),
            ("en", gateway.clone(), "en by none"),
        ] {
            let write = &write;
            let spoken = CallWords { language, write }.through(&sender);
            assert_eq!(spoken.plain, said, "{language}");
            assert!(said.starts_with(spoken.language), "{language}");
            assert!(said.ends_with(spoken.voice.unwrap_or("none")), "{language}");
            assert_eq!(spoken.in_language, None, "{language}");
        }
        // A gateway may have a voice for any language, so it is told the words in both.
        for language in ["de", "fa"] {
            let write = &write;
            let spoken = CallWords { language, write }.through(&gateway);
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
}
