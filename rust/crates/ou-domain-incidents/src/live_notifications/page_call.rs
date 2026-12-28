//! The call of a page. It is written once it is known who places it: whose account and voice that
//! is decides the language ([`CallWords`]).

use super::delivery::MethodDeliveryContext;
use super::page_facts::PageFacts;
use super::{DispatchTargetMethod, LiveNotificationDispatcher};
use crate::call_keypad::{sign_keypad_token, CallKeypadPrompt};
use crate::page_links::call_gather_input_url;
use crate::page_words::call::{names_value, CallMessage, PageCall};
use chrono::{DateTime, Utc};
use ou_i18n::DEFAULT_LANGUAGE;
use ou_markdown::convert_to_plain_text;
use ou_notifications::another_try::NotSent;
use ou_notifications::voice_sms::{CallSentence, CallWords, TwimlStep};
use serde_json::{json, Map};

/// How long a call waits for a key after its last word (`ON_CALL_PAGE_CALL_TIMEOUT_IN_SECONDS`).
const SECONDS_FOR_A_KEY: u32 = 10;

/// What a project wants said in place of a title, and what of the record is read only for that.
#[derive(Debug, Default)]
struct OwnMessage {
    template: String,
    resources: String,
    description: String,
}

/// The call of a page about no record: in English alone.
fn call_about_no_record(ctx: &MethodDeliveryContext<'_>) -> PageCall {
    let project = &ctx.content.project_name;
    let title = ctx.clean_title;
    let (question, answered) = if ctx.content.is_observer_page {
        (
            "Press 1 to mark this page as seen.",
            "Thank you. This page has been marked as seen. Good bye.",
        )
    } else {
        (
            "Press 1 to acknowledge, or press 2 to escalate.",
            "Thank you. This page has been acknowledged. Good bye.",
        )
    };
    PageCall {
        sentences: vec![CallSentence {
            text: format!("This is an on-call page from OneUptime for project {project}. {title}."),
            is_repeated: true,
            ..CallSentence::default()
        }],
        question: question.to_string(),
        no_key: "No input received. Good bye.".to_string(),
        wrong_key: "Invalid input. Good bye.".to_string(),
        answered: answered.to_string(),
        resolved: None,
    }
}

/// The page a call is about, and the server that a key pressed on the call is brought to.
pub(super) struct AnsweredBy<'a> {
    pub(super) base_url: &'a str,
    pub(super) notification: &'a str,
    pub(super) signing_key: &'a str,
    pub(super) now: DateTime<Utc>,
}

impl AnsweredBy<'_> {
    /// `call` as it is placed in `voice`: all it says but the question, and step by step. The
    /// address that is brought the key carries a token with what the keys answer. What 2 did,
    /// which escalates the page, is known only then.
    pub(super) fn a_key_on(&self, call: PageCall, voice: Option<&str>) -> (String, Vec<TwimlStep>) {
        let mut answers = Map::from_iter([
            ("1".to_string(), json!({ "sayMessage": call.answered })),
            (
                "default".to_string(),
                json!({ "sayMessage": call.wrong_key }),
            ),
        ]);
        if let Some(resolved) = &call.resolved {
            answers.insert("3".to_string(), json!({ "sayMessage": resolved }));
        }
        let prompt = CallKeypadPrompt {
            say_message: call.question.clone(),
            no_input_message: call.no_key.clone(),
            timeout_in_seconds: SECONDS_FOR_A_KEY,
        };
        let token = sign_keypad_token(
            self.signing_key,
            Some(self.notification),
            &answers,
            Some(&prompt),
            voice,
            self.now,
        );
        let token = token.unwrap_or_default();
        let said = CallSentence::in_one_text(&call.sentences);
        let steps = vec![
            TwimlStep::SayAndAsk {
                sentences: call.sentences,
                question: call.question,
                action_url: call_gather_input_url(self.base_url, self.notification, &token),
                timeout_seconds: SECONDS_FOR_A_KEY,
                no_input_message: call.no_key,
            },
            TwimlStep::Hangup,
        ];
        (said, steps)
    }
}

impl LiveNotificationDispatcher {
    pub(super) async fn deliver_call_page(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        target: &DispatchTargetMethod,
    ) -> Result<String, NotSent> {
        let own = match ctx.facts {
            Some(facts) => self.read_own_message(ctx, facts).await,
            None => OwnMessage::default(),
        };
        let answered_by = AnsweredBy {
            base_url: ctx.base_url,
            notification: &ctx.timeline_id_str,
            signing_key: ctx.signing_key,
            now: ctx.now,
        };
        let language = match (ctx.test, ctx.facts) {
            (Some(test), _) => test.language(),
            (None, Some(facts)) => facts.language(),
            (None, None) => DEFAULT_LANGUAGE,
        };
        let words = CallWords {
            language,
            write: &|translator, speaker| {
                let message = CallMessage {
                    template: &own.template,
                    severity: &ctx.content.severity_name,
                    state: &ctx.content.state_name,
                    resources: &own.resources,
                    description: &own.description,
                };
                let call = match (ctx.test, ctx.facts) {
                    (Some(test), _) => test.words_in(translator, ctx.content).call(),
                    (None, Some(facts)) => {
                        facts.call(ctx.content, translator, &message, speaker.takes_resolve_key)
                    }
                    (None, None) => call_about_no_record(ctx),
                };
                answered_by.a_key_on(call, speaker.voice)
            },
        };
        let out = ctx
            .channel_dispatcher
            .make_call_in_their_language(&target.destination, &words, &ctx.about)
            .await;
        out.result()
    }

    /// The Call Message of the page's project, with those of its values that no other message of
    /// a page needs. None of it holds the call up: without the message it says the title, and
    /// without a value it leaves out the sentence that names it.
    async fn read_own_message(
        &self,
        ctx: &MethodDeliveryContext<'_>,
        facts: &PageFacts,
    ) -> OwnMessage {
        let project_id = ctx.page.project_id;
        let read = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "callMessageTemplate" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await;
        let template = match read {
            Ok(template) => template.flatten().unwrap_or_default(),
            Err(error) => {
                tracing::warn!(%project_id, %error, "Could not read the Call Message of a project, whose call says the title.");
                return OwnMessage::default();
            }
        };
        let resources = if names_value(&template, "resourcesAffected") {
            self.read_resources(ctx.page, facts).await.unwrap_or_else(|error| {
                tracing::warn!(%project_id, %error, "Could not read the affected resources that the Call Message of a project names, whose call goes out without them.");
                String::new()
            })
        } else {
            String::new()
        };
        let description = if names_value(&template, "description") {
            convert_to_plain_text(&ctx.content.record_description)
        } else {
            String::new()
        };
        OwnMessage {
            template,
            resources,
            description,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_words::{AskedFor, PageWords};
    use crate::policy_runs::execute_pending::PendingRecordKind;
    use ou_i18n::ServerTranslator;
    use ou_notifications::voice_sms::{
        build_speech_attempts, build_twiml_for_call_with_speech, get_call_voice,
        get_call_voice_for_language,
    };

    /// Twilio takes no script of more than 4,000 characters, and the token for the keys is part
    /// of it: the longest texts are cut to that, never the question.
    #[test]
    fn a_call_says_which_keys_there_are_however_long_its_texts_are() -> Result<(), &'static str> {
        let title = "Checkout is down for customers in Europe ".repeat(5);
        let asked_for = AskedFor {
            by: "Alexandra ".repeat(8),
            policy: "Payments and card terminals ".repeat(4),
            message: "Please look at the checkout before the shops open. ".repeat(20),
            ..AskedFor::default()
        };
        let answered_by = AnsweredBy {
            base_url: "https://oneuptime.example.com",
            notification: "0b0b8b9e-5b0a-4f0e-9d6b-0d9a5c1c7e11",
            signing_key: "the key that keypads are signed with",
            now: Utc::now(),
        };
        let chosen = Some("Polly.Joanna-Neural");
        let languages = [
            "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN",
            "zh-TW", "hi", "ar",
        ];
        for language in languages {
            let voice = get_call_voice_for_language(get_call_voice(chosen), Some(language))
                .ok_or(language)?;
            for (kind, is_observer) in PendingRecordKind::ALL
                .into_iter()
                .flat_map(|kind| [(kind, false), (kind, true)])
            {
                let page = PageWords {
                    translator: ServerTranslator::plain(Some(language)),
                    kind,
                    number: "INC-1234",
                    title: &title,
                    project: "Acme Production Europe",
                    severity: "Critical",
                    again: None,
                    open_since: None,
                    asked_for: Some(&asked_for),
                    is_observer,
                };
                let call = page.call(&CallMessage::default());
                let (question, no_key) = (call.question.clone(), call.no_key.clone());
                let (_, steps) = answered_by.a_key_on(call, Some(voice.value));
                let speech = build_speech_attempts(language, chosen, &[]);
                let script = build_twiml_for_call_with_speech(&steps, &speech[0]);
                let length = script.encode_utf16().count();
                assert!(length <= 4_000, "{language}: {length} characters");
                assert!(script.contains(voice.value), "{language}: {script}");
                assert_eq!(script.matches(&question).count(), 2, "{language}: {script}");
                assert!(script.contains(&no_key), "{language}: {script}");
            }
        }
        Ok(())
    }
}
