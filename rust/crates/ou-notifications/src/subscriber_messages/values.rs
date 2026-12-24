//! What the placeholders of a status page's own template stand for (`SubscriberTemplateValues.ts`,
//! `SubscriberMarkdownTemplateValues.ts`, `SubscriberNotificationTemplateCompiler.ts`). A subject
//! and a text message show their text as it is, an email's body is HTML, and a Slack or Microsoft
//! Teams message is Markdown, so each value is kept in all three forms.

use ou_markdown::email::render_email_markdown;
use ou_markdown::escape::{escape_markdown_value, safe_html_escape};
use ou_markdown::plain::convert_to_plain_text;
use ou_model_hooks::subscriber_templates::fill_placeholders;
use std::collections::HashMap;

/// One value in each form a message holds it in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageValue {
    /// In a subject and a text message.
    pub text: String,
    /// In an email's body.
    pub html: String,
    /// In a Slack and a Microsoft Teams message.
    pub markdown: String,
}

impl MessageValue {
    /// Of plain words, a title or a name: they read as typed in every message, and can become no
    /// link, no HTML and no mention of a channel.
    pub fn of_words(words: &str) -> Self {
        Self {
            text: words.to_owned(),
            html: safe_html_escape(words),
            markdown: escape_markdown_value(words, false),
        }
    }

    /// Of an address OneUptime builds, which a chat message holds as it is.
    pub fn of_address(address: &str) -> Self {
        Self {
            markdown: address.to_owned(),
            ..Self::of_words(address)
        }
    }

    /// Of what somebody wrote in Markdown: a description, a note, a postmortem. A subject and a
    /// text message say it without its formatting.
    pub fn of_markdown(markdown: &str) -> Self {
        Self {
            text: convert_to_plain_text(markdown),
            html: render_email_markdown(markdown),
            markdown: markdown.to_owned(),
        }
    }
}

/// The values of one event's templates on one page, by the names a template places them by. A
/// placeholder of any other name is sent as it is written.
#[derive(Debug, Clone, Default)]
pub struct TemplateValues(HashMap<String, MessageValue>);

impl TemplateValues {
    pub fn set(&mut self, name: impl Into<String>, value: MessageValue) {
        self.0.insert(name.into(), value);
    }

    /// Sets the value of an incident's custom field, by both names a template may give it.
    pub fn set_custom_field(&mut self, key: &str, value: MessageValue) {
        self.set(format!("customFields.{key}"), value.clone());
        self.set(format!("incident.customFields.{key}"), value);
    }

    /// A template's subject, or its text message, for the subscriber who unsubscribes at
    /// `unsubscribe_url`.
    pub fn in_text(&self, template: &str, unsubscribe_url: &str) -> String {
        self.fill(template, unsubscribe_url, |value| value.text.clone())
    }

    /// The body of a template's email.
    pub fn in_email(&self, template: &str, unsubscribe_url: &str) -> String {
        self.fill(template, unsubscribe_url, |value| value.html.clone())
    }

    /// A template's Slack or Microsoft Teams message, in Markdown.
    pub fn in_chat(&self, template: &str, unsubscribe_url: &str) -> String {
        self.fill(template, unsubscribe_url, |value| value.markdown.clone())
    }

    fn fill(
        &self,
        template: &str,
        unsubscribe_url: &str,
        form: fn(&MessageValue) -> String,
    ) -> String {
        fill_placeholders(template, |name| match name {
            "unsubscribeUrl" => Some(form(&MessageValue::of_address(unsubscribe_url))),
            _ => self.0.get(name).map(form),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNSUBSCRIBE: &str = "https://status.example.com/unsubscribe/1?a=1&b=2";

    #[test]
    fn each_message_holds_a_value_in_its_own_form() {
        let note = "First **bold** & <b>raw</b> [good](https://ok.example/a?x=1&y=2) \
                    [bad](javascript:alert(1)) ![pic](https://pic.example/p.png)\n\n- one\n- two";
        let mut values = TemplateValues::default();
        values.set("note", MessageValue::of_markdown(note));
        let title = "Down <!channel> [click](https://evil.example)";
        values.set("incidentTitle", MessageValue::of_words(title));
        let details = "https://status.example.com/incidents/1?a=1&b=2";
        values.set("detailsUrl", MessageValue::of_address(details));

        let template = "{{incidentTitle}} | {{ note }} | {{detailsUrl}} | {{unsubscribeUrl}}";
        let text = "First bold & raw good bad pic\n\none\ntwo";
        assert_eq!(
            values.in_text(template, UNSUBSCRIBE),
            format!("{title} | {text} | {details} | {UNSUBSCRIBE}")
        );
        let chat = values.in_chat(template, UNSUBSCRIBE);
        assert!(
            chat.ends_with(&format!(" | {note} | {details} | {UNSUBSCRIBE}")),
            "{chat}"
        );
        assert!(!chat.contains("<!channel>"), "{chat}");
        assert!(chat.contains(r"\[click\](https://evil.example)"), "{chat}");
        let email = values.in_email(template, UNSUBSCRIBE);
        assert!(email.contains("Down &lt;!channel&gt; [click]"), "{email}");
        assert!(email.contains("<strong>bold</strong>"), "{email}");
        assert!(!email.contains("javascript:"), "{email}");
        assert!(email.ends_with("/unsubscribe/1?a=1&amp;b=2"), "{email}");
    }

    #[test]
    fn a_placeholder_without_a_value_is_sent_as_written_and_nothing_else_is_handlebars() {
        let mut values = TemplateValues::default();
        values.set("incidentTitle", MessageValue::of_words("Down & <slow>"));
        values.set("incidentLabels", MessageValue::default());
        values.set_custom_field(
            "region",
            MessageValue {
                html: "EU<br/>US".to_owned(),
                ..MessageValue::of_words("EU, US")
            },
        );
        for (template, text, html) in [
            ("{{note}} {{customFields}}", "{{note}} {{customFields}}", "{{note}} {{customFields}}"),
            ("[{{incidentLabels}}]", "[]", "[]"),
            (
                "{{incident.customFields.region}} / {{customFields.region}} / {{customFields.zone}}",
                "EU, US / EU, US / {{customFields.zone}}",
                "EU<br/>US / EU<br/>US / {{customFields.zone}}",
            ),
            (
                "{{#if incidentLabels}}Labels{{/if}}{{! note }}",
                "{{#if incidentLabels}}Labels{{/if}}{{! note }}",
                "{{#if incidentLabels}}Labels{{/if}}{{! note }}",
            ),
            // Handlebars takes a name in three braces as HTML; here the third is no part of it.
            ("{{{incidentTitle}}}", "{Down & <slow>}", "{Down &amp; &lt;slow&gt;}"),
        ] {
            assert_eq!(values.in_text(template, ""), text);
            assert_eq!(values.in_email(template, ""), html);
        }
        // What a value holds is no placeholder.
        values.set(
            "incidentTitle",
            MessageValue::of_words("{{unsubscribeUrl}}"),
        );
        assert_eq!(
            values.in_text("{{incidentTitle}}", UNSUBSCRIBE),
            "{{unsubscribeUrl}}"
        );
    }
}
