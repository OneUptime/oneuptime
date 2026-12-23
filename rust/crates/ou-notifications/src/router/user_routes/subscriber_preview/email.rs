//! The email a status page's subscribers get about an incident, written as the job that sends it
//! writes it (`ou-workers`, `status_page_subscribers/delivery.rs`: `load_page_templates`,
//! `build_event_template_vars`, `build_localized_default_copy`, `deliver_subscriber_email`).
//!
//! It is OneUptime's own email, a Handlebars template of `templates/`, or the page's own
//! template. That one is no Handlebars: each `{{name}}` of a value is replaced by it, escaped
//! unless it is HTML already, and everything else is sent as it is written.
//!
//! A subscriber gets it in their own language. A preview has no subscriber, so it is in the
//! page's, and its link to unsubscribe names nobody.

use ou_db_pg::DbError;
use ou_i18n::ServerTranslator;
use ou_markdown::email::render_email_markdown;
use ou_markdown::escape::safe_html_escape;
use ou_model_hooks::subscriber_templates::{fill_placeholders, is_custom_field_variable};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::custom_fields::server_date;
use super::database;
use super::incident::Incident;
use super::status_page::StatusPage;
use crate::email_color::{parse_color, shade_paired_text_colors};
use crate::email_service::{EmailSendError, MailService};
use crate::email_settings::EmailServer;
use crate::email_templates::EmailEnvelope;

/// The page's own template for an email: the newest of those linked to it.
const TEMPLATE: &str = r#"SELECT t."templateName", COALESCE(t."emailSubject", ''), t."templateBody"
    FROM "StatusPageSubscriberNotificationTemplateStatusPage" linked
    JOIN "StatusPageSubscriberNotificationTemplate" t
      ON t."_id" = linked."statusPageSubscriberNotificationTemplateId"
     AND t."projectId" = $1
     AND t."deletedAt" IS NULL
    WHERE linked."projectId" = $1
      AND linked."statusPageId" = $2
      AND linked."deletedAt" IS NULL
      AND t."eventType" = $3
      AND t."notificationMethod" = 'Email'
    ORDER BY t."createdAt" DESC
    LIMIT 1"#;

/// The values of a page's own template that are HTML already; so are the custom fields'.
const HTML_VALUES: &[&str] = &[
    "resourcesAffected",
    "incidentDescription",
    "postmortemNote",
    "incidentPostmortem",
    "note",
    "postedNote",
    "postedAt",
    "subscriberEmailNotificationFooterText",
];

/// Which of the two templates a page's subscribers get, and why
/// (`SubscriberEmailTemplateChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TemplateChoice {
    uses_custom_template: bool,
    reason: TemplateChoiceReason,
    /// The name of the page's own template, used or not.
    custom_template_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum TemplateChoiceReason {
    CustomTemplate,
    NoCustomTemplate,
    CustomTemplateNeedsCustomSmtp,
    CustomTemplateIsEmpty,
}

/// A page's email, before it is rendered.
#[derive(Debug)]
pub(super) struct PageEmail {
    pub(super) envelope: EmailEnvelope,
    pub(super) template_choice: TemplateChoice,
    /// The page's own mail server, when it names one that can be used, or why it cannot; none
    /// for a page that sends through this installation's.
    pub(super) server: Result<Option<EmailServer>, EmailSendError>,
}

/// What the emails about one incident are written from.
#[derive(Clone, Copy)]
pub(super) struct Writer<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) mail: &'a MailService,
    /// This installation's address.
    pub(super) base_url: &'a str,
    pub(super) project_id: Uuid,
    pub(super) incident: &'a Incident,
    /// The names of the pages told, as `{{affectedStatusPages}}` says them.
    pub(super) affected_status_pages: &'a str,
}

impl Writer<'_> {
    /// The email the subscribers of `page` get.
    pub(super) async fn email_of(&self, page: &StatusPage) -> Result<PageEmail, DbError> {
        let server = match page.smtp_config_id.map(|id| id.to_string()) {
            Some(id) => self.mail.project_smtp_config_server(&id).await,
            None => Ok(None),
        };
        if let Err(EmailSendError::Store(error)) = server {
            return Err(error);
        }
        let has_own_server = matches!(server, Ok(Some(_)));
        let (template, reason) = self.template_of(page, has_own_server).await?;
        let links = Links::of(self, page).await?;
        let translator = ServerTranslator::for_reader(Some(&page.language));
        let values = self.values(page, &links, &translator);
        let subject = self.subject(page, &translator);

        let template_name = template.as_ref().map(|template| template.name.clone());
        let is_own = reason == TemplateChoiceReason::CustomTemplate;
        let envelope = match template.filter(|_| is_own) {
            Some(template) => EmailEnvelope {
                subject: if template.subject.trim().is_empty() {
                    subject
                } else {
                    filled(&template.subject, &values.plain)
                },
                is_subject_literal: true,
                template_type: Some("BlankTemplate.hbs".to_owned()),
                vars: Map::from_iter([(
                    "body".to_owned(),
                    json!(filled_html(&template.body, &values.html)),
                )]),
                ..EmailEnvelope::default()
            },
            None => {
                let mut vars = values.html;
                shade_paired_text_colors(&mut vars);
                EmailEnvelope {
                    subject,
                    is_subject_literal: true,
                    template_type: Some(self.template_file().to_owned()),
                    vars,
                    language: Some(page.language.clone()).filter(|language| language != "en"),
                    ..EmailEnvelope::default()
                }
            }
        };
        Ok(PageEmail {
            envelope,
            template_choice: TemplateChoice {
                uses_custom_template: is_own,
                reason,
                custom_template_name: template_name.filter(|name| !name.is_empty()),
            },
            server,
        })
    }

    /// The page's own template for this email, and whether it is the one its subscribers get: it
    /// has to have a body, and the page a mail server of its own.
    async fn template_of(
        &self,
        page: &StatusPage,
        has_own_server: bool,
    ) -> Result<(Option<OwnTemplate>, TemplateChoiceReason), DbError> {
        let event = match self.incident.note {
            None => "Subscriber Incident Created",
            Some(_) => "Subscriber Incident Note Created",
        };
        let template: Option<(String, String, String)> = sqlx::query_as(TEMPLATE)
            .bind(self.project_id)
            .bind(page.id)
            .bind(event)
            .fetch_optional(self.pool)
            .await
            .map_err(database)?;
        let template = template.map(|(name, subject, body)| OwnTemplate {
            name,
            subject,
            body,
        });
        let reason = match &template {
            None => TemplateChoiceReason::NoCustomTemplate,
            Some(template) if template.body.trim().is_empty() => {
                TemplateChoiceReason::CustomTemplateIsEmpty
            }
            Some(_) if !has_own_server => TemplateChoiceReason::CustomTemplateNeedsCustomSmtp,
            Some(_) => TemplateChoiceReason::CustomTemplate,
        };
        Ok((template, reason))
    }

    /// OneUptime's own template for this email.
    const fn template_file(&self) -> &'static str {
        match self.incident.note {
            None => "SubscriberIncidentCreated.hbs",
            Some(_) => "SubscriberIncidentNoteCreated.hbs",
        }
    }

    /// The subject of OneUptime's own email, and of a page's own that has none.
    fn subject(&self, page: &StatusPage, translator: &ServerTranslator) -> String {
        let subject = match self.incident.note {
            None => "[Incident] {{title}}",
            Some(_) => "[Incident Update] {{title}}",
        };
        let subject = translator.translate_template(subject, &[("title", &self.incident.title)]);
        format!("{} - {subject}", page.title)
    }

    fn values(&self, page: &StatusPage, links: &Links, translator: &ServerTranslator) -> Values {
        let incident = self.incident;
        let note = incident.note.as_ref();
        let posted_at = note.map(|note| server_date(note.posted_at, translator.language()));
        let mut values = Values::default();
        for (name, value) in [
            ("statusPageName", page.title.as_str()),
            ("statusPageUrl", &links.page),
            ("detailsUrl", &links.details),
            ("unsubscribeUrl", &links.unsubscribe),
            ("logoUrl", &links.logo),
            (
                "isPublicStatusPage",
                if page.is_public { "true" } else { "false" },
            ),
            ("subscriberEmailNotificationFooterText", &page.footer),
            ("affectedStatusPages", self.affected_status_pages),
            ("preheader", &incident.title),
            ("emailTitle", &incident.title),
            ("incidentTitle", &incident.title),
            ("incidentNumber", &incident.number),
            ("incidentState", &incident.state.name),
            ("incidentSeverity", &incident.severity.name),
            ("incidentLabels", &incident.labels.join(", ")),
            ("postedAt", &posted_at.unwrap_or_default()),
        ] {
            values.set(name, value, value);
        }
        for (name, color) in [
            ("incidentState", &incident.state.color),
            ("incidentSeverity", &incident.severity.color),
        ] {
            if !color.is_empty() {
                let text_color = text_color_on(color);
                values.set(&format!("{name}Color"), color, color);
                values.set(&format!("{name}TextColor"), text_color, text_color);
            }
        }
        let resources = if page.resources.is_empty() {
            vec![translator.translate_text("None")]
        } else {
            page.resources.clone()
        };
        let escaped: Vec<String> = resources
            .iter()
            .map(|name| safe_html_escape(name))
            .collect();
        values.set(
            "resourcesAffected",
            &resources.join(", "),
            &escaped.join(", "),
        );
        let note = note.map_or("", |note| &note.text);
        for (names, markdown) in [
            (&["note", "postedNote"][..], note),
            (&["incidentDescription"], &incident.description),
            (
                &["postmortemNote", "incidentPostmortem"],
                &incident.postmortem,
            ),
        ] {
            let html = if markdown.trim().is_empty() {
                String::new()
            } else {
                render_email_markdown(markdown)
            };
            for name in names {
                values.set(name, markdown, &html);
            }
        }

        let rows = incident.custom_fields.rows(&page.timezones);
        if !rows.is_empty() {
            let rows = Value::Array(rows);
            values.html.insert("customFieldRows".to_owned(), rows);
        }
        let fields = incident
            .custom_fields
            .template_values(&page.timezones, translator);
        for (values, fields) in [
            (&mut values.plain, fields.plain),
            (&mut values.html, fields.html),
        ] {
            let fields = Value::Object(fields);
            values.insert("incident".to_owned(), json!({ "customFields": fields }));
            values.insert("customFields".to_owned(), fields);
        }
        values
    }
}

struct OwnTemplate {
    name: String,
    /// Empty for one that keeps to OneUptime's.
    subject: String,
    body: String,
}

/// Where a page's email leads.
struct Links {
    page: String,
    details: String,
    unsubscribe: String,
    /// Empty for a page with no logo.
    logo: String,
}

impl Links {
    async fn of(writer: &Writer<'_>, page: &StatusPage) -> Result<Self, DbError> {
        let url = page.url(writer.pool, writer.base_url).await?;
        Ok(Self {
            // An incident that is not declared yet has no page of its own.
            details: match writer.incident.id {
                Some(id) => format!("{url}/incidents/{id}"),
                None => url.clone(),
            },
            // A subscriber's own link carries their token: this one is of nobody, and the status
            // page answers it as one that is out of date.
            unsubscribe: format!("{url}/unsubscribe/preview"),
            logo: if page.has_logo {
                let base_url = writer.base_url.trim_end_matches('/');
                format!("{base_url}/status-page-api/logo/{}", page.id)
            } else {
                String::new()
            },
            page: url,
        })
    }
}

/// What the names in a template stand for: as text, for a subject, and as an email's body has it.
#[derive(Debug, Default)]
struct Values {
    plain: Map<String, Value>,
    html: Map<String, Value>,
}

impl Values {
    fn set(&mut self, name: &str, plain: &str, html: &str) {
        self.plain.insert(name.to_owned(), json!(plain));
        self.html.insert(name.to_owned(), json!(html));
    }
}

/// What `name` stands for: a custom field is found by its path, `incident.customFields.<key>`.
fn value_of<'a>(values: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    let value = values.get(name).or_else(|| {
        let mut path = name.split('.');
        let first = values.get(path.next()?)?;
        path.try_fold(first, |value, step| value.get(step))
    });
    value?.as_str()
}

/// A page's own subject with its values in it.
fn filled(template: &str, values: &Map<String, Value>) -> String {
    fill_placeholders(template, |name| value_of(values, name).map(str::to_owned))
}

/// A page's own body with its values in it, those that are text escaped.
fn filled_html(template: &str, values: &Map<String, Value>) -> String {
    fill_placeholders(template, |name| {
        let value = value_of(values, name)?;
        Some(
            if HTML_VALUES.contains(&name) || is_custom_field_variable(name) {
                value.to_owned()
            } else {
                safe_html_escape(value)
            },
        )
    })
}

/// The colour of a text that stands on `color`, as a template of a page's own is given it; black
/// on a light one, white on any other, and on what is no hex colour.
fn text_color_on(color: &str) -> &'static str {
    let digits = color.trim().trim_start_matches('#').len();
    let is_light = parse_color(color)
        .filter(|_| matches!(digits, 3 | 6))
        .is_some_and(|color| {
            let [red, green, blue] = [color.red, color.green, color.blue].map(f64::from);
            0.299 * red + 0.587 * green + 0.114 * blue > 186.0
        });
    if is_light {
        "#000000"
    } else {
        "#ffffff"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(of: Value) -> Map<String, Value> {
        of.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_pages_own_template_has_placeholders_and_nothing_else_of_handlebars() {
        let values = values(json!({
            "incidentTitle": "Checkout <b>down</b> & slow",
            "incidentDescription": "<p>We are <strong>on it</strong>.</p>",
            "detailsUrl": "https://status.example.com/?a=1&b=2",
            "incidentLabels": "",
            "incident": { "customFields": { "region": "EU<br/>US" } },
            "customFields": { "region": "EU<br/>US" },
            "customFieldRows": [{ "title": "Region" }],
        }));
        for (template, html) in [
            (
                "<h1>{{incidentTitle}}</h1>{{ incidentDescription }}",
                "<h1>Checkout &lt;b&gt;down&lt;/b&gt; &amp; slow</h1><p>We are <strong>on it</strong>.</p>",
            ),
            (
                r#"<a href="{{detailsUrl}}">Details</a>"#,
                r#"<a href="https://status.example.com/?a=1&amp;b=2">Details</a>"#,
            ),
            (
                "{{incident.customFields.region}} / {{customFields.region}}",
                "EU<br/>US / EU<br/>US",
            ),
            // One with no value is empty, and what is no name of a value is sent as written:
            // Handlebars' blocks and comments among them.
            ("[{{incidentLabels}}]", "[]"),
            (
                "{{#if incidentLabels}}Labels{{/if}}{{! note }}{{incidentOwner}}",
                "{{#if incidentLabels}}Labels{{/if}}{{! note }}{{incidentOwner}}",
            ),
            (
                "{{customFieldRows}}{{incident}}{{incident.customFields.zone}}",
                "{{customFieldRows}}{{incident}}{{incident.customFields.zone}}",
            ),
            // Handlebars takes a name in three braces as HTML; here the third is no part of it.
            (
                "{{{incidentTitle}}}",
                "{Checkout &lt;b&gt;down&lt;/b&gt; &amp; slow}",
            ),
        ] {
            assert_eq!(filled_html(template, &values), html, "{template}");
        }
        assert_eq!(
            filled("{{incidentTitle}} - {{detailsUrl}}", &values),
            "Checkout <b>down</b> & slow - https://status.example.com/?a=1&b=2"
        );
    }

    #[test]
    fn a_text_stands_out_from_the_colour_behind_it() {
        for (color, text) in [
            ("#ffffff", "#000000"),
            ("#FFF", "#000000"),
            (" ffd700 ", "#000000"),
            ("#1e293b", "#ffffff"),
            ("#bababa", "#ffffff"),
            ("#bbbbbb", "#000000"),
            // What is no colour of three or six digits.
            ("#ffffffff", "#ffffff"),
            ("#ggg", "#ffffff"),
            ("white", "#ffffff"),
            ("#éé", "#ffffff"),
        ] {
            assert_eq!(text_color_on(color), text, "{color}");
        }
    }
}
