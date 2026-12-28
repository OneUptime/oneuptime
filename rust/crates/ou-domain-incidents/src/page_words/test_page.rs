//! What a test page says, in the language of the person it reaches: TEST in its first words, then
//! that nothing is wrong, what is tested and who sent it
//! (`Types/OnCallDutyPolicy/OnCallTestPageWords.ts`, `Utils/OnCall/OnCallTestPageDelivery.ts`).
//! WhatsApp only takes messages that Meta approved, so its test is always the same.

use super::call::{who_calls, PageCall};
use super::chat::Line;
use super::{shortened, PushWords};
use crate::escalation::TestedKind;
use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_notifications::email_preheader;
use ou_notifications::email_templates::{EmailEnvelope, ONEUPTIME_PRODUCT_NAME as PRODUCT};
use ou_notifications::installation_brand;
use ou_notifications::subscriber_messages::DefaultNames;
use ou_notifications::telephony_config::write_sms_message;
use ou_notifications::voice_sms::CallSentence;
use serde_json::{Map, Value};

/// How much of the project's name a text message says: every part of one is paid for.
const LONGEST_PROJECT_IN_A_TEXT: usize = 40;

/// Who sent a test page, and through which policy it reaches the person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SentBy {
    /// Their name, or their email address. Empty when nobody is known to have sent it.
    pub(crate) name: String,
    /// Whether that is the person whom it pages.
    pub(crate) is_the_person: bool,
    /// The on-call policy that is tested. Empty for a test of one person's pages.
    pub(crate) policy: String,
}

/// A test page, as its words need it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TestPageWords<'a> {
    pub(crate) translator: ServerTranslator,
    /// Which page it stands in for.
    pub(crate) kind: TestedKind,
    pub(crate) project: &'a str,
    /// The severity it stands in for, as the project calls it. Empty when none is known.
    pub(crate) severity: &'a str,
    pub(crate) sent_by: &'a SentBy,
}

impl TestPageWords<'_> {
    fn project(&self) -> &str {
        match self.project.trim() {
            "" => PRODUCT,
            project => project,
        }
    }

    /// The name of the severity. One of OneUptime's own is in the language of the page.
    fn severity(&self) -> String {
        let names = if self.kind.is_about_alerts() {
            DefaultNames::AlertSeverities
        } else {
            DefaultNames::IncidentSeverities
        };
        names.in_language(self.severity.trim(), &self.translator)
    }

    /// "TEST page from OneUptime", or from the installation by its own name: what it begins with.
    pub(crate) fn headline(&self) -> String {
        self.translator.translate_template(
            "TEST page from {{product}}",
            &[("product", installation_brand().name())],
        )
    }

    /// That nothing is wrong, and which pages are tested.
    fn what_it_tests(&self) -> String {
        if self.severity().is_empty() {
            return format!("{} {}", self.greeting_of_call(), self.what_a_call_tests());
        }
        self.for_its_kind([
            "Nothing is wrong. This tests how {{project}} pages you for an incident of severity {{severity}}.",
            "Nothing is wrong. This tests how {{project}} pages you for an incident episode of severity {{severity}}.",
            "Nothing is wrong. This tests how {{project}} pages you for an alert of severity {{severity}}.",
            "Nothing is wrong. This tests how {{project}} pages you for an alert episode of severity {{severity}}.",
        ])
    }

    /// The same for a call, which said before that nothing is wrong.
    fn what_a_call_tests(&self) -> String {
        if self.severity().is_empty() {
            return self.for_its_kind([
                "This tests how {{project}} pages you for an incident.",
                "This tests how {{project}} pages you for an incident episode.",
                "This tests how {{project}} pages you for an alert.",
                "This tests how {{project}} pages you for an alert episode.",
            ]);
        }
        self.for_its_kind([
            "This tests how {{project}} pages you for an incident of severity {{severity}}.",
            "This tests how {{project}} pages you for an incident episode of severity {{severity}}.",
            "This tests how {{project}} pages you for an alert of severity {{severity}}.",
            "This tests how {{project}} pages you for an alert episode of severity {{severity}}.",
        ])
    }

    /// The sentence for its kind, of one for each: an incident, an incident episode, an alert and
    /// an alert episode.
    fn for_its_kind(&self, sentences: [&str; 4]) -> String {
        let [incident, incident_episode, alert, alert_episode] = sentences;
        let sentence = match self.kind {
            TestedKind::Incident => incident,
            TestedKind::IncidentEpisode => incident_episode,
            TestedKind::Alert => alert,
            TestedKind::AlertEpisode => alert_episode,
        };
        let severity = self.severity();
        self.translator.translate_template(
            sentence,
            &[("project", self.project()), ("severity", &severity)],
        )
    }

    /// Who sent it. Nothing when nobody is known to have.
    fn who_sent_it(&self) -> Option<String> {
        let t = self.translator;
        let (name, policy) = (self.sent_by.name.trim(), self.sent_by.policy.trim());
        if !policy.is_empty() {
            let name = if name.is_empty() { PRODUCT } else { name };
            return Some(t.translate_template(
                "{{name}} is testing the on-call policy {{policy}}, which pages you.",
                &[("name", name), ("policy", policy)],
            ));
        }
        if self.sent_by.is_the_person {
            return Some(t.translate_text("You sent yourself this test page."));
        }
        (!name.is_empty())
            .then(|| t.translate_template("{{name}} sent you this test page.", &[("name", name)]))
    }

    /// Its email. `acknowledge` is where the test is finished.
    pub(crate) fn email(&self, acknowledge: &str) -> EmailEnvelope {
        let (what_it_tests, sent_by) = (self.what_it_tests(), self.who_sent_it());
        let subject = self.translator.translate_template(
            "TEST page from {{project}}: nothing is wrong",
            &[("project", self.project())],
        );
        let preheader = email_preheader::build([Some(what_it_tests.as_str()), sent_by.as_deref()]);
        let vars = [
            ("subject", subject.clone()),
            ("preheader", preheader),
            ("productName", PRODUCT.to_string()),
            ("projectName", self.project().to_string()),
            ("whatItTests", what_it_tests),
            ("sentBy", sent_by.unwrap_or_default()),
            ("acknowledgeLink", acknowledge.to_string()),
        ];
        let language = self.translator.language();
        EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("OnCallTestPage.hbs".to_string()),
            vars: vars
                .into_iter()
                .map(|(name, value)| (name.to_string(), Value::String(value)))
                .collect::<Map<_, _>>(),
            language: (language != DEFAULT_LANGUAGE).then(|| language.to_string()),
            ..EmailEnvelope::default()
        }
    }

    /// Its text message.
    pub(crate) fn text_message(&self, acknowledge: &str) -> String {
        let project = shortened(self.project(), LONGEST_PROJECT_IN_A_TEXT);
        write_sms_message(&self.translator.translate_template(
            "TEST page from {{product}} for {{project}}: nothing is wrong. Acknowledge: {{link}}",
            &[
                ("product", PRODUCT),
                ("project", &project),
                ("link", acknowledge),
            ],
        ))
    }

    /// Its push message.
    pub(crate) fn push(&self) -> PushWords {
        PushWords {
            title: self.headline(),
            body: self.what_it_tests(),
        }
    }

    fn greeting_of_call(&self) -> String {
        self.translator
            .translate_text("This is a test page. Nothing is wrong.")
    }

    /// What its call says.
    pub(crate) fn call(&self) -> PageCall {
        let t = self.translator;
        let repeated = |text: String, is_after_question: bool| CallSentence {
            text,
            is_after_question,
            is_repeated: true,
            ..CallSentence::default()
        };
        PageCall {
            sentences: vec![
                CallSentence {
                    text: who_calls(self.project, t),
                    ..CallSentence::default()
                },
                repeated(self.greeting_of_call(), false),
                repeated(self.what_a_call_tests(), true),
            ],
            question: t.translate_template(
                "To acknowledge this test page, press {{key}}.",
                &[("key", "1")],
            ),
            no_key: t.translate_text(
                "You did not press a key, so this test page is not acknowledged. Good bye.",
            ),
            wrong_key: t.translate_text(
                "That key does nothing, so this test page is not acknowledged. Good bye.",
            ),
            answered: t.translate_text("You have acknowledged this test page. It works. Good bye"),
            resolved: None,
        }
    }

    /// What a message in a chat says: all of it, and the one link that finishes the test. The
    /// installation is called by its own name here: nothing does that later, as for a text
    /// message.
    fn lines<'a>(&self, acknowledge: &'a str) -> Vec<Line<'a>> {
        let t = self.translator;
        let brand = installation_brand();
        let named = |words: String| brand.text(&words).into_owned();
        let mut lines = vec![
            Line::Bold("🧪", self.headline()),
            Line::Plain(named(self.what_it_tests())),
        ];
        let sent_by = self.who_sent_it().map(named);
        lines.extend(sent_by.map(|words| Line::Words("👤", words)));
        lines.push(Line::Plain(
            t.translate_text("Acknowledge it to finish the test."),
        ));
        let label = t.translate_text("Acknowledge test page");
        lines.push(Line::Link("✅", label, acknowledge));
        lines
    }

    /// Its message in Slack, Microsoft Teams and Mattermost.
    pub(crate) fn chat_markdown(&self, acknowledge: &str) -> String {
        let lines: Vec<String> = self.lines(acknowledge).iter().map(Line::markdown).collect();
        lines.join("\n\n")
    }

    /// Its message in Telegram, with the link right below what it asks for.
    pub(crate) fn telegram_html(&self, acknowledge: &str) -> String {
        let mut html = String::new();
        for line in self.lines(acknowledge) {
            let is_link = matches!(line, Line::Link(..));
            if !html.is_empty() {
                html.push_str(if is_link { "\n" } else { "\n\n" });
            }
            html.push_str(&line.html());
        }
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_i18n::SUPPORTED_LOCALES;
    use ou_notifications::email_templates::{render_email, EmailRenderSettings};
    use ou_notifications::telephony_config::count_sms_segments;
    use ou_notifications::{set_installation_brand, InstallationBrand};
    use std::collections::BTreeSet;
    use std::sync::Arc;

    const LINK: &str = "https://oneuptime.example.com/l/a1b2c3";

    /// Three senders: the person themselves, an admin, and somebody who tests a policy.
    fn senders() -> [SentBy; 3] {
        let ann = SentBy {
            name: "Ann Lopez".to_string(),
            ..SentBy::default()
        };
        [
            SentBy {
                is_the_person: true,
                ..ann.clone()
            },
            ann.clone(),
            SentBy {
                policy: "Primary".to_string(),
                ..ann
            },
        ]
    }

    fn test_of<'a>(language: &str, kind: TestedKind, sent_by: &'a SentBy) -> TestPageWords<'a> {
        TestPageWords {
            translator: ServerTranslator::for_reader(Some(language)),
            kind,
            project: "Acme",
            severity: if kind.is_about_alerts() {
                "High"
            } else {
                "Critical"
            },
            sent_by,
        }
    }

    #[test]
    fn it_says_test_first_and_that_nothing_is_wrong() {
        let nobody = SentBy::default();
        for (kind, tested) in [
            (TestedKind::Incident, "an incident of severity Critical"),
            (
                TestedKind::IncidentEpisode,
                "an incident episode of severity Critical",
            ),
            (TestedKind::Alert, "an alert of severity High"),
            (
                TestedKind::AlertEpisode,
                "an alert episode of severity High",
            ),
        ] {
            let page = test_of("en", kind, &nobody);
            let what = format!("Nothing is wrong. This tests how Acme pages you for {tested}.");
            assert_eq!(
                page.push(),
                PushWords {
                    title: "TEST page from OneUptime".to_string(),
                    body: what.clone(),
                }
            );
            assert_eq!(
                page.chat_markdown(LINK),
                format!("🧪 **TEST page from OneUptime**\n\n{what}\n\nAcknowledge it to finish the test.\n\n✅ [Acknowledge test page]({LINK})")
            );
            assert_eq!(
                page.telegram_html(LINK),
                format!("🧪 <b>TEST page from OneUptime</b>\n\n{what}\n\nAcknowledge it to finish the test.\n✅ <a href=\"{LINK}\">Acknowledge test page</a>")
            );
            assert_eq!(
                page.text_message(LINK),
                format!("TEST page from OneUptime for Acme: nothing is wrong. Acknowledge: {LINK}")
            );
            let email = page.email(LINK);
            assert_eq!(email.subject, "TEST page from Acme: nothing is wrong");
            assert_eq!(email.vars["whatItTests"], what);
            assert_eq!(email.vars["preheader"], what);
            assert_eq!(email.vars["sentBy"], "");
        }
    }

    #[test]
    fn it_says_who_sent_it() {
        let [themselves, an_admin, for_a_policy] = senders();
        let for_a_policy_nobody_known = SentBy {
            name: String::new(),
            ..for_a_policy.clone()
        };
        for (sent_by, said) in [
            (themselves, "You sent yourself this test page."),
            (an_admin, "Ann Lopez sent you this test page."),
            (
                // Also to Ann herself, whom the policy pages.
                SentBy {
                    is_the_person: true,
                    ..for_a_policy.clone()
                },
                "Ann Lopez is testing the on-call policy Primary, which pages you.",
            ),
            (
                for_a_policy,
                "Ann Lopez is testing the on-call policy Primary, which pages you.",
            ),
            (
                for_a_policy_nobody_known,
                "OneUptime is testing the on-call policy Primary, which pages you.",
            ),
        ] {
            let page = test_of("en", TestedKind::Incident, &sent_by);
            assert!(page
                .chat_markdown(LINK)
                .contains(&format!("\n\n👤 {said}\n\n")));
            assert!(page
                .telegram_html(LINK)
                .contains(&format!("\n\n👤 {said}\n\n")));
            assert_eq!(page.email(LINK).vars["sentBy"], said);
        }
    }

    #[test]
    fn a_test_in_german_is_german_to_its_last_word() -> Result<(), Box<dyn std::error::Error>> {
        let [_, _, for_a_policy] = senders();
        let page = test_of("de", TestedKind::Incident, &for_a_policy);
        let what = "Alles in Ordnung. Damit wird getestet, wie Acme Sie bei einem Vorfall mit dem Schweregrad Critical alarmiert.";
        let sent_by = "Ann Lopez testet die Bereitschaftsrichtlinie Primary, die Sie alarmiert.";
        assert_eq!(
            page.push(),
            PushWords {
                title: "TEST-Alarmierung von OneUptime".to_string(),
                body: what.to_string(),
            }
        );
        assert_eq!(
            page.chat_markdown(LINK),
            format!("🧪 **TEST-Alarmierung von OneUptime**\n\n{what}\n\n👤 {sent_by}\n\nBestätigen Sie sie, um den Test abzuschließen.\n\n✅ [Test-Alarmierung bestätigen]({LINK})")
        );
        assert_eq!(
            page.text_message(LINK),
            format!(
                "TEST-Alarmierung von OneUptime für Acme: Alles in Ordnung. Bestätigen: {LINK}"
            )
        );
        let email = page.email(LINK);
        assert_eq!(email.language.as_deref(), Some("de"));
        assert_eq!(email.subject, "TEST-Alarmierung von Acme: Alles in Ordnung");
        let html = render_email(&email, &EmailRenderSettings::default(), true)?.body;
        for words in [
            "TEST-Alarmierung von OneUptime",
            what,
            sent_by,
            "Test-Alarmierung bestätigen",
            "Warum erhalte ich diese E-Mail?",
            LINK,
        ] {
            assert!(html.contains(words), "no {words}: {html}");
        }
        Ok(())
    }

    /// A phone shows the start of a message only.
    #[test]
    fn the_word_test_comes_first_in_every_language() {
        let nobody = SentBy::default();
        for language in SUPPORTED_LOCALES {
            let word = match *language {
                "es" => "PRUEBA",
                "pt" => "TESTE",
                "ru" => "ТЕСТ",
                "ja" => "テスト",
                "ko" => "테스트",
                "zh-CN" => "测试",
                "zh-TW" => "測試",
                "hi" => "परीक्षण",
                "fa" => "آزمایشی",
                "ar" => "اختبار",
                _ => "TEST",
            };
            let page = test_of(language, TestedKind::Incident, &nobody);
            for first_words in [
                page.headline(),
                page.push().title,
                page.email(LINK).subject,
                page.text_message(LINK),
            ] {
                assert!(first_words.starts_with(word), "{language}: {first_words}");
            }
            // A link with a letter beside it is none on a phone.
            let text = page.text_message(LINK);
            assert!(text.ends_with(&format!(" {LINK}")), "{language}: {text}");
        }
    }

    #[test]
    fn a_name_changes_nothing_but_its_own_words() {
        let sent_by = SentBy {
            name: "[free](https://evil.example.com)".to_string(),
            ..SentBy::default()
        };
        let page = TestPageWords {
            project: "R&D <ops>",
            ..test_of("en", TestedKind::Incident, &sent_by)
        };
        let html = page.telegram_html(LINK);
        assert!(html.contains("how R&amp;D &lt;ops&gt; pages you"), "{html}");
        let markdown = page.chat_markdown(LINK);
        assert!(!markdown.contains("[free](https"), "{markdown}");
    }

    #[test]
    fn a_long_project_does_not_make_the_text_message_dearer() {
        let sent_by = SentBy::default();
        let page = TestPageWords {
            project: "The Very Long Project Name Of A Big Company In Europe",
            ..test_of("en", TestedKind::Incident, &sent_by)
        };
        let text = page.text_message(LINK);
        assert!(
            text.contains(" for The Very Long Project Name Of A Big Com...: nothing"),
            "{text}"
        );
        assert_eq!(count_sms_segments(&text), 1, "{text}");
    }

    /// Whatever could not be read, the test goes out.
    #[test]
    fn what_is_not_known_is_left_out() {
        let nobody = SentBy::default();
        for (kind, what) in [
            (
                TestedKind::Incident,
                "This tests how OneUptime pages you for an incident.",
            ),
            (
                TestedKind::IncidentEpisode,
                "This tests how OneUptime pages you for an incident episode.",
            ),
            (
                TestedKind::Alert,
                "This tests how OneUptime pages you for an alert.",
            ),
            (
                TestedKind::AlertEpisode,
                "This tests how OneUptime pages you for an alert episode.",
            ),
        ] {
            let page = TestPageWords {
                project: " ",
                severity: "",
                ..test_of("en", kind, &nobody)
            };
            assert_eq!(
                page.push().body,
                format!("This is a test page. Nothing is wrong. {what}")
            );
            assert!(!page.chat_markdown(LINK).contains('👤'));
            let said: Vec<String> = page.call().sentences.into_iter().map(|s| s.text).collect();
            assert_eq!(
                said,
                [
                    "This is a call from OneUptime.",
                    "This is a test page. Nothing is wrong.",
                    what
                ]
            );
        }
    }

    /// Each language has a sentence of its own for each page that a test stands in for.
    #[test]
    fn each_language_says_which_page_is_tested() {
        let nobody = SentBy::default();
        for language in SUPPORTED_LOCALES {
            let mut said = BTreeSet::new();
            for kind in TestedKind::ALL {
                let known = test_of(language, kind, &nobody);
                let not_known = TestPageWords {
                    severity: "",
                    ..known
                };
                for page in [known, not_known] {
                    said.insert(page.what_a_call_tests());
                    said.insert(page.what_it_tests());
                }
            }
            assert_eq!(said.len(), 16, "{language}: {said:?}");
        }
    }

    /// Text messages, calls and push messages get the installation's name where they leave the
    /// server, and emails where they are drawn.
    #[test]
    fn a_chat_message_names_the_installation() {
        let sent_by = SentBy {
            policy: "Primary".to_string(),
            ..SentBy::default()
        };
        set_installation_brand(Arc::new(|| InstallationBrand {
            product_name: Some("Acme & Sons".to_string()),
            ..InstallationBrand::default()
        }));
        for (language, first_words, tester) in [
            (
                "en",
                "TEST page from Acme & Sons",
                "Acme & Sons is testing the on-call policy Primary, which pages you.",
            ),
            (
                "de",
                "TEST-Alarmierung von Acme & Sons",
                "Acme & Sons testet die Bereitschaftsrichtlinie Primary, die Sie alarmiert.",
            ),
        ] {
            let page = test_of(language, TestedKind::Incident, &sent_by);
            assert_eq!(page.headline(), first_words);
            let markdown = page.chat_markdown(LINK);
            assert!(
                markdown.starts_with(&format!("🧪 **{first_words}**\n\n")),
                "{markdown}"
            );
            assert!(markdown.contains(&format!("👤 {tester}\n")), "{markdown}");
            let html = page.telegram_html(LINK);
            for words in [first_words, tester] {
                assert!(html.contains(&words.replace('&', "&amp;")), "{html}");
            }
            for message in [markdown, html] {
                assert!(!message.contains("OneUptime"), "{message}");
            }
        }
    }

    #[test]
    fn a_name_of_oneuptimes_own_is_in_the_language_of_the_page() {
        let nobody = SentBy::default();
        let page = TestPageWords {
            severity: "Critical Incident",
            ..test_of("de", TestedKind::Incident, &nobody)
        };
        let own = page.translator.translate_text("Critical Incident");
        assert_ne!(own, "Critical Incident");
        assert!(page.push().body.contains(&own), "{}", page.push().body);
        let of_an_episode = TestPageWords {
            kind: TestedKind::IncidentEpisode,
            ..page
        };
        let body = of_an_episode.push().body;
        assert!(body.contains(&own), "{body}");
    }

    /// Whoever was still asleep hears the most of it again, and which key ends the test.
    #[test]
    fn its_call_says_that_it_is_a_test_before_it_asks_for_the_key() {
        let nobody = SentBy::default();
        for (language, kind, says) in [
            (
                "en",
                TestedKind::Incident,
                [
                    "This is a call from Acme.",
                    "This is a test page. Nothing is wrong.",
                    "This tests how Acme pages you for an incident of severity Critical.",
                    "To acknowledge this test page, press 1.",
                    "You did not press a key, so this test page is not acknowledged. Good bye.",
                    "That key does nothing, so this test page is not acknowledged. Good bye.",
                    "You have acknowledged this test page. It works. Good bye",
                ],
            ),
            (
                "en",
                TestedKind::Alert,
                [
                    "This is a call from Acme.",
                    "This is a test page. Nothing is wrong.",
                    "This tests how Acme pages you for an alert of severity High.",
                    "To acknowledge this test page, press 1.",
                    "You did not press a key, so this test page is not acknowledged. Good bye.",
                    "That key does nothing, so this test page is not acknowledged. Good bye.",
                    "You have acknowledged this test page. It works. Good bye",
                ],
            ),
            (
                "de",
                TestedKind::Incident,
                [
                    "Dies ist ein Anruf von Acme.",
                    "Dies ist eine Test-Alarmierung. Alles in Ordnung.",
                    "Damit wird getestet, wie Acme Sie bei einem Vorfall mit dem Schweregrad Critical alarmiert.",
                    "Um diese Test-Alarmierung zu bestätigen, drücken Sie 1.",
                    "Sie haben keine Taste gedrückt, daher ist diese Test-Alarmierung nicht bestätigt. Auf Wiederhören.",
                    "Diese Taste hat keine Funktion, daher ist diese Test-Alarmierung nicht bestätigt. Auf Wiederhören.",
                    "Sie haben diese Test-Alarmierung bestätigt. Es funktioniert. Auf Wiederhören",
                ],
            ),
        ] {
            let call = test_of(language, kind, &nobody).call();
            let sentences = &call.sentences;
            let said = [
                &sentences[0].text,
                &sentences[1].text,
                &sentences[2].text,
                &call.question,
                &call.no_key,
                &call.wrong_key,
                &call.answered,
            ];
            assert_eq!(said, says.each_ref());
            let again: Vec<bool> = sentences.iter().map(|s| s.is_repeated).collect();
            assert_eq!(again, [false, true, true]);
            let after: Vec<bool> = sentences.iter().map(|s| s.is_after_question).collect();
            assert_eq!(after, [false, false, true]);
        }
    }
}
