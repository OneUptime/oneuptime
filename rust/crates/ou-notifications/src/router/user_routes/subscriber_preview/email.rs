//! The email a status page's subscribers get about an incident, written as the job that sends it
//! writes it (`ou-workers`, `status_page_subscribers`: `pages.rs`, `own_email.rs`,
//! `event_on_page.rs`).
//!
//! It is OneUptime's own email, a Handlebars template of `templates/`, or the page's own
//! template, which is no Handlebars: only the names of its event's values are filled in.
//!
//! A subscriber gets it in their own language. A preview has no subscriber, so it is in the
//! page's, and its link to unsubscribe names nobody.

use ou_db_pg::page_addresses::PageAddresses;
use ou_db_pg::DbError;
use ou_i18n::ServerTranslator;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::custom_fields::server_date;
use super::database;
use super::incident::Incident;
use super::status_page::StatusPage;
use crate::email_color::template_variables;
use crate::email_preheader;
use crate::email_service::{EmailSendError, MailService};
use crate::email_settings::EmailServer;
use crate::email_templates::EmailEnvelope;
use crate::subscriber_messages::{
    state_heading, subscriber_email_footer, DefaultNames, MessageValue, SubscriberEmail,
    TemplateValues,
};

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
    /// Where the pages are read.
    pub(super) addresses: &'a PageAddresses,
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

        let template_name = template.as_ref().map(|template| template.name.clone());
        let is_own = reason == TemplateChoiceReason::CustomTemplate;
        let email = match self.incident.note {
            None => SubscriberEmail::IncidentCreated,
            Some(_) => SubscriberEmail::IncidentNote,
        };
        let subject = email.subject(&self.incident.title, None, is_own, &translator);
        let envelope = match template.filter(|_| is_own) {
            Some(template) => {
                let values = self.template_values(page, &links, &translator);
                let body = values.in_email(&template.body, &links.unsubscribe);
                EmailEnvelope {
                    subject: if template.subject.trim().is_empty() {
                        subject
                    } else {
                        values.in_text(&template.subject, &links.unsubscribe)
                    },
                    is_subject_literal: true,
                    template_type: Some("BlankTemplate.hbs".to_owned()),
                    vars: Map::from_iter([("body".to_owned(), json!(body))]),
                    ..EmailEnvelope::default()
                }
            }
            None => EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some(self.template_file().to_owned()),
                vars: self.values(page, &links, &translator),
                language: Some(page.language.clone()).filter(|language| language != "en"),
                ..EmailEnvelope::default()
            },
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

    /// The incident's severity as a message says it.
    fn severity(&self, translator: &ServerTranslator) -> String {
        match self.incident.severity.name.as_str() {
            "" => " - ".to_owned(),
            name => DefaultNames::IncidentSeverities.in_language(name, translator),
        }
    }

    /// What OneUptime's own email is filled with.
    fn values(
        &self,
        page: &StatusPage,
        links: &Links,
        translator: &ServerTranslator,
    ) -> Map<String, Value> {
        let incident = self.incident;
        let severity = self.severity(translator);
        let (told, markdown) = match &incident.note {
            None => ("incidentDescription", &incident.description),
            Some(note) => ("note", &note.text),
        };
        let words = MessageValue::of_markdown(markdown);
        let over = incident.over.as_ref().map(|state| {
            let name = DefaultNames::IncidentStates.in_language(&state.name, translator);
            (name, state.color.as_str())
        });
        let preheader = email_preheader::build([
            over.as_ref().map(|(state, _)| state.as_str()),
            Some(severity.as_str()),
            Some(&page.resources.text),
            Some(&words.text),
            Some(&page.title),
        ]);
        let footer = subscriber_email_footer(page.custom_footer.as_deref(), translator);
        let mut values = Map::new();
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
            ("subscriberEmailNotificationFooterText", &footer),
            ("preheader", &preheader),
            ("incidentTitle", &incident.title),
            ("incidentSeverity", &severity),
            ("resourcesAffected", &page.resources.html),
            (told, &words.html),
        ] {
            values.insert(name.to_owned(), json!(value));
        }
        for (name, color) in template_variables("incidentSeverity", Some(&incident.severity.color))
        {
            values.insert(name, json!(color));
        }
        if let Some((state, color)) = over {
            let title = state_heading(&page.resources, &state, translator);
            values.insert("emailTitle".to_owned(), json!(title));
            for (name, color) in template_variables("incidentState", Some(color)) {
                values.insert(name, json!(color));
            }
            values.insert("incidentState".to_owned(), json!(state));
        }
        let rows = incident.custom_fields.rows(&page.timezones);
        if !rows.is_empty() {
            values.insert("customFieldRows".to_owned(), Value::Array(rows));
        }
        values
    }

    /// What a page's own template is filled with: the names this event offers one.
    fn template_values(
        &self,
        page: &StatusPage,
        links: &Links,
        translator: &ServerTranslator,
    ) -> TemplateValues {
        let incident = self.incident;
        let mut values = TemplateValues::default();
        values.set("statusPageUrl", MessageValue::of_address(&links.page));
        values.set("detailsUrl", MessageValue::of_address(&links.details));
        values.set("resourcesAffected", page.resources.in_template());
        for (name, words) in [
            ("statusPageName", page.title.as_str()),
            ("incidentTitle", &incident.title),
            ("incidentSeverity", &self.severity(translator)),
            ("incidentLabels", &incident.labels.join(", ")),
            ("affectedStatusPages", self.affected_status_pages),
        ] {
            values.set(name, MessageValue::of_words(words));
        }
        if let Some(note) = &incident.note {
            let state = DefaultNames::IncidentStates.in_language(&incident.state, translator);
            values.set("incidentState", MessageValue::of_words(&state));
            let posted_at = server_date(note.posted_at, translator.language());
            values.set("postedAt", MessageValue::of_words(&posted_at));
            values.set("note", MessageValue::of_markdown(&note.text));
        } else {
            let description = MessageValue::of_markdown(&incident.description);
            values.set("incidentDescription", description);
        }
        incident
            .custom_fields
            .set_in(&mut values, &page.timezones, translator);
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
        let addresses = writer.addresses;
        let url = addresses.of_status_page(writer.pool, page.id).await;
        let url = url.map_err(database)?;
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
                let installation = addresses.installation();
                format!("{installation}/status-page-api/logo/{}", page.id)
            } else {
                String::new()
            },
            page: url,
        })
    }
}
