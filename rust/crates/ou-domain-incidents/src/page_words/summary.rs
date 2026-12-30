//! What goes out in place of the pages that were held for a person, because their project limits
//! how many SMS messages and calls its pages send somebody within a few minutes: how many
//! incidents and alerts they are about, and where the person finds them.

use super::call::who_calls;
use super::{duration, shortened, within};
use ou_i18n::figures::format_number;
use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_notifications::email_templates::{EmailEnvelope, SafeHtml, ONEUPTIME_PRODUCT_NAME};
use ou_notifications::telephony_config::write_sms_message;
use ou_notifications::voice_sms::TwimlStep;

/// How much of the project's name a text message says, which goes out in one part with it.
const LONGEST_PROJECT_IN_A_TEXT: usize = 30;

/// How long a call waits before it says everything once more, for whoever was still asleep.
const SECONDS_BEFORE_IT_IS_REPEATED: u32 = 2;

/// The pages that were held for a person, as the words of their summary need them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SummaryWords<'a> {
    pub(crate) translator: ServerTranslator,
    pub(crate) project: &'a str,
    /// How many incidents and incident episodes they are about.
    pub(crate) incidents: u32,
    /// How many alerts and alert episodes.
    pub(crate) alerts: u32,
    /// Within how many minutes they came.
    pub(crate) minutes: u32,
}

impl SummaryWords<'_> {
    fn project(&self) -> &str {
        match self.project.trim() {
            "" => ONEUPTIME_PRODUCT_NAME,
            project => project,
        }
    }

    /// "12 more alerts in the last 5 minutes."
    fn how_many(&self) -> String {
        let t = self.translator;
        let (one, other) = match (self.incidents, self.alerts) {
            (0, _) => (
                "{{count}} more alert in the last {{duration}}.",
                "{{count}} more alerts in the last {{duration}}.",
            ),
            (_, 0) => (
                "{{count}} more incident in the last {{duration}}.",
                "{{count}} more incidents in the last {{duration}}.",
            ),
            _ => (
                "{{count}} more incidents and alerts in the last {{duration}}.",
                "{{count}} more incidents and alerts in the last {{duration}}.",
            ),
        };
        let count = self.incidents + self.alerts;
        let figure = format_number(f64::from(count), t.language());
        let within_minutes = duration(within(t, other), self.minutes);
        t.translate_plural(
            one,
            other,
            i64::from(count),
            &[("count", &figure), ("duration", &within_minutes)],
        )
    }

    /// The text message. `link` opens the person's pages.
    pub(crate) fn text_message(&self, link: &str) -> String {
        let project = shortened(self.project(), LONGEST_PROJECT_IN_A_TEXT);
        write_sms_message(&self.translator.translate_template(
            "{{product}} ({{project}}): {{summary}} See them: {{link}}",
            &[
                ("product", ONEUPTIME_PRODUCT_NAME),
                ("project", &project),
                ("summary", &self.how_many()),
                ("link", link),
            ],
        ))
    }

    /// What the call says, in one text and step by step. There is no key to press: it is about
    /// more than one page.
    pub(crate) fn call(&self) -> (String, Vec<TwimlStep>) {
        let t = self.translator;
        let said = [
            who_calls(self.project, t),
            self.how_many(),
            t.translate_text("Open OneUptime to see them. Good bye."),
        ]
        .join(" ");
        let say = || TwimlStep::Say {
            message: said.clone(),
        };
        let steps = vec![
            say(),
            TwimlStep::Pause {
                seconds: SECONDS_BEFORE_IT_IS_REPEATED,
            },
            say(),
            TwimlStep::Hangup,
        ];
        (said, steps)
    }

    /// The email in its place, for somebody who has no phone number left that it could go to.
    pub(crate) fn email(&self, link: &str) -> EmailEnvelope {
        let t = self.translator;
        let subject = t.translate_template(
            "Pages from {{project}} that could not reach your phone",
            &[("project", self.project())],
        );
        let why = t.translate_text(
            "They were held for your phone, as there were so many, and none of your verified phone numbers is left to send them to.",
        );
        let message = SafeHtml::new()
            .text(&self.how_many())
            .lit(" ")
            .text(&why)
            .lit("<br/><br/>")
            .link(link, &t.translate_text("See them"));
        let language = t.language();
        EmailEnvelope {
            language: (language != DEFAULT_LANGUAGE).then(|| language.to_string()),
            ..EmailEnvelope::simple_message(&subject, &message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_i18n::SUPPORTED_LOCALES;
    use ou_notifications::telephony_config::count_sms_segments;

    const LINK: &str = "https://oneuptime.example.com/l/a1b2c3";

    fn summary(language: &str, incidents: u32, alerts: u32) -> SummaryWords<'static> {
        SummaryWords {
            translator: ServerTranslator::for_reader(Some(language)),
            project: "Acme Production",
            incidents,
            alerts,
            minutes: 5,
        }
    }

    #[test]
    fn a_text_says_how_many_and_where_they_are() {
        assert_eq!(
            summary("en", 0, 12).text_message(LINK),
            format!("OneUptime (Acme Production): 12 more alerts in the last 5 minutes. See them: {LINK}")
        );
        assert_eq!(
            summary("en", 2, 0).text_message(LINK),
            format!("OneUptime (Acme Production): 2 more incidents in the last 5 minutes. See them: {LINK}")
        );
        assert_eq!(
            summary("en", 1, 1).text_message(LINK),
            format!("OneUptime (Acme Production): 2 more incidents and alerts in the last 5 minutes. See them: {LINK}")
        );
        assert!(summary("en", 0, 1)
            .text_message(LINK)
            .contains(": 1 more alert in the last"));
    }

    /// Each part of a text is paid for and may come alone.
    #[test]
    fn a_text_goes_out_in_one_part() {
        let longest = SummaryWords {
            project: "The production project of a company with a long name",
            minutes: 30,
            ..summary("en", 1_000, 1_000)
        };
        let text = longest.text_message(LINK);
        assert_eq!(count_sms_segments(&text), 1, "{text}");
        assert!(text.ends_with(&format!(" {LINK}")), "{text}");
    }

    #[test]
    fn a_call_says_everything_twice_and_asks_for_no_key() {
        let (said, steps) = summary("en", 0, 12).call();
        assert_eq!(
            said,
            "This is a call from Acme Production. 12 more alerts in the last 5 minutes. Open OneUptime to see them. Good bye."
        );
        let say = TwimlStep::Say { message: said };
        assert_eq!(
            steps,
            [
                say.clone(),
                TwimlStep::Pause { seconds: 2 },
                say,
                TwimlStep::Hangup
            ]
        );
    }

    #[test]
    fn an_email_says_why_it_comes_by_email() {
        let email = summary("en", 0, 12).email("https://oneuptime.example.com/dashboard/1?a=b&c");
        assert_eq!(
            email.subject,
            "Pages from Acme Production that could not reach your phone"
        );
        assert_eq!(email.language, None);
        let message = email.vars.get("message").and_then(|value| value.as_str());
        let message = message.unwrap_or_default();
        assert!(
            message
                .starts_with("12 more alerts in the last 5 minutes. They were held for your phone"),
            "{message}"
        );
        assert!(message.contains("See them</a>"), "{message}");
        assert_eq!(
            summary("de", 0, 12).email(LINK).language.as_deref(),
            Some("de")
        );
    }

    #[test]
    fn it_is_in_the_language_of_its_reader() {
        for locale in SUPPORTED_LOCALES.iter().filter(|locale| **locale != "en") {
            for (incidents, alerts) in [(0, 12), (12, 0), (6, 6), (0, 1)] {
                let words = summary(locale, incidents, alerts);
                let email = words.email(LINK);
                let message = email.vars.get("message").and_then(|value| value.as_str());
                for said in [
                    words.text_message(LINK),
                    words.call().0,
                    email.subject.clone(),
                    message.unwrap_or_default().to_string(),
                ] {
                    for english in ["more", "in the last", "See them", "Good bye", "Pages from"] {
                        assert!(!said.contains(english), "{locale}: {said}");
                    }
                    assert!(!said.contains("{{"), "{locale}: {said}");
                }
            }
        }
    }
}
