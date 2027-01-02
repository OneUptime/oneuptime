//! "Preview notification" and "Send test to me" for the emails a status page's subscribers get
//! about an incident: one that is being declared, or a public note that is being written on one
//! (Node's `Notification/API/SubscriberNotificationPreview.ts` and
//! `SubscriberNotificationPreviewBuilder`).
//!
//! What is shown is what is sent. The emails are written as the job that sends them writes them
//! ([`email`]), and rendered by the mail service that sends them. A preview sends nothing, and
//! changes nothing about the incident.
//!
//! What it tells is bounded. Whoever may see an incident's audience may ask; an incident that
//! exists is read with their own permissions, and one that is being declared names only the
//! monitors they could declare it with; and of the status pages that are told, those they may
//! not read are neither shown nor named, only counted. No subscriber's address leaves the
//! server, and a test goes to whoever asks for it and to nobody else.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::page_addresses::PageAddresses;
use ou_db_pg::{DbError, PgService};
use ou_wire::ExceptionCode;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use self::audience::{check_may_see, Audience, NothingSent, Reach, ToldPage};
use self::email::{PageEmail, TemplateChoice, Writer};
use self::incident::{Incident, Note};
use self::request::PreviewRequest;
use crate::email_log::EmailAbout;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::router::answers;
use crate::router::auth::{
    require_subscriber_preview_caller, ProjectMember, SubscriberPreviewAction,
};
use crate::router::stores::NotificationDataStore;
use crate::router::NotificationRouterState;

mod audience;
mod custom_fields;
mod email;
mod incident;
mod request;
mod status_page;

pub(crate) use audience::subscribers_told;

/// How long a test waits for the mail server, so that a wrong host does not hang.
const TEST_EMAIL_TIMEOUT: Duration = Duration::from_secs(10);

const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it has no status pages.";

/// `POST /subscriber-notification-preview/preview`: the email each status page's subscribers
/// would get, and who they are in numbers.
pub(crate) async fn handle_subscriber_preview(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let shown = async {
        let body = answers::express_body(&headers, &raw, &request_id)?;
        let action = SubscriberPreviewAction::Show;
        let asked = Asked::new(&state, &headers, &body, action, &request_id).await?;
        let request = PreviewRequest::read(&body).map_err(|reason| asked.refuse(&reason))?;
        let notification = asked.notification(&request, None).await;
        let notification = notification.map_err(|error| asked.failed(&error))?;
        asked.show(&request, notification).await
    };
    shown.await.unwrap_or_else(|refused| refused)
}

/// `POST /subscriber-notification-preview/send-test`: sends one status page's email to whoever
/// asks, at their own address.
pub(crate) async fn handle_subscriber_preview_send_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let sent = async {
        let body = answers::express_body(&headers, &raw, &request_id)?;
        let action = SubscriberPreviewAction::SendTest;
        let asked = Asked::new(&state, &headers, &body, action, &request_id).await?;
        let (request, page_id) =
            PreviewRequest::read_test(&body).map_err(|reason| asked.refuse(&reason))?;
        let to_email = asked.own_address().await?;
        let notification = asked.notification(&request, Some(page_id)).await;
        let notification = notification.map_err(|error| asked.failed(&error))?;
        if let Some(reason) = notification.nothing_sent {
            return Err(asked.refuse(reason.sentence()));
        }
        let Some((page, email)) = notification.emails.into_iter().next() else {
            return Err(asked.refuse(
                "This status page would not be sent this notification, or you do not have access to it.",
            ));
        };
        asked.send_test(&page, email, &to_email).await?;
        Ok((StatusCode::OK, Json(json!({ "sentTo": to_email }))).into_response())
    };
    sent.await.unwrap_or_else(|refused| refused)
}

/// The answer to a preview (`SubscriberNotificationPreviewResult`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Preview {
    event: &'static str,
    nothing_sent_reason: Option<NothingSent>,
    status_pages: Vec<PreviewedPage>,
    audience: Audience,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewedPage {
    #[serde(flatten)]
    page: ToldPage,
    subject: String,
    html: String,
    template_choice: TemplateChoice,
}

/// What a notification comes to.
struct Notification {
    /// Why nobody is sent anything, when nobody is.
    nothing_sent: Option<NothingSent>,
    audience: Audience,
    /// The email of each page that is told and that the caller may read, by its name.
    emails: Vec<(ToldPage, PageEmail)>,
}

/// A request about a notification, past the check of who asks.
struct Asked<'a> {
    state: &'a NotificationRouterState,
    store: &'a dyn NotificationDataStore,
    pool: &'a PgPool,
    service: &'a PgService,
    caller: ProjectMember,
    request_id: &'a str,
}

impl<'a> Asked<'a> {
    async fn new(
        state: &'a NotificationRouterState,
        headers: &HeaderMap,
        body: &Value,
        action: SubscriberPreviewAction,
        request_id: &'a str,
    ) -> Result<Self, Response> {
        let body = body.as_object();
        let caller =
            require_subscriber_preview_caller(state, headers, body, action, request_id).await?;
        let store = state.data_store.as_deref();
        let database = store.and_then(|store| Some((store, store.pg_pool()?, store.pg_service()?)));
        let (store, pool, service) = database.ok_or_else(|| {
            answers::exception_answer(ExceptionCode::ServerException, NO_POSTGRES, request_id)
        })?;
        Ok(Self {
            state,
            store,
            pool,
            service,
            caller,
            request_id,
        })
    }

    /// A refusal the person reads (`throw new BadDataException`).
    fn refuse(&self, reason: &str) -> Response {
        answers::exception_answer(ExceptionCode::BadDataException, reason, self.request_id)
    }

    fn failed(&self, error: &DbError) -> Response {
        answers::db_error_answer(error, self.request_id)
    }

    fn mail(&self) -> Result<&MailService, DbError> {
        self.state
            .mail_service
            .as_deref()
            .ok_or_else(|| DbError::BadData("The mail service is not set up.".to_owned()))
    }

    /// Works out what `request` comes to, with the email of every page told, or that of `only`.
    async fn notification(
        &self,
        request: &PreviewRequest,
        only: Option<Uuid>,
    ) -> Result<Notification, DbError> {
        let (pool, service) = (self.pool, self.service);
        let (project_id, props) = (self.caller.project_id, &self.caller.props);
        check_may_see(props, project_id)?;

        // Nothing of an incident that exists is read before the caller is found to read it, nor of
        // the monitors of one that is being declared, whose custom fields it takes over.
        let (declared, reach, quiet) = match request {
            PreviewRequest::IncidentCreated(draft) => {
                let reach = Reach::of_draft(pool, service, project_id, props, draft).await?;
                let incident = Incident::of_draft(pool, service, project_id, props, draft).await?;
                let quiet = if draft.is_private {
                    Some(NothingSent::PrivateIncident)
                } else if draft.is_notifying {
                    None
                } else {
                    Some(NothingSent::NotifyOff)
                };
                (Some(incident), reach, quiet)
            }
            PreviewRequest::PublicNoteCreated(note) => {
                let id = note.incident_id;
                let reach = Reach::of_incident(pool, service, project_id, props, id).await?;
                (None, reach, None)
            }
        };
        let (audience, pages) = Audience::of(&reach, pool, service, project_id, props).await?;
        let nothing_sent = audience.nothing_sent(quiet);
        let mut emails = Vec::new();
        if nothing_sent.is_none() {
            let incident = match (declared, request) {
                (None, PreviewRequest::PublicNoteCreated(note)) => Incident {
                    note: Some(Note {
                        text: note.text.clone(),
                        posted_at: note.posted_at.unwrap_or_else(Utc::now),
                    }),
                    ..Incident::stored(pool, project_id, note.incident_id).await?
                },
                (declared, _) => declared.unwrap_or_default(),
            };
            let titles: Vec<&str> = pages.iter().map(|page| page.title.as_str()).collect();
            let addresses = PageAddresses::new(
                self.state.twilio_public_base_url.trim(),
                self.state.issues_free_custom_domain_certificates,
            );
            let writer = Writer {
                pool,
                mail: self.mail()?,
                addresses: &addresses,
                project_id,
                incident: &incident,
                affected_status_pages: &titles.join(", "),
            };
            let told = audience.status_pages.iter();
            for told in told.filter(|told| only.is_none_or(|only| only == told.status_page_id)) {
                if let Some(page) = pages.iter().find(|page| page.id == told.status_page_id) {
                    emails.push((told.clone(), writer.email_of(page).await?));
                }
            }
        }
        Ok(Notification {
            nothing_sent,
            audience,
            emails,
        })
    }

    /// Answers with the emails as the mail service renders them. They are read once: neither a
    /// browser nor a proxy keeps them.
    async fn show(
        &self,
        request: &PreviewRequest,
        notification: Notification,
    ) -> Result<Response, Response> {
        let mut status_pages = Vec::with_capacity(notification.emails.len());
        for (page, email) in notification.emails {
            let mail = self.mail().map_err(|error| self.failed(&error))?;
            let rendered = mail.render(&email.envelope).await.map_err(|error| {
                let request_id = self.request_id;
                tracing::error!(request_id, %error, "a subscriber's email did not render");
                answers::unexplained_answer(request_id)
            })?;
            status_pages.push(PreviewedPage {
                page,
                subject: rendered.subject,
                html: rendered.body,
                template_choice: email.template_choice,
            });
        }
        let headers = [
            (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
            (header::PRAGMA, "no-cache"),
            (header::EXPIRES, "0"),
        ];
        let preview = Preview {
            event: request.event(),
            nothing_sent_reason: notification.nothing_sent,
            status_pages,
            audience: notification.audience,
        };
        Ok((StatusCode::OK, headers, Json(preview)).into_response())
    }

    /// Where a test goes: the address of whoever asks, once they proved that it is theirs. A
    /// request names none, so a test reaches nobody else's inbox.
    async fn own_address(&self) -> Result<String, Response> {
        let user = self.store.find_user_contact(&self.caller.user_id).await;
        let user = user.map_err(|error| self.failed(&error))?;
        let (address, is_verified) = user
            .and_then(|user| Some((user.email?, user.is_email_verified)))
            .filter(|(address, _)| !address.trim().is_empty())
            .ok_or_else(|| {
                self.refuse("Your account has no email address to send a test email to.")
            })?;
        if !is_verified {
            return Err(self.refuse(
                "Verify your account's email address before sending yourself a test email.",
            ));
        }
        Ok(address)
    }

    /// Sends `email`, marked as a test, through the page's own mail server when it has one, so
    /// that the test shows whether the page's mail settings work.
    async fn send_test(
        &self,
        page: &ToldPage,
        email: PageEmail,
        to_email: &str,
    ) -> Result<(), Response> {
        let mut envelope = email.envelope;
        envelope.subject = format!("[Test] {}", envelope.subject);
        let outgoing = OutgoingEmail {
            to_email: to_email.to_owned(),
            envelope,
            ..OutgoingEmail::default()
        };
        let sent = match email.server {
            Ok(email_server) => {
                let options = EmailSendOptions {
                    project_id: Some(self.caller.project_id.to_string()),
                    email_server,
                    timeout: Some(TEST_EMAIL_TIMEOUT),
                    about: EmailAbout {
                        status_page_id: Some(page.status_page_id.to_string()),
                        user_id: Some(self.caller.user_id.clone()),
                        ..EmailAbout::default()
                    },
                };
                let mail = self.mail().map_err(|error| self.failed(&error))?;
                mail.send(&outgoing, &options).await
            }
            Err(unusable) => Err(unusable),
        };
        sent.map_err(|error| match error {
            EmailSendError::Store(error) => self.failed(&error),
            error => {
                let request_id = self.request_id;
                tracing::warn!(request_id, %error, "a test of a subscriber's email was not sent");
                let mut reason = error.to_string();
                if reason.is_empty() {
                    reason = "the mail server did not accept it.".to_owned();
                }
                self.refuse(&format!("The test email could not be sent: {reason}"))
            }
        })
    }
}

/// A statement of the preview that failed: what the database said is for the server's log alone.
fn database(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}
