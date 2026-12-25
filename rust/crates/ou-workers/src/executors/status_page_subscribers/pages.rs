//! The status pages a notification goes to, and what each of them sends it with. All of it is
//! read before anything is sent: when some of it cannot be read, the notification waits for the
//! next run, and nobody gets half of it, or OneUptime's own words in place of the page's.

use super::delivery_record::{LeftOutPages, PassedOver};
use super::{
    parse_allowed_domains, parse_subscriber_timezones, EventNotificationPayload, IncidentReach,
    LoadedStatusPage, SubscriberNotificationJobKind,
};
use crate::executors::support::ExecutorDeps;
use ou_db_pg::DbError;
use ou_model_hooks::subscriber_templates::{custom_field_key, placeholder_names};
use ou_notifications::email_service::{EmailSendError, MailService};
use ou_notifications::email_settings::EmailServer;
use ou_notifications::subscriber_messages::{
    affected_resources, sort_as_shown, AffectedResource, ResourcesInWords,
};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// What stands under a page's emails when it has no words of its own for it.
const FOOTER: &str = "You are receiving this email because you subscribed to status updates.";

/// What is read of a page, beside whether it shows what is sent.
const PAGE_COLUMNS: &str = r#"SELECT p."_id", p."name", p."pageTitle", p."isPublicStatusPage",
           p."logoFileId" IS NOT NULL AS "hasLogo",
           p."smtpConfigId", twilio."_id" AS "callSmsConfigId",
           p."sendSubscriberNotifications",
           p."allowSubscribersToChooseResources", p."allowSubscribersToChooseEventTypes",
           p."limitSubscribersToPrivateUsers", p."allowedSubscriberEmailDomains",
           p."subscriberTimezones", p."onlyShowScopedIncidents",
           COALESCE(p."defaultLanguage", 'en') AS "defaultLanguage",
           CASE WHEN p."enableCustomSubscriberEmailNotificationFooterText"
                THEN p."subscriberEmailNotificationFooterText" END AS "footer""#;

/// The address of each page's own domain, the ones with a certificate first.
const DOMAINS: &str = r#"SELECT DISTINCT ON ("statusPageId") "statusPageId", "fullDomain",
           COALESCE("isSslProvisioned", FALSE) OR COALESCE("isCustomCertificate", FALSE)
    FROM "StatusPageDomain"
    WHERE "statusPageId" = ANY($1::uuid[])
      AND "deletedAt" IS NULL
      AND (COALESCE("isSslProvisioned", FALSE)
           OR COALESCE("isCustomCertificate", FALSE)
           OR COALESCE("isCnameVerified", FALSE))
    ORDER BY "statusPageId",
             (COALESCE("isSslProvisioned", FALSE) OR COALESCE("isCustomCertificate", FALSE)) DESC,
             "createdAt" ASC"#;

/// The newest template of each page and channel for one event.
const TEMPLATES: &str = r#"SELECT DISTINCT ON (linked."statusPageId", t."notificationMethod")
           linked."statusPageId", t."notificationMethod", t."emailSubject", t."templateBody"
    FROM "StatusPageSubscriberNotificationTemplateStatusPage" linked
    JOIN "StatusPageSubscriberNotificationTemplate" t
      ON t."_id" = linked."statusPageSubscriberNotificationTemplateId"
     AND t."projectId" = $1
     AND t."deletedAt" IS NULL
    WHERE linked."projectId" = $1
      AND linked."statusPageId" = ANY($2::uuid[])
      AND linked."deletedAt" IS NULL
      AND t."eventType" = $3
    ORDER BY linked."statusPageId", t."notificationMethod", t."createdAt" DESC"#;

/// A page's own template of one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PageTemplate {
    /// Of an email, when it names one.
    pub(super) subject: Option<String>,
    pub(super) body: String,
}

impl PageTemplate {
    /// The incident's custom fields that its body places, by their keys.
    pub(super) fn fields_in_body(&self) -> BTreeSet<String> {
        Self::fields_in(&[Some(&self.body)])
    }

    /// Those that its subject or its body places.
    pub(super) fn placed_fields(&self) -> BTreeSet<String> {
        Self::fields_in(&[self.subject.as_deref(), Some(&self.body)])
    }

    fn fields_in(texts: &[Option<&str>]) -> BTreeSet<String> {
        let names = placeholder_names(texts);
        let keys = names.iter().filter_map(|name| custom_field_key(name));
        keys.map(str::to_owned).collect()
    }
}

/// A page's own templates for one event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PageTemplates {
    pub(super) email: Option<PageTemplate>,
    pub(super) sms: Option<PageTemplate>,
    pub(super) slack: Option<PageTemplate>,
    pub(super) teams: Option<PageTemplate>,
}

/// What a page's emails go through.
#[derive(Debug, Clone, Default)]
pub(super) enum PageMailServer {
    #[default]
    Installation,
    Own(Box<EmailServer>),
    /// The page's own, which its settings do not let OneUptime use, and why. No email of the
    /// page goes out then: its subscribers know its own sender, not the installation's.
    Unusable(String),
}

/// What a page sends a notification with.
#[derive(Debug, Clone, Default)]
pub(super) struct PageSend {
    /// Its resources that the event affects.
    pub(super) resources: ResourcesInWords,
    pub(super) resource_ids: HashSet<Uuid>,
    /// Those its subscribers get in place of OneUptime's own messages.
    pub(super) templates: PageTemplates,
    pub(super) mail_server: PageMailServer,
}

#[derive(Debug, Clone)]
pub(super) struct PreparedPage {
    pub(super) page: LoadedStatusPage,
    pub(super) send: Result<PageSend, PassedOver>,
}

/// The pages of one notification, in the order they are told.
#[derive(Debug, Clone, Default)]
pub(super) struct PreparedSend {
    pub(super) pages: Vec<PreparedPage>,
    pub(super) left_out: LeftOutPages,
    /// Email and SMS go once per address across the pages: an incident of it is limited to
    /// status pages.
    pub(super) is_once_per_address: bool,
    /// What `{{affectedStatusPages}}` says: the pages that show it, by the names their visitors
    /// know them by.
    pub(super) affected_status_pages: String,
    pub(super) is_project_blocked: bool,
}

/// The pages of the notification `kind` about `payload`, with what each of them sends it with.
///
/// # Errors
///
/// When any of it cannot be read.
pub(super) async fn prepare_send(
    deps: &ExecutorDeps,
    kind: SubscriberNotificationJobKind,
    payload: &EventNotificationPayload,
) -> Result<PreparedSend, DbError> {
    let pool = &deps.pool;
    if is_project_blocked(pool, payload.project_id).await? {
        return Ok(PreparedSend {
            is_project_blocked: true,
            ..PreparedSend::default()
        });
    }
    let meta = kind.meta();
    let base_url = deps.public_base_url();
    let shown_by = meta.visibility_col;
    let ReachedPages {
        pages,
        left_out,
        is_scoped,
    } = match &payload.incident_reaches {
        Some(reaches) => {
            pages_of_incidents(pool, &base_url, payload.project_id, reaches, shown_by).await?
        }
        None => {
            let mut affected = affected_resources(pool, payload.project_id, &payload.monitor_ids)
                .await
                .map_err(database)?;
            let ids: &[Uuid] = payload.explicit_page_ids.as_deref().unwrap_or_default();
            let pages =
                load_status_pages(pool, &base_url, payload.project_id, ids, shown_by).await?;
            let pages = pages.into_iter().map(|page| {
                let resources = affected.remove(&page.id).unwrap_or_default();
                (page, resources)
            });
            ReachedPages {
                pages: pages.collect(),
                ..ReachedPages::default()
            }
        }
    };

    let mut names: Vec<&str> = Vec::new();
    for (page, _) in pages.iter().filter(|(page, _)| page.shows_event) {
        let name = page.name.trim();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    let affected_status_pages = names.join(", ");

    let is_told = |page: &LoadedStatusPage| passed_over(kind, payload, page).is_none();
    let told: Vec<Uuid> = pages
        .iter()
        .filter(|(page, _)| is_told(page))
        .map(|(page, _)| page.id)
        .collect();
    let event_type = meta.custom_template_event_type;
    let mut templates = load_page_templates(pool, payload.project_id, &told, event_type).await?;
    let mut mail_servers: HashMap<Uuid, PageMailServer> = HashMap::new();
    let mut prepared = Vec::with_capacity(pages.len());
    for (page, resources) in pages {
        if let Some(reason) = passed_over(kind, payload, &page) {
            prepared.push(PreparedPage {
                page,
                send: Err(reason),
            });
            continue;
        }
        let mail_server = match page.smtp_config_id {
            None => PageMailServer::Installation,
            Some(id) => match mail_servers.get(&id) {
                Some(server) => server.clone(),
                None => {
                    let server = page_mail_server(deps.mail_service.as_deref(), Some(id)).await?;
                    mail_servers.insert(id, server.clone());
                    server
                }
            },
        };
        let templates = templates.remove(&page.id).unwrap_or_default();
        prepared.push(PreparedPage {
            send: Ok(PageSend {
                resources: ResourcesInWords::of(&resources),
                resource_ids: resources.iter().map(|resource| resource.id).collect(),
                templates: templates.through_own_providers(&page, &mail_server),
                mail_server,
            }),
            page,
        });
    }
    Ok(PreparedSend {
        pages: prepared,
        left_out,
        is_once_per_address: is_scoped,
        affected_status_pages,
        is_project_blocked: false,
    })
}

/// Why `page` is sent nothing of this notification. `None` for one whose subscribers get it.
pub(super) fn passed_over(
    kind: SubscriberNotificationJobKind,
    payload: &EventNotificationPayload,
    page: &LoadedStatusPage,
) -> Option<PassedOver> {
    let id = page.id.to_string();
    if payload.already_notified_pages.contains(&id) {
        Some(PassedOver::AlreadyNotified)
    } else if !page.send_subscriber_notifications {
        Some(PassedOver::NotificationsOff)
    } else if !page.shows_event {
        Some(PassedOver::Hides(kind.subject().in_plural()))
    } else {
        None
    }
}

impl PageTemplates {
    /// Those a page's subscribers get. Its own email and SMS go only through its own mail server
    /// and its own Twilio: what a project writes there does not go out in the installation's
    /// name.
    pub(super) fn through_own_providers(
        self,
        page: &LoadedStatusPage,
        mail_server: &PageMailServer,
    ) -> Self {
        let has_own_mail_server = !matches!(mail_server, PageMailServer::Installation);
        Self {
            email: self.email.filter(|_| has_own_mail_server),
            sms: self.sms.filter(|_| page.call_sms_config_id.is_some()),
            ..self
        }
    }
}

/// The pages an event reaches.
#[derive(Debug, Default)]
pub(super) struct ReachedPages {
    /// Each with its resources that the event affects.
    pub(super) pages: Vec<(LoadedStatusPage, Vec<AffectedResource>)>,
    left_out: LeftOutPages,
    /// An incident of it is limited to status pages.
    is_scoped: bool,
}

/// The pages a set of incidents reaches (Node's `IncidentStatusPageScope.resolvePagesForReaches`).
/// Several incidents - an episode's - reach the union of what each one reaches, each through its
/// own scope:
///
/// - an incident not limited to pages reaches every page that lists one of its monitors
///   (directly or through a monitor group), except a page that only shows incidents limited to
///   it (`onlyShowScopedIncidents`);
/// - an incident limited to pages reaches those of them that list one of its monitors: a scope
///   never puts it on a page that does not list them, and a scope with no pages left reaches
///   nothing.
pub(super) async fn pages_of_incidents(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    reaches: &[IncidentReach],
    shown_by: &str,
) -> Result<ReachedPages, DbError> {
    // Those that are not limited are looked up together; each limited one on its own, since its
    // resources are kept to its own pages.
    let unscoped: Vec<Uuid> = reaches
        .iter()
        .filter(|reach| reach.scoped_page_ids.is_none())
        .flat_map(|reach| reach.monitor_ids.iter().copied())
        .collect();
    let limited = reaches.iter().filter_map(|reach| {
        let scope = reach.scoped_page_ids.as_deref()?;
        (!scope.is_empty()).then_some((reach.monitor_ids.as_slice(), Some(scope)))
    });
    let mut batches = Vec::new();
    for (monitors, scope) in std::iter::once((unscoped.as_slice(), None)).chain(limited) {
        let by_page = affected_resources(pool, project_id, monitors)
            .await
            .map_err(database)?;
        batches.push((by_page, scope));
    }
    let candidates: HashSet<Uuid> = batches
        .iter()
        .flat_map(|(by_page, _)| by_page.keys().copied())
        .collect();
    let candidates: Vec<Uuid> = candidates.into_iter().collect();

    let mut reached = ReachedPages {
        is_scoped: reaches.iter().any(|reach| reach.scoped_page_ids.is_some()),
        ..ReachedPages::default()
    };
    for page in load_status_pages(pool, base_url, project_id, &candidates, shown_by).await? {
        let mut resources = Vec::new();
        let mut is_outside_a_scope = false;
        for (by_page, scope) in &mut batches {
            let Some(listed) = by_page.remove(&page.id) else {
                continue;
            };
            let is_in_scope = scope.map_or(!page.only_show_scoped_incidents, |scope| {
                scope.contains(&page.id)
            });
            if is_in_scope {
                resources.extend(listed);
            } else {
                is_outside_a_scope |= scope.is_some();
            }
        }
        if !resources.is_empty() {
            sort_as_shown(&mut resources);
            reached.pages.push((page, resources));
        } else if is_outside_a_scope {
            reached.left_out.outside_scope.push(page.dashboard_name);
        } else {
            reached.left_out.only_shows_scoped.push(page.dashboard_name);
        }
    }
    Ok(reached)
}

async fn is_project_blocked(pool: &PgPool, project_id: Uuid) -> Result<bool, DbError> {
    let is_blocked: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(database)?;
    Ok(is_blocked.unwrap_or(false))
}

/// The pages of `project_id` among `ids` that send anything at all, by name (Node's
/// `getStatusPagesToSendNotification`): neither archived nor deleted, of a project that is not
/// blocked. `shown_by` is the column of a page that says whether it shows what is sent.
pub(super) async fn load_status_pages(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    ids: &[Uuid],
    shown_by: &str,
) -> Result<Vec<LoadedStatusPage>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        r#"{PAGE_COLUMNS}, p."{shown_by}" AS "showsEvent"
           FROM "StatusPage" p
           LEFT JOIN "Project" project
             ON project."_id" = p."projectId" AND project."deletedAt" IS NULL
           LEFT JOIN "ProjectCallSMSConfig" twilio
             ON twilio."_id" = p."callSmsConfigId" AND twilio."deletedAt" IS NULL
           WHERE p."_id" = ANY($1::uuid[])
             AND p."projectId" = $2
             AND p."deletedAt" IS NULL
             AND COALESCE(p."isArchived", FALSE) = FALSE
             AND COALESCE(project."isBlocked", FALSE) = FALSE
           ORDER BY p."name" ASC, p."_id" ASC"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ids)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(database)?;
    let domains: Vec<(Uuid, String, bool)> = sqlx::query_as(DOMAINS)
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(database)?;
    let mut addresses: HashMap<Uuid, String> = HashMap::new();
    for (page_id, domain, has_certificate) in domains {
        let domain = domain.trim().trim_end_matches('/');
        if !domain.is_empty() {
            let is_https = has_certificate || base_url.starts_with("https://");
            let scheme = if is_https { "https" } else { "http" };
            addresses.insert(page_id, format!("{scheme}://{domain}"));
        }
    }
    let base_url = base_url.trim_end_matches('/');
    rows.iter()
        .map(|row| {
            let mut page = read_status_page(row, project_id)?;
            page.url = addresses
                .remove(&page.id)
                .unwrap_or_else(|| format!("{base_url}/status-page/{}", page.id));
            if row.try_get("hasLogo")? {
                page.logo_url = format!("{base_url}/status-page-api/logo/{}", page.id);
            }
            Ok(page)
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(database)
}

/// A row of [`PAGE_COLUMNS`], without the page's addresses.
fn read_status_page(row: &PgRow, project_id: Uuid) -> Result<LoadedStatusPage, sqlx::Error> {
    let name: String = row.try_get("name")?;
    let title: Option<String> = row.try_get("pageTitle")?;
    let title = title.unwrap_or_default();
    let named = |names: [&str; 2], none: &str| {
        let name = names.into_iter().find(|name| !name.trim().is_empty());
        name.unwrap_or(none).to_owned()
    };
    let footer: Option<String> = row.try_get("footer")?;
    let domains: Option<String> = row.try_get("allowedSubscriberEmailDomains")?;
    Ok(LoadedStatusPage {
        id: row.try_get("_id")?,
        project_id,
        name: named([&title, &name], "Status Page"),
        dashboard_name: named([&name, &title], "Untitled status page")
            .trim()
            .to_owned(),
        is_public: row.try_get("isPublicStatusPage")?,
        url: String::new(),
        logo_url: String::new(),
        footer_text: footer
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| FOOTER.to_owned()),
        default_language: row.try_get("defaultLanguage")?,
        smtp_config_id: row.try_get("smtpConfigId")?,
        call_sms_config_id: row.try_get("callSmsConfigId")?,
        shows_event: row.try_get("showsEvent")?,
        send_subscriber_notifications: row.try_get("sendSubscriberNotifications")?,
        allow_choose_resources: row.try_get("allowSubscribersToChooseResources")?,
        allow_choose_event_types: row.try_get("allowSubscribersToChooseEventTypes")?,
        limit_to_private_users: row.try_get("limitSubscribersToPrivateUsers")?,
        allowed_email_domains: parse_allowed_domains(domains.as_deref()),
        subscriber_timezones: parse_subscriber_timezones(
            row.try_get::<Option<serde_json::Value>, _>("subscriberTimezones")?
                .as_ref(),
        ),
        only_show_scoped_incidents: row.try_get("onlyShowScopedIncidents")?,
    })
}

/// The templates of `page_ids` for `event_type`, by page. One whose body is empty counts as
/// none.
pub(super) async fn load_page_templates(
    pool: &PgPool,
    project_id: Uuid,
    page_ids: &[Uuid],
    event_type: &str,
) -> Result<HashMap<Uuid, PageTemplates>, DbError> {
    let mut by_page: HashMap<Uuid, PageTemplates> = HashMap::new();
    if page_ids.is_empty() {
        return Ok(by_page);
    }
    let rows: Vec<(Uuid, String, Option<String>, String)> = sqlx::query_as(TEMPLATES)
        .bind(project_id)
        .bind(page_ids)
        .bind(event_type)
        .fetch_all(pool)
        .await
        .map_err(database)?;
    for (page_id, method, subject, body) in rows {
        if body.trim().is_empty() {
            continue;
        }
        let templates = by_page.entry(page_id).or_default();
        let place = match method.as_str() {
            "Email" => &mut templates.email,
            "SMS" => &mut templates.sms,
            "Slack" => &mut templates.slack,
            "Microsoft Teams" => &mut templates.teams,
            _ => continue,
        };
        *place = Some(PageTemplate {
            subject: subject.filter(|subject| !subject.trim().is_empty()),
            body,
        });
    }
    Ok(by_page)
}

/// The mail server the emails of a page with the settings `smtp_config_id` go through. A page
/// whose settings were deleted sends through the installation's.
///
/// # Errors
///
/// When the settings cannot be read, which says nothing about them.
pub(super) async fn page_mail_server(
    mail: Option<&MailService>,
    smtp_config_id: Option<Uuid>,
) -> Result<PageMailServer, DbError> {
    let (Some(mail), Some(id)) = (mail, smtp_config_id) else {
        return Ok(PageMailServer::Installation);
    };
    match mail.project_smtp_config_server(&id.to_string()).await {
        Ok(Some(server)) => Ok(PageMailServer::Own(Box::new(server))),
        Ok(None) => Ok(PageMailServer::Installation),
        Err(EmailSendError::Store(error)) => Err(error),
        Err(error) => Ok(PageMailServer::Unusable(error.to_string())),
    }
}

pub(super) fn database(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}
