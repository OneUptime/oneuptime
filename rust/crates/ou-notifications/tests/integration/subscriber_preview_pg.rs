//! `/subscriber-notification-preview/*` against PostgreSQL: a preview is the email the job sends
//! to the status page's subscribers, a test is that email at the address of whoever asks for it,
//! and neither tells more of a project than whoever asks may read
//! (`Notification/API/SubscriberNotificationPreview.ts`).

use std::error::Error;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use chrono::Utc;
use ou_base_api::{McpDelegationClaims, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::ModelHookDeps;
use ou_notifications::email_service::MailService;
use ou_notifications::router::NotificationRouterState;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{
    assert_unexplained, post_json_with_headers, router, PostOffice, Posted, Reply, TestAuthFixture,
    TestResult,
};

const PUBLIC_BASE: &str = "https://oneuptime.example.com";
const NOT_PERMITTED: &str = "You do not have permission to see who this incident's status page notifications would reach. You need one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident, Edit Incident, Create Incident Public Note.";
const NOT_A_MEMBER: &str = "You are not authorized to access this project's data.";

/// An email in the project's log: its address and status, and the ids of its status page, of the
/// person it went to and of the mail server it went through.
type LoggedEmail = (String, String, Option<Uuid>, Option<Uuid>, Option<Uuid>);

/// A server with one project and its people, whose emails go to a [`PostOffice`].
struct Server {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    auth: TestAuthFixture,
    project: Uuid,
    mail: Arc<MailService>,
    post: Arc<PostOffice>,
    /// It issues the certificates of custom domains itself.
    issues_certificates: bool,
}

impl Server {
    /// `None` where the tests have no database.
    async fn new() -> Result<Option<Self>, Box<dyn Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        // What declares an incident checks its custom fields, and takes some from its monitors.
        let mut hooks = PgHookRegistry::new();
        ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let post = Arc::new(PostOffice::default());
        let mail = post.mail_service(&service, PUBLIC_BASE);
        let auth = TestAuthFixture::build()?;
        let project = Uuid::try_parse(&auth.project_id)?;
        let server = Self {
            _db: db,
            pool,
            service,
            auth,
            project,
            mail,
            post,
            issues_certificates: false,
        };
        for (id, name) in [(project, "shop"), (server.other_project()?, "others")] {
            let row = json!({ "_id": id, "version": 1, "name": name, "slug": name });
            server.write("Project", row).await?;
        }
        for id in [&server.auth.owner_user_id, &server.auth.viewer_user_id] {
            let row = json!({
                "_id": id,
                "version": 1,
                "slug": id,
                "email": format!("{id}@example.com"),
                "isEmailVerified": true,
            });
            server.write("User", row).await?;
        }
        Ok(Some(server))
    }

    fn other_project(&self) -> Result<Uuid, uuid::Error> {
        Uuid::try_parse(&self.auth.other_project_id)
    }

    fn state(&self) -> NotificationRouterState {
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            issues_free_custom_domain_certificates: self.issues_certificates,
            mail_service: Some(Arc::clone(&self.mail)),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&self.auth.resolver) as _)
        .with_pg_stores(self.pool.clone(), Arc::clone(&self.service), None)
    }

    fn app(&self) -> Router {
        router(self.state())
    }

    async fn ask(&self, token: &str, route: &str, body: &Value) -> Result<Reply, Box<dyn Error>> {
        let bearer = format!("Bearer {token}");
        let headers = [
            ("authorization", bearer.as_str()),
            ("tenantid", self.auth.project_id.as_str()),
        ];
        let route = format!("/subscriber-notification-preview/{route}");
        post_json_with_headers(&self.app(), &route, &headers, body).await
    }

    /// The answer to a preview the owner asks for.
    async fn preview(&self, body: &Value) -> Result<Value, Box<dyn Error>> {
        let shown = self.ask(&self.auth.owner_token, "preview", body).await?;
        assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());
        Ok(shown.json()?)
    }

    /// The owner asks for a test of `page`'s email.
    async fn send_test(&self, body: &Value, page: Uuid) -> Result<Reply, Box<dyn Error>> {
        let mut body = body.clone();
        body["statusPageId"] = json!(page);
        self.ask(&self.auth.owner_token, "send-test", &body).await
    }

    /// Writes a row as it is, each column with its own type.
    async fn write(&self, table: &str, row: Value) -> Result<(), Box<dyn Error>> {
        let columns: Vec<String> = row
            .as_object()
            .ok_or("a row is an object")?
            .keys()
            .map(|column| format!(r#""{column}""#))
            .collect();
        let columns = columns.join(", ");
        let insert = format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(insert))
            .bind(row)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Writes a record of the project, unless `row` names another, with an id of its own.
    async fn record(&self, table: &str, row: Value) -> Result<Uuid, Box<dyn Error>> {
        let id = Uuid::new_v4();
        let mut record = json!({ "_id": id, "version": 1, "projectId": self.project });
        for (column, value) in row.as_object().ok_or("a row is an object")? {
            record[column] = value.clone();
        }
        self.write(table, record).await?;
        Ok(id)
    }

    /// A record that has a name, and the short name its address has.
    async fn named(&self, table: &str, name: &str, mut row: Value) -> Result<Uuid, Box<dyn Error>> {
        row["name"] = json!(name);
        row["slug"] = json!(Uuid::new_v4());
        self.record(table, row).await
    }

    async fn monitor(&self, name: &str, mut row: Value) -> Result<Uuid, Box<dyn Error>> {
        let status = json!({ "color": "#10b981", "priority": 1 });
        let status = self.named("MonitorStatus", name, status).await?;
        row["currentMonitorStatusId"] = json!(status);
        row["monitorType"] = json!("Manual");
        self.named("Monitor", name, row).await
    }

    /// A status page that lists `monitors`, each by the name "Resource 1", "Resource 2", ...
    async fn page(
        &self,
        name: &str,
        monitors: &[Uuid],
        row: Value,
    ) -> Result<Uuid, Box<dyn Error>> {
        let page = self.named("StatusPage", name, row).await?;
        for (at, monitor) in (1..).zip(monitors) {
            self.lists(page, &format!("Resource {at}"), "monitorId", *monitor)
                .await?;
        }
        Ok(page)
    }

    /// Lists a monitor or a monitor group on a page.
    async fn lists(
        &self,
        page: Uuid,
        name: &str,
        column: &str,
        id: Uuid,
    ) -> Result<Uuid, Box<dyn Error>> {
        let resource = json!({ "statusPageId": page, "displayName": name, "order": 1, column: id });
        self.record("StatusPageResource", resource).await
    }

    /// Somebody who confirmed that they want the page's notifications.
    async fn subscriber(&self, page: Uuid, row: Value) -> Result<Uuid, Box<dyn Error>> {
        let mut subscriber = json!({ "statusPageId": page, "isSubscriptionConfirmed": true });
        for (column, value) in row.as_object().ok_or("a row is an object")? {
            subscriber[column] = value.clone();
        }
        self.record("StatusPageSubscriber", subscriber).await
    }

    async fn severity(&self) -> Result<Uuid, Box<dyn Error>> {
        // A light colour, which black text stands out from.
        let severity = json!({ "color": "#fde047", "order": 1 });
        self.named("IncidentSeverity", "Major & rising", severity)
            .await
    }

    async fn state_when_declared(&self) -> Result<Uuid, Box<dyn Error>> {
        let state = json!({ "color": "#7c3aed", "order": 1, "isCreatedState": true });
        self.named("IncidentState", "Identified", state).await
    }

    /// Declares an incident as the API does, its custom fields checked.
    async fn incident(&self, row: Value) -> Result<Uuid, Box<dyn Error>> {
        let mut incident = json!({ "projectId": self.project, "title": "Checkout is down" });
        for (column, value) in row.as_object().ok_or("a row is an object")? {
            incident[column] = value.clone();
        }
        let table = find_table("Incident").ok_or("no such table")?;
        let created = self
            .service
            .create(
                table,
                incident.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::try_parse(id.ok_or("no id")?)?)
    }

    /// Gives a page a template of its own for an email.
    async fn own_template(
        &self,
        page: Uuid,
        event: &str,
        subject: &str,
        body: &str,
    ) -> Result<(), Box<dyn Error>> {
        let template = json!({
            "templateName": format!("Ours: {event}"),
            "eventType": event,
            "notificationMethod": "Email",
            "emailSubject": subject,
            "templateBody": body,
        });
        let template = self
            .record("StatusPageSubscriberNotificationTemplate", template)
            .await?;
        let link = json!({
            "statusPageId": page,
            "statusPageSubscriberNotificationTemplateId": template,
        });
        self.record("StatusPageSubscriberNotificationTemplateStatusPage", link)
            .await?;
        Ok(())
    }

    /// A mail server of the project's own, which asks nobody to sign in.
    async fn mail_server(&self, host: &str) -> Result<Uuid, Box<dyn Error>> {
        let server = json!({
            "hostname": host,
            "port": 587,
            "authType": "None",
            "fromEmail": "status@shop.example",
            "fromName": "Shop status",
        });
        self.named("ProjectSMTPConfig", host, server).await
    }

    /// Runs the job that tells subscribers, and returns the emails that left.
    async fn told_by_the_job(
        &self,
        kind: SubscriberNotificationJobKind,
    ) -> Result<Vec<Posted>, Box<dyn Error>> {
        let certificates = if self.issues_certificates {
            "letsencrypt"
        } else {
            ""
        };
        let env = [
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("CUSTOM_DOMAIN_CERTIFICATES", certificates),
        ];
        let deps = ExecutorDeps::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            Arc::new(LocalCacheBackend::new(100)),
        )
        .with_env(EnvSource::from_pairs(env))
        .with_mail_service(Arc::clone(&self.mail));
        let told = run_subscriber_notification_job(&deps, &JobDeadline::none(), kind).await;
        assert_eq!(told.map_err(|error| format!("{error:?}"))?, 1);
        Ok(self.post.take())
    }
}

/// `html` with each image it carries as one word. An email has a page's logo attached, and a
/// preview, which a browser shows, has it by its address.
fn without_images(html: &str) -> String {
    let logo = format!("{PUBLIC_BASE}/status-page-api/logo/");
    let mut parts = html.split("src=\"");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        plain.push_str("src=\"");
        let is_carried = ["cid:", "data:", &logo]
            .iter()
            .any(|at| part.starts_with(at));
        match part.split_once('"') {
            Some((_, rest)) if is_carried => {
                plain.push_str("image\"");
                plain.push_str(rest);
            }
            _ => plain.push_str(part),
        }
    }
    plain
}

/// The images an email has attached, each of them under an id of that email's own.
fn images(posted: &Posted) -> Vec<&str> {
    let images = posted.email.inline_images.iter();
    images.map(|image| image.base64.as_str()).collect()
}

/// The page of `preview` whose id is `page`.
fn page_of(preview: &Value, page: Uuid) -> Result<&Value, Box<dyn Error>> {
    let pages = preview["statusPages"].as_array().ok_or("no pages")?;
    let mut pages = pages.iter();
    Ok(pages
        .find(|shown| shown["statusPageId"] == json!(page))
        .ok_or("the page is not in the preview")?)
}

fn text<'a>(of: &'a Value, name: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(of[name].as_str().ok_or_else(|| format!("no {name}"))?)
}

/// The names of the pages under `key`.
fn names(of: &Value, key: &str) -> Vec<String> {
    let pages = of[key].as_array().into_iter().flatten();
    pages
        .filter_map(|page| page["name"].as_str().map(str::to_owned))
        .collect()
}

/// A form about an incident that is being declared.
fn declaring(incident: Value) -> Value {
    json!({ "event": "IncidentCreated", "incident": incident })
}

/// A form about a public note that is being written.
fn writing(incident: Uuid, note: &str) -> Value {
    json!({ "event": "IncidentPublicNoteCreated", "incidentId": incident, "note": note })
}

const CREATED: &str = "Subscriber Incident Created";
const NOTE_CREATED: &str = "Subscriber Incident Note Created";

/// A template of a page's own that has every value the emails about an incident offer one, names
/// they do not offer, and what looks like more of Handlebars than a page's own template knows.
const OWN_BODY: &str = r#"<h1>{{incidentTitle}} / {{ emailTitle }}</h1>
<p>{{incidentSeverity}} | {{ incidentState }} | #{{incidentNumber}}</p>
<div>{{incidentDescription}}</div><div>{{note}} at {{postedAt}}</div>
<p>{{resourcesAffected}} | {{affectedStatusPages}} | {{incidentLabels}}</p>
<ul><li>{{incident.customFields.nextUpdate}}</li><li>{{customFields.impact}}</li>
<li>{{incident.customFields.cause}}</li><li>{{incident.customFields.dataAtRisk}}</li>
<li>{{incident.customFields.ticket}}</li><li>{{incident.customFields.region}}</li></ul>
{{#if incidentLabels}}Labels{{else}}None{{/if}} {{incidentOwner}} {{{incidentTitle}}} {{customFields}}
<a href="{{detailsUrl}}">Details</a><a href="{{statusPageUrl}}">{{statusPageName}}</a>
<a href="{{unsubscribeUrl}}">Unsubscribe</a>"#;

/// A shop whose status pages differ in all that an email depends on.
struct Shop {
    server: Server,
    severity: Uuid,
    state: Uuid,
    labels: [Uuid; 2],
    monitors: [Uuid; 2],
    /// OneUptime's own email, in German, with the page's logo, time zones and footer.
    standard: Uuid,
    /// A template of its own, in French, on a domain and through a mail server of its own.
    own: Uuid,
    /// A template of its own, which waits for a mail server of its own.
    waiting: Uuid,
    /// A template of its own that has no subject, and one for a note that has no text.
    halfway: Uuid,
}

impl Shop {
    async fn new() -> Result<Option<Self>, Box<dyn Error>> {
        let Some(server) = Server::new().await? else {
            return Ok(None);
        };
        let severity = server.severity().await?;
        let state = server.state_when_declared().await?;
        let color = json!({ "color": "#2563eb" });
        let labels = [
            server
                .named("Label", "Payments <EU>", color.clone())
                .await?,
            server.named("Label", "Checkout", color).await?,
        ];
        for (at, (name, key, field_type, is_included)) in (1..).zip([
            ("Next update", "nextUpdate", "DateTime", true),
            ("Impact", "impact", "LongText", true),
            ("Cause", "cause", "Markdown", true),
            ("Data at risk", "dataAtRisk", "Boolean", true),
            ("Ticket", "ticket", "Number", false),
        ]) {
            let field = json!({
                "name": name,
                "variableKey": key,
                "customFieldType": field_type,
                "includeInSubscriberNotifications": is_included,
                "sortOrder": at,
            });
            server.record("IncidentCustomField", field).await?;
        }
        // One that nobody fills in: an incident takes it from its monitors.
        let region = json!({
            "name": "Region",
            "variableKey": "region",
            "customFieldType": "Text",
            "includeInSubscriberNotifications": true,
            "mapFromResourceType": "Monitor",
            "mapFromCustomFieldName": "Data center",
        });
        server.record("IncidentCustomField", region).await?;

        let checkout = json!({ "customFields": { "Data center": "Frankfurt <2>" } });
        let checkout = server.monitor("checkout", checkout).await?;
        let search = server.monitor("search", json!({})).await?;
        let group = server.named("MonitorGroup", "Search", json!({})).await?;
        let grouped = json!({ "monitorGroupId": group, "monitorId": search });
        server.record("MonitorGroupResource", grouped).await?;

        let logo = json!({
            "file": format!("\\x{}", hex::encode(PNG)),
            "name": "logo.png",
            "fileType": "image/png",
            "slug": "logo",
        });
        let logo = server.record("File", logo).await?;
        let standard = json!({
            "pageTitle": "Shop & Co. status",
            "defaultLanguage": "de",
            "logoFileId": logo,
            "subscriberTimezones": ["Europe/Berlin", { "value": "America/New_York" }],
            "enableCustomSubscriberEmailNotificationFooterText": true,
            "subscriberEmailNotificationFooterText": "Shop & Co. <Berlin>",
        });
        let standard = server.page("Shop", &[checkout], standard).await?;
        let core = json!({ "statusPageId": standard, "order": 1 });
        let core = server.named("StatusPageGroup", "Core", core).await?;
        sqlx::query(r#"UPDATE "StatusPageResource" SET "statusPageGroupId" = $1"#)
            .bind(core)
            .execute(&server.pool)
            .await?;
        server
            .lists(standard, "Search & find", "monitorGroupId", group)
            .await?;
        // Words for its footer that it has not switched on.
        let own = json!({
            "smtpConfigId": server.mail_server("mail.shop.example").await?,
            "defaultLanguage": "fr",
            "isPublicStatusPage": false,
            "subscriberEmailNotificationFooterText": "Not switched on",
        });
        let own = server.page("Enterprise", &[checkout], own).await?;
        let domain = json!({
            "domain": "shop.example",
            "slug": "shop-example",
            "domainVerificationText": "shop",
        });
        let domain = server.record("Domain", domain).await?;
        let domain = json!({
            "domainId": domain,
            "statusPageId": own,
            "subdomain": "status",
            "fullDomain": "status.shop.example",
            "cnameVerificationToken": "token",
            "isSslProvisioned": true,
        });
        server.record("StatusPageDomain", domain).await?;
        let waiting = server.page("Basic", &[checkout], json!({})).await?;
        let halfway = json!({ "smtpConfigId": server.mail_server("mail2.shop.example").await? });
        let halfway = server.page("Wholesale", &[search], halfway).await?;

        let subject = "[{{incidentSeverity}}] {{ incidentTitle }} ({{incident.customFields.dataAtRisk}}, {{incidentOwner}})";
        for page in [own, waiting] {
            for event in [CREATED, NOTE_CREATED] {
                server.own_template(page, event, subject, OWN_BODY).await?;
            }
        }
        let body = "<p>{{statusPageName}}: {{incidentTitle}}, {{incidentDescription}}</p>";
        server.own_template(halfway, CREATED, " ", body).await?;
        server
            .own_template(halfway, NOTE_CREATED, "Ours", " \n")
            .await?;
        let shop = Self {
            server,
            severity,
            state,
            labels,
            monitors: [checkout, search],
            standard,
            own,
            waiting,
            halfway,
        };
        for page in shop.pages() {
            let email = json!({ "subscriberEmail": format!("{page}@reader.example") });
            shop.server.subscriber(page, email).await?;
        }
        Ok(Some(shop))
    }

    const fn pages(&self) -> [Uuid; 4] {
        [self.standard, self.own, self.waiting, self.halfway]
    }

    /// Each page's email in the preview of `form`, and in a test of it, is the one its
    /// subscriber was sent: `as_previewed` is what a preview cannot know of that one.
    async fn assert_told_as_previewed(
        &self,
        form: &Value,
        preview: &Value,
        sent: &[Posted],
        as_previewed: impl Fn(&str) -> String,
    ) -> TestResult {
        assert_eq!(preview["nothingSentReason"], Value::Null);
        assert_eq!(sent.len(), self.pages().len());
        for page in self.pages() {
            let shown = page_of(preview, page)?;
            let reader = format!("{page}@reader.example");
            let sent = sent.iter().find(|sent| sent.email.to == reader);
            let sent = sent.ok_or("nothing was sent to a page's subscriber")?;
            let html = as_previewed(&of_nobody(&sent.email.html));
            assert_eq!(text(shown, "subject")?, sent.email.subject);
            assert_eq!(without_images(text(shown, "html")?), without_images(&html));

            let answer = self.server.send_test(form, page).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
            let tests = self.server.post.take();
            let [test] = tests.as_slice() else {
                return Err(format!("{} tests were sent", tests.len()).into());
            };
            assert_eq!(test.email.subject, format!("[Test] {}", sent.email.subject));
            assert_eq!(without_images(&test.email.html), without_images(&html));
            assert_eq!(test.through, sent.through);
            assert_eq!(test.email.from_email, sent.email.from_email);
            assert_eq!(test.email.from_name, sent.email.from_name);
            assert_eq!(images(test), images(sent));
        }
        Ok(())
    }
}

/// The smallest PNG there is: one pixel.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0x60, 0xf8, 0x5f,
    0x0f, 0x00, 0x02, 0x87, 0x01, 0x80, 0xeb, 0x47, 0xba, 0x92, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// `html` with a subscriber's own link to unsubscribe as a preview has it.
fn of_nobody(html: &str) -> String {
    let mut parts = html.split("/unsubscribe/");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        plain.push_str("/unsubscribe/preview");
        plain.push_str(part.trim_start_matches(|ch: char| ch.is_ascii_hexdigit() || ch == '-'));
    }
    plain
}

#[tokio::test]
async fn a_preview_is_the_email_a_subscriber_is_sent() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let server = &shop.server;
    let title = "Checkout is <b>slow</b> & failing";
    let description = "We are **on it**.\n\n<script>alert(1)</script>\n\n- one\n- two\n\n\
        **Affected resource**\n- **Host:** `shop-db-7`";
    let custom_fields = json!({
        "Next update": "2026-12-24T09:30:00.000Z",
        "Impact": "Orders <EU>\nand returns",
        "Cause": "See [the report](https://shop.example/report?a=1&b=2).",
        "Data at risk": false,
        "Ticket": 4711,
    });
    let form = declaring(json!({
        "title": title,
        "description": description,
        "incidentSeverityId": shop.severity,
        "monitorIds": shop.monitors,
        "labelIds": shop.labels,
        "customFields": custom_fields,
    }));
    let preview = server.preview(&form).await?;
    assert_eq!(preview["event"], "IncidentCreated");

    // Declared as the form has it, and told by the job.
    let its = |ids: &[Uuid]| {
        ids.iter()
            .map(|id| json!({ "_id": id }))
            .collect::<Vec<_>>()
    };
    let declared = json!({
        "title": title,
        "description": description,
        "incidentSeverityId": shop.severity,
        "currentIncidentStateId": shop.state,
        "monitors": its(&shop.monitors),
        "labels": its(&shop.labels),
        "customFields": custom_fields,
        "incidentNumber": 42,
        "incidentNumberWithPrefix": "INC-42",
    });
    let declared = server.incident(declared).await?;
    let sent = server
        .told_by_the_job(SubscriberNotificationJobKind::IncidentCreated)
        .await?;
    // An incident that is not declared yet has no number, and no page of its own to lead to.
    let not_declared = |html: &str| html.replace(&format!("/incidents/{declared}"), "");
    shop.assert_told_as_previewed(&form, &preview, &sent, not_declared)
        .await?;

    // What the emails say, so that they are not alike in being empty.
    let standard = page_of(&preview, shop.standard)?;
    let html = text(standard, "html")?;
    for said in [
        "Checkout is &lt;b&gt;slow&lt;/b&gt; &amp; failing",
        "<strong>on it</strong>",
        "Major &amp; rising",
        "Core: Resource 1<br/>Search &amp; find",
        "Dec 24, 2026, 10:30 AM CET<br/>Dec 24, 2026, 4:30 AM EST",
        "Orders &lt;EU&gt;<br/>and returns",
        "Frankfurt &lt;2&gt;",
        "https://shop.example/report?a=1&amp;b=2",
        "Shop &amp; Co. &lt;Berlin&gt;",
        "Schweregrad",
    ] {
        assert!(html.contains(said), "{said:?} is not in {html}");
    }
    for unsaid in ["<script>", "4711", ">Severity<", "shop-db-7"] {
        assert!(!html.contains(unsaid), "{unsaid:?} is in {html}");
    }
    let logo = format!(
        r#"src="{PUBLIC_BASE}/status-page-api/logo/{}""#,
        shop.standard
    );
    assert!(html.contains(&logo), "{logo} is not in {html}");
    let own = page_of(&preview, shop.own)?;
    assert_eq!(
        text(own, "subject")?,
        format!("[Major & rising] {title} (Non, {{{{incidentOwner}}}})")
    );
    let html = text(own, "html")?;
    for said in [
        // What the event does not offer is sent as it is written.
        " / {{ emailTitle }}</h1>",
        "<p>Major &amp; rising | {{ incidentState }} | #{{incidentNumber}}</p>",
        "<div>{{note}} at {{postedAt}}</div>",
        "<p>Resource 1 | Basic, Enterprise, Shop &amp; Co. status, Wholesale | Checkout, Payments &lt;EU&gt;</p>",
        "<li>Non</li>\n<li>4711</li><li>Frankfurt &lt;2&gt;</li>",
        "{{#if incidentLabels}}Labels{{else}}None{{/if}} {{incidentOwner}} {Checkout is &lt;b&gt;slow&lt;/b&gt; &amp; failing} {{customFields}}",
        r#"<a href="https://status.shop.example">Details</a>"#,
        r#"<a href="https://status.shop.example/unsubscribe/preview">Unsubscribe</a>"#,
    ] {
        assert!(html.contains(said), "{said:?} is not in {html}");
    }
    let waiting_html = text(page_of(&preview, shop.waiting)?, "html")?;
    assert!(
        waiting_html.contains(
            "This is an automated email sent to you because you are subscribed to this Status Page."
        ),
        "default footer missing from preview: {waiting_html}"
    );
    assert!(
        !waiting_html
            .contains("You are receiving this email because you subscribed to status updates."),
        "old English footer still present: {waiting_html}"
    );
    let choice = |page: Uuid, uses_custom_template: bool, reason: &str, name: Value| {
        let choice = json!({
            "usesCustomTemplate": uses_custom_template,
            "reason": reason,
            "customTemplateName": name,
        });
        (page, choice)
    };
    let ours = |event: &str| json!(format!("Ours: {event}"));
    for (page, choice) in [
        choice(shop.standard, false, "NoCustomTemplate", Value::Null),
        choice(shop.own, true, "CustomTemplate", ours(CREATED)),
        choice(
            shop.waiting,
            false,
            "CustomTemplateNeedsCustomSmtp",
            ours(CREATED),
        ),
        choice(shop.halfway, true, "CustomTemplate", ours(CREATED)),
    ] {
        assert_eq!(page_of(&preview, page)?["templateChoice"], choice);
    }

    // A public note on it, once it has moved on and its postmortem is written.
    let fixing = json!({ "color": "#fffbeb", "order": 2 });
    let fixing = server.named("IncidentState", "Fixing", fixing).await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "currentIncidentStateId" = $2, "postmortemNote" = $3
           WHERE "_id" = $1"#,
    )
    .bind(declared)
    .bind(fixing)
    .bind("## Why\n\nA *typo*.")
    .execute(&server.pool)
    .await?;
    let note = "**Fixed** in <EU>.\n\nSee https://shop.example/fix?a=1&b=2";
    let mut form = writing(declared, note);
    form["postedAt"] = json!("2026-12-23T20:05:00.000Z");
    let preview = server.preview(&form).await?;
    assert_eq!(preview["event"], "IncidentPublicNoteCreated");
    let posted = json!({
        "incidentId": declared,
        "note": note,
        "postedAt": "2026-12-23T20:05:00.000Z",
    });
    server.record("IncidentPublicNote", posted).await?;
    let sent = server
        .told_by_the_job(SubscriberNotificationJobKind::IncidentNoteCreated)
        .await?;
    shop.assert_told_as_previewed(&form, &preview, &sent, str::to_owned)
        .await?;

    let own = text(page_of(&preview, shop.own)?, "html")?;
    for said in [
        "| Fixing | #{{incidentNumber}}</p>",
        "<div>{{incidentDescription}}</div>",
        "<strong>Fixed</strong>",
        "23 déc. 2026",
        &format!("https://status.shop.example/incidents/{declared}"),
    ] {
        assert!(own.contains(said), "{said:?} is not in {own}");
    }
    // The postmortem is told when it is published, and by no other message.
    assert!(!own.contains("typo"), "{own}");
    let halfway = page_of(&preview, shop.halfway)?;
    let (_, choice) = choice(
        shop.halfway,
        false,
        "CustomTemplateIsEmpty",
        ours(NOTE_CREATED),
    );
    assert_eq!(halfway["templateChoice"], choice);
    Ok(())
}

/// #20881: an incident can be declared when it is over. Its preview, and a test of it, say so as
/// its email does. One that is open is new, whatever its state.
#[tokio::test]
async fn a_preview_says_that_an_incident_is_over() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let server = &shop.server;
    let state = |name: &'static str, color: &str, order: i32, is_resolved: bool| {
        let state = json!({ "color": color, "order": order, "isResolvedState": is_resolved });
        server.named("IncidentState", name, state)
    };
    let acknowledged = state("Acknowledged", "#f59e0b", 2, false).await?;
    let resolved = state("Resolved", "#10b981", 3, true).await?;
    // One of the project's own that comes after it, in a light colour.
    let reviewed = state("Reviewed & closed", "#fffbeb", 4, false).await?;
    for (state, over) in [
        (None, None),
        (Some(shop.state), None),
        (Some(acknowledged), None),
        (Some(resolved), Some("Behoben")),
        (Some(reviewed), Some("Reviewed &amp; closed")),
    ] {
        let form = declaring(json!({
            "title": "Checkout was down",
            "description": "Orders failed.",
            "incidentSeverityId": shop.severity,
            "currentIncidentStateId": state,
            "monitorIds": shop.monitors,
        }));
        let preview = server.preview(&form).await?;
        let its_monitors: Vec<Value> = shop
            .monitors
            .iter()
            .map(|id| json!({ "_id": id }))
            .collect();
        let declared = json!({
            "title": "Checkout was down",
            "description": "Orders failed.",
            "incidentSeverityId": shop.severity,
            "currentIncidentStateId": state.unwrap_or(shop.state),
            "monitors": its_monitors,
        });
        let declared = server.incident(declared).await?;
        let sent = server
            .told_by_the_job(SubscriberNotificationJobKind::IncidentCreated)
            .await?;
        let not_declared = |html: &str| html.replace(&format!("/incidents/{declared}"), "");
        shop.assert_told_as_previewed(&form, &preview, &sent, not_declared)
            .await?;

        let html = text(page_of(&preview, shop.standard)?, "html")?;
        let heading = match over {
            Some(state) => format!("Vorfall bei Core: Resource 1; Search &amp; find: {state}</h1>"),
            None => "Neuer Vorfall: Checkout was down</h1>".to_owned(),
        };
        assert!(html.contains(&heading), "{heading} is not in {html}");
        let names_the_state = html.contains("Aktueller Status");
        assert_eq!(names_the_state, over.is_some(), "{html}");
    }
    Ok(())
}

/// #18866: it is live once it has a certificate, and where the installation issues none, once its
/// record is found.
#[tokio::test]
async fn a_preview_links_to_the_custom_domain_of_a_page_once_it_is_live() -> TestResult {
    let Some(mut shop) = Shop::new().await? else {
        return Ok(());
    };
    let form = declaring(json!({
        "title": "Checkout is down",
        "incidentSeverityId": shop.severity,
        "monitorIds": shop.monitors,
    }));
    let declared = json!({
        "title": "Checkout is down",
        "incidentSeverityId": shop.severity,
        "currentIncidentStateId": shop.state,
        "monitors": shop.monitors.map(|id| json!({ "_id": id })),
        "customFields": {},
    });
    let on_oneuptime = format!("{PUBLIC_BASE}/status-page/{}", shop.own);
    let on_its_domain = "https://status.shop.example";
    for (issues_certificates, has_record, has_certificate, address) in [
        (false, false, false, on_oneuptime.as_str()),
        (true, true, false, on_oneuptime.as_str()),
        (false, true, false, on_its_domain),
        (true, true, true, on_its_domain),
    ] {
        shop.server.issues_certificates = issues_certificates;
        let server = &shop.server;
        sqlx::query(
            r#"UPDATE "StatusPageDomain" SET "isCnameVerified" = $1, "isSslProvisioned" = $2"#,
        )
        .bind(has_record)
        .bind(has_certificate)
        .execute(&server.pool)
        .await?;
        let preview = server.preview(&form).await?;
        let html = text(page_of(&preview, shop.own)?, "html")?;
        let link = format!(r#"<a href="{address}">Details</a>"#);
        assert!(html.contains(&link), "{link} is not in {html}");

        // The email that the job sends leads to the same place.
        let incident = server.incident(declared.clone()).await?;
        let sent = server
            .told_by_the_job(SubscriberNotificationJobKind::IncidentCreated)
            .await?;
        let not_declared = |html: &str| html.replace(&format!("/incidents/{incident}"), "");
        shop.assert_told_as_previewed(&form, &preview, &sent, not_declared)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_test_goes_to_whoever_asks_for_it_and_to_nobody_else() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let monitor = server.monitor("checkout", json!({})).await?;
    let mail_server = server.mail_server("mail.shop.example").await?;
    let page = json!({ "smtpConfigId": mail_server });
    let page = server.page("Shop", &[monitor], page).await?;
    let basic = server.page("Basic", &[monitor], json!({})).await?;
    let subscriber = json!({ "subscriberEmail": "customer@reader.example" });
    server.subscriber(page, subscriber).await?;
    let mut form = declaring(json!({ "title": "Checkout is down", "monitorIds": [monitor] }));
    // No address is taken from a request.
    form["toEmail"] = json!("somebody.else@example.com");
    let owner = Uuid::try_parse(&server.auth.owner_user_id)?;
    let address = format!("{owner}@example.com");

    for (page, through) in [(page, Some("mail.shop.example")), (basic, None)] {
        let answer = server.send_test(&form, page).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()?, json!({ "sentTo": address }));
        let sent = server.post.take();
        let [only] = sent.as_slice() else {
            return Err(format!("{} emails left", sent.len()).into());
        };
        assert_eq!(only.email.to, address);
        assert!(only.email.cc.is_empty());
        assert_eq!(only.through.as_deref(), through);
        assert_eq!(only.email.subject, "[Test] [Incident] Checkout is down");
    }
    // It is in the project's email log, with the page it is of and the person it went to.
    let logged: Vec<LoggedEmail> = sqlx::query_as(
        r#"SELECT "toEmail", "status", "statusPageId", "userId", "projectSmtpConfigId"
           FROM "EmailLog" WHERE "projectId" = $1 ORDER BY "createdAt""#,
    )
    .bind(server.project)
    .fetch_all(&server.pool)
    .await?;
    let sent = |page: Uuid, through: Option<Uuid>| {
        let status = "Success".to_owned();
        (address.clone(), status, Some(page), Some(owner), through)
    };
    assert_eq!(logged, [sent(page, Some(mail_server)), sent(basic, None)]);

    // The mail server takes none: that is said, and why.
    server
        .post
        .refuse(Some("Invalid login: 535 Authentication failed"));
    let refused = server.send_test(&form, page).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.error()?,
        "The test email could not be sent: Invalid login: 535 Authentication failed"
    );
    server.post.refuse(None);

    // A page that is told nothing, one of another project, one that is none, and none at all.
    let elsewhere = json!({ "projectId": server.other_project()? });
    let elsewhere = server.page("Elsewhere", &[], elsewhere).await?;
    let not_listing = server.page("Quiet", &[], json!({})).await?;
    for page in [elsewhere, not_listing, Uuid::new_v4()] {
        let refused = server.send_test(&form, page).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.error()?,
            "This status page would not be sent this notification, or you do not have access to it."
        );
    }
    let owner_token = &server.auth.owner_token;
    let refused = server.ask(owner_token, "send-test", &form).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.error()?, "statusPageId must be a valid ID.");
    let mut quiet = form.clone();
    quiet["incident"]["shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"] = json!(false);
    let refused = server.send_test(&quiet, page).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.error()?,
        "Nothing would be sent: 'Notify Status Page Subscribers' is off."
    );

    // An address nobody proved to be theirs gets none, whatever the form has.
    form["incident"]["incidentSeverityId"] = json!(Uuid::new_v4());
    for (change, refusal) in [
        (
            r#"UPDATE "User" SET "isEmailVerified" = FALSE WHERE "_id" = $1"#,
            "Verify your account's email address before sending yourself a test email.",
        ),
        (
            r#"UPDATE "User" SET "email" = '', "isEmailVerified" = TRUE WHERE "_id" = $1"#,
            "Your account has no email address to send a test email to.",
        ),
    ] {
        sqlx::query(change)
            .bind(owner)
            .execute(&server.pool)
            .await?;
        let refused = server.send_test(&form, page).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert_eq!(refused.error()?, refusal);
    }
    assert!(server.post.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_test_says_that_a_pages_own_mail_server_cannot_be_used() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let monitor = server.monitor("checkout", json!({})).await?;
    // Saved before anybody said where it is, and one that was deleted since.
    let unfinished = json!({ "fromEmail": "status@shop.example", "fromName": "Shop status" });
    let unfinished = server
        .named("ProjectSMTPConfig", "Unfinished", unfinished)
        .await?;
    let gone = server.mail_server("gone.shop.example").await?;
    sqlx::query(r#"UPDATE "ProjectSMTPConfig" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(gone)
        .execute(&server.pool)
        .await?;
    let form = declaring(json!({ "title": "Checkout is down", "monitorIds": [monitor] }));
    for (name, mail_server, is_sent) in [("Shop", unfinished, false), ("Basic", gone, true)] {
        let page = json!({ "smtpConfigId": mail_server });
        let page = server.page(name, &[monitor], page).await?;
        server
            .own_template(page, CREATED, "Ours", "<p>{{incidentTitle}}</p>")
            .await?;
        // The page's own template waits for its own mail server. Until then the installation's
        // sends OneUptime's own email, unless the page names one that cannot be used.
        let shown = server.preview(&form).await?;
        let shown = page_of(&shown, page)?;
        assert_eq!(
            shown["templateChoice"]["reason"],
            "CustomTemplateNeedsCustomSmtp"
        );
        assert!(text(shown, "html")?.contains("A new incident has been reported"));
        let answer = server.send_test(&form, page).await?;
        let sent = server.post.take();
        if is_sent {
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].through, None);
        } else {
            assert_eq!(answer.status, StatusCode::BAD_REQUEST);
            assert_eq!(
                answer.error()?,
                "The test email could not be sent: Project SMTP config host is not set"
            );
            assert!(sent.is_empty());
        }
    }
    Ok(())
}

/// How somebody who signed in says who they are.
fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[tokio::test]
async fn a_preview_is_for_members_who_may_see_whom_an_incident_reaches() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let auth = &server.auth;
    let monitor = server.monitor("checkout", json!({})).await?;
    let page = server.page("Shop", &[monitor], json!({})).await?;
    let mut form = declaring(json!({ "title": "Checkout is down", "monitorIds": [monitor] }));
    form["statusPageId"] = json!(page);

    // Somebody who is not in the project, and an API key, which is nobody.
    let app = server.app();
    let key = Uuid::new_v4();
    auth.resolver.add_project_api_key(
        key,
        &auth.project_id,
        Uuid::new_v4().to_string(),
        "Provisioning",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        false,
    );
    let key = key.to_string();
    let [owner, outsider, admin] = [
        &auth.owner_token,
        &auth.outsider_token,
        &auth.master_admin_token,
    ]
    .map(|of| bearer(of));
    let project = ("tenantid", auth.project_id.as_str());
    for route in ["preview", "send-test"] {
        let path = format!("/subscriber-notification-preview/{route}");
        let signed_out = post_json_with_headers(&app, &path, &[project], &form).await?;
        assert_eq!(signed_out.status, StatusCode::UNAUTHORIZED, "{route}");
        assert_eq!(
            signed_out.json()?["message"],
            "Authentication required. Please sign in to access this resource."
        );
        let nowhere = [("authorization", owner.as_str())];
        let nowhere = post_json_with_headers(&app, &path, &nowhere, &form).await?;
        assert_eq!(nowhere.status, StatusCode::BAD_REQUEST, "{route}");
        assert_eq!(nowhere.error()?, "Project ID is required");
        for who in [
            ("authorization", outsider.as_str()),
            ("authorization", admin.as_str()),
            ("apikey", key.as_str()),
        ] {
            let refused = post_json_with_headers(&app, &path, &[who, project], &form).await?;
            assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{who:?}");
            assert_eq!(refused.error()?, NOT_A_MEMBER);
        }
    }

    // A member who may not declare an incident, edit one or post a public note on one.
    let allow = |permission: &str| UserPermission::allow(permission);
    let on_label = |of: UserPermission| of.with_labels([Uuid::new_v4().to_string()]);
    for (permissions, is_let_in) in [
        (vec![allow("Viewer")], false),
        (
            vec![allow("ReadProjectIncident"), allow("ReadProjectStatusPage")],
            false,
        ),
        (vec![allow("CreateIncidentPublicNote")], true),
        (vec![on_label(allow("EditProjectIncident"))], true),
        (
            vec![
                allow("ProjectMember"),
                UserPermission::block("CreateProjectIncident"),
            ],
            false,
        ),
        (
            vec![
                allow("ProjectMember"),
                on_label(UserPermission::block("CreateProjectIncident")),
            ],
            true,
        ),
        (
            vec![
                allow("IncidentMember"),
                UserPermission::block("DeleteProjectIncident"),
            ],
            true,
        ),
    ] {
        let held = UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: permissions.clone(),
        };
        auth.resolver.set_user_tenant_permissions(
            &auth.viewer_user_id,
            &auth.project_id,
            held,
            Vec::new(),
        );
        for route in ["preview", "send-test"] {
            let answer = server.ask(&auth.viewer_token, route, &form).await?;
            if !is_let_in {
                assert_eq!(answer.status, StatusCode::UNPROCESSABLE_ENTITY);
                assert_eq!(answer.error()?, NOT_PERMITTED, "{permissions:?}");
            } else if route == "preview" {
                assert_eq!(answer.status, StatusCode::OK, "{permissions:?}");
            } else {
                assert_ne!(answer.error().unwrap_or_default(), NOT_PERMITTED);
            }
        }
    }
    assert!(server.post.take().iter().all(|sent| {
        // Only a member who may read the page is sent its email.
        sent.email.to == format!("{}@example.com", auth.viewer_user_id)
    }));

    // An admin of the server who is in the project may, whatever role they have in it.
    let admin = auth.resolver.sign_user_jwt(&UserSessionClaims {
        user_id: auth.viewer_user_id.clone(),
        session_id: Some("sess-admin".to_owned()),
        is_master_admin: true,
        exp: Some(Utc::now().timestamp() + 3600),
    });
    let viewer = UserTenantAccessPermission {
        is_sso_sign_in_awaited: false,
        permissions: vec![allow("Viewer")],
    };
    auth.resolver.set_user_tenant_permissions(
        &auth.viewer_user_id,
        &auth.project_id,
        viewer,
        Vec::new(),
    );
    let admin = admin.map_err(|error| format!("{error:?}"))?;
    let shown = server.ask(&admin, "preview", &form).await?;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());

    // An assistant connected for reading only is shown the email, and has none sent.
    auth.resolver.add_mcp_token(
        "read-only",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "assistant".to_owned(),
            client_name: "Assistant".to_owned(),
            user_id: auth.owner_user_id.clone(),
            project_id: auth.project_id.clone(),
            can_write: false,
        },
    );
    let read_only = [("x-oneuptime-mcp-delegation", "read-only")];
    let preview = "/subscriber-notification-preview/preview";
    let shown = post_json_with_headers(&app, preview, &read_only, &form).await?;
    assert_eq!(shown.status, StatusCode::OK);
    let send_test = "/subscriber-notification-preview/send-test";
    let refused = post_json_with_headers(&app, send_test, &read_only, &form).await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused.error()?, "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.");
    assert!(server.post.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn no_test_is_sent_while_the_server_has_no_status_pages() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let monitor = server.monitor("checkout", json!({})).await?;
    let page = server.page("Shop", &[monitor], json!({})).await?;
    let mut form = declaring(json!({ "title": "Checkout is down", "monitorIds": [monitor] }));
    form["statusPageId"] = json!(page);
    let products = ServerProducts::new(Arc::clone(&server.service), "monitors,incidents", false);
    let app = router(server.state().with_server_products(products));
    let owner = server.auth.owner_headers();
    let owner: Vec<(&str, &str)> = owner.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let path = "/subscriber-notification-preview/send-test";
    let refused = post_json_with_headers(&app, path, &owner, &form).await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(
        refused.text().contains("Status Pages"),
        "{}",
        refused.text()
    );
    // Somebody who is signed out is told that first.
    let signed_out = post_json_with_headers(&app, path, &owner[1..], &form).await?;
    assert_eq!(signed_out.status, StatusCode::UNAUTHORIZED);
    let path = "/subscriber-notification-preview/preview";
    let shown = post_json_with_headers(&app, path, &owner, &form).await?;
    assert_eq!(shown.status, StatusCode::OK);
    assert!(server.post.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_audience_is_counted_and_only_pages_the_caller_may_read_are_named() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let monitor = server.monitor("checkout", json!({})).await?;
    let lists = [monitor];
    let page_10 = server.page("Page 10", &lists, json!({})).await?;
    let page_2 = server.page("page 2", &lists, json!({})).await?;
    let apples = server.page("Äpfel", &lists, json!({})).await?;
    let silent = json!({ "sendSubscriberNotifications": false });
    let silent = server.page("Silent", &lists, silent).await?;
    let maintenance = json!({ "showIncidentsOnStatusPage": false });
    let maintenance = server.page("Maintenance", &lists, maintenance).await?;
    let chosen = json!({ "onlyShowScopedIncidents": true });
    let chosen = server.page("Chosen", &lists, chosen).await?;
    // None of these is told, nor said to be left out.
    let other = server.monitor("search", json!({})).await?;
    let elsewhere = server.page("Search", &[other], json!({})).await?;
    let old = json!({ "isArchived": true });
    server.page("Old", &lists, old).await?;
    let gone = json!({ "deletedAt": "2026-12-01T00:00:00Z" });
    server.page("Gone", &lists, gone).await?;

    let label = json!({ "color": "#2563eb" });
    let label = server.named("Label", "EU", label).await?;
    for page in [page_2, silent] {
        let labelled = json!({ "statusPageId": page, "labelId": label });
        server.write("StatusPageLabel", labelled).await?;
    }
    // Who wants to hear of the page, and how; and who does not, or not yet.
    for subscriber in [
        json!({ "subscriberEmail": "a@reader.example" }),
        json!({ "subscriberEmail": "b@reader.example", "subscriberPhone": "+4915550100" }),
        json!({ "slackIncomingWebhookUrl": "https://hooks.slack.com/services/T/B/x" }),
        json!({ "microsoftTeamsIncomingWebhookUrl": "https://teams.example/hook" }),
        json!({ "subscriberWebhook": "https://reader.example/hook" }),
        json!({ "subscriberEmail": "c@reader.example", "isUnsubscribed": true }),
        json!({ "subscriberEmail": "d@reader.example", "isSubscriptionConfirmed": false }),
        json!({ "subscriberEmail": "e@reader.example", "deletedAt": "2026-12-01T00:00:00Z" }),
        json!({ "subscriberEmail": " " }),
    ] {
        server.subscriber(page_10, subscriber).await?;
    }
    let subscriber = json!({ "subscriberEmail": "a@reader.example" });
    server.subscriber(page_2, subscriber.clone()).await?;
    server.subscriber(silent, subscriber).await?;

    let everywhere = declaring(json!({ "title": "Down", "monitorIds": [monitor] }));
    let shown = server.preview(&everywhere).await?;
    let counted = |of: Uuid, name: &str, counts: [i64; 5]| {
        let [email, sms, slack, teams, webhook] = counts;
        json!({
            "statusPageId": of,
            "name": name,
            "subscriberCounts": {
                "email": email,
                "sms": sms,
                "slack": slack,
                "microsoftTeams": teams,
                "webhook": webhook,
            },
        })
    };
    let excluded = |of: Uuid, name: &str, reason: &str| json!({ "statusPageId": of, "name": name, "reason": reason });
    assert_eq!(
        shown["audience"],
        json!({
            "hasMonitors": true,
            "isScoped": false,
            "isHiddenFromStatusPages": false,
            "statusPages": [
                counted(apples, "Äpfel", [0, 0, 0, 0, 0]),
                counted(page_2, "page 2", [1, 0, 0, 0, 0]),
                counted(page_10, "Page 10", [2, 1, 1, 1, 1]),
            ],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [
                excluded(chosen, "Chosen", "OnlyShowsScopedIncidents"),
                excluded(maintenance, "Maintenance", "HidesIncidents"),
                excluded(silent, "Silent", "NotificationsOff"),
            ],
            "selectedStatusPagesNotListingMonitors": [],
        })
    );
    // The email of each page that is told, with its subscribers in numbers.
    assert_eq!(names(&shown, "statusPages"), ["Äpfel", "page 2", "Page 10"]);
    assert_eq!(
        page_of(&shown, page_10)?["subscriberCounts"],
        shown["audience"]["statusPages"][2]["subscriberCounts"]
    );
    assert!(!shown.to_string().contains("reader.example"), "{shown}");

    // Limited to some pages, it reaches none of the others.
    let limited = declaring(json!({
        "title": "Down",
        "monitorIds": [monitor],
        "statusPageIds": [page_2, chosen, silent, elsewhere],
    }));
    let audience = &server.preview(&limited).await?["audience"];
    assert_eq!(audience["isScoped"], true);
    assert_eq!(names(audience, "statusPages"), ["Chosen", "page 2"]);
    assert_eq!(
        audience["excludedStatusPages"],
        json!([
            excluded(apples, "Äpfel", "OutsideIncidentScope"),
            excluded(maintenance, "Maintenance", "OutsideIncidentScope"),
            excluded(page_10, "Page 10", "OutsideIncidentScope"),
            excluded(silent, "Silent", "NotificationsOff"),
        ])
    );
    assert_eq!(
        audience["selectedStatusPagesNotListingMonitors"],
        json!([{ "statusPageId": elsewhere, "name": "Search" }])
    );

    // Somebody who may read the labelled pages alone: the others that are told are a number.
    let reader = UserTenantAccessPermission {
        is_sso_sign_in_awaited: false,
        permissions: vec![
            UserPermission::allow("CreateIncidentPublicNote"),
            UserPermission::allow("ReadProjectStatusPage").with_labels([label.to_string()]),
        ],
    };
    let auth = &server.auth;
    auth.resolver.set_user_tenant_permissions(
        &auth.viewer_user_id,
        &auth.project_id,
        reader,
        Vec::new(),
    );
    let shown = server
        .ask(&auth.viewer_token, "preview", &everywhere)
        .await?;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());
    assert_eq!(
        shown.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(shown.header("pragma"), Some("no-cache"));
    let shown = shown.json()?;
    assert_eq!(names(&shown, "statusPages"), ["page 2"]);
    let audience = &shown["audience"];
    assert_eq!(names(audience, "statusPages"), ["page 2"]);
    assert_eq!(audience["hiddenStatusPageCount"], 2);
    assert_eq!(names(audience, "excludedStatusPages"), ["Silent"]);
    for unsaid in ["Page 10", "Äpfel", "Chosen", &page_10.to_string()] {
        assert!(!shown.to_string().contains(unsaid), "{unsaid:?} in {shown}");
    }
    // Nor are they sent such a page's email.
    let mut test = everywhere.clone();
    test["statusPageId"] = json!(page_10);
    let refused = server.ask(&auth.viewer_token, "send-test", &test).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.error()?,
        "This status page would not be sent this notification, or you do not have access to it."
    );
    assert!(server.post.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_page_counts_the_subscribers_it_lets_subscribe() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let monitor = server.monitor("checkout", json!({})).await?;
    let domains = json!({ "allowedSubscriberEmailDomains": "Shop.example, @partner.example;\nother.example" });
    let domains = server.page("Domains", &[monitor], domains).await?;
    let private = json!({ "isPublicStatusPage": false, "limitSubscribersToPrivateUsers": true });
    let private = server.page("Private", &[monitor], private).await?;
    let user = json!({ "statusPageId": private, "email": "in@shop.example" });
    server.record("StatusPagePrivateUser", user).await?;
    let former = json!({
        "statusPageId": private,
        "email": "former@shop.example",
        "deletedAt": "2026-12-01T00:00:00Z",
    });
    server.record("StatusPagePrivateUser", former).await?;

    for (page, email, phone) in [
        (domains, Some("one@SHOP.example"), None),
        (domains, Some("two@eu.partner.example"), None),
        (domains, Some("three@notshop.example"), None),
        (domains, Some("four@elsewhere.example"), None),
        // Somebody with no email address is under no rule about one.
        (domains, None, Some("+4915550100")),
        (private, Some(" In@Shop.example"), None),
        (private, Some("former@shop.example"), None),
        (private, Some("out@shop.example"), None),
        (private, None, Some("+4915550101")),
        (private, Some("in@shop.example"), Some("+4915550102")),
    ] {
        let subscriber = json!({ "subscriberEmail": email, "subscriberPhone": phone });
        server.subscriber(page, subscriber).await?;
    }
    let form = declaring(json!({ "title": "Down", "monitorIds": [monitor] }));
    let shown = server.preview(&form).await?;
    for (page, email, sms) in [(domains, 2, 1), (private, 1, 0)] {
        let counts = &page_of(&shown, page)?["subscriberCounts"];
        assert_eq!(
            (&counts["email"], &counts["sms"]),
            (&json!(email), &json!(sms))
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_preview_says_why_nothing_would_be_sent() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let severity = server.severity().await?;
    let state = server.state_when_declared().await?;
    let shown_on = server.monitor("checkout", json!({})).await?;
    let on_silent = server.monitor("search", json!({})).await?;
    let nowhere = server.monitor("stock", json!({})).await?;
    let page = server.page("Shop", &[shown_on], json!({})).await?;
    let silent = json!({ "sendSubscriberNotifications": false });
    server.page("Silent", &[on_silent], silent).await?;
    let hiding = json!({ "showIncidentsOnStatusPage": false });
    server.page("Hiding", &[nowhere], hiding).await?;

    let quiet = "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated";
    let draft = |monitors: &[Uuid], more: &[(&str, Value)]| {
        let mut incident = json!({ "title": "Down", "monitorIds": monitors });
        for (name, value) in more {
            incident[*name] = value.clone();
        }
        declaring(incident)
    };
    let private = ("isPrivate", json!(true));
    let notify_off = (quiet, json!(false));
    let mut forms = vec![
        (
            draft(&[], &[private.clone(), notify_off.clone()]),
            "NoMonitors",
        ),
        (
            draft(&[shown_on], &[private.clone(), notify_off.clone()]),
            "PrivateIncident",
        ),
        (
            draft(&[shown_on], std::slice::from_ref(&notify_off)),
            "NotifyOff",
        ),
        // What the form says is said before where the incident would be shown.
        (draft(&[nowhere], &[notify_off]), "NotifyOff"),
        (draft(&[on_silent], &[]), "NotificationsOff"),
        (draft(&[on_silent, nowhere], &[]), "NotificationsOff"),
        (draft(&[nowhere], &[]), "NoStatusPages"),
    ];
    for (row, monitors, reason) in [
        (json!({ "isPrivate": true }), vec![], "NoMonitors"),
        (
            json!({ "isPrivate": true }),
            vec![shown_on],
            "HiddenFromStatusPages",
        ),
        (
            json!({ "isVisibleOnStatusPage": false }),
            vec![shown_on],
            "HiddenFromStatusPages",
        ),
        (json!({}), vec![on_silent], "NotificationsOff"),
        (json!({}), vec![nowhere], "NoStatusPages"),
        // Limited to pages that were all deleted since.
        (
            json!({ "isScopedToStatusPages": true }),
            vec![shown_on],
            "NoStatusPages",
        ),
    ] {
        let mut incident = row;
        incident["incidentSeverityId"] = json!(severity);
        incident["currentIncidentStateId"] = json!(state);
        incident["monitors"] = monitors.iter().map(|id| json!({ "_id": id })).collect();
        let incident = server.incident(incident).await?;
        forms.push((writing(incident, "Fixed."), reason));
    }
    for (form, reason) in &forms {
        let shown = server.preview(form).await?;
        assert_eq!(shown["nothingSentReason"], json!(reason), "{form}");
        assert_eq!(shown["statusPages"], json!([]), "{form}");
        let sentence = match *reason {
            "NoMonitors" => "Nothing would be sent: no monitors are attached to this incident.",
            "HiddenFromStatusPages" => "Nothing would be sent: this incident is hidden from status pages.",
            "PrivateIncident" => "Nothing would be sent: private incidents are hidden from all status pages.",
            "NotifyOff" => "Nothing would be sent: 'Notify Status Page Subscribers' is off.",
            "NotificationsOff" => "Nothing would be sent: the status pages that show this incident do not send notifications to their subscribers.",
            _ => "Nothing would be sent: no status page shows this incident now.",
        };
        let refused = server.send_test(form, page).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{form}");
        assert_eq!(refused.error()?, sentence);
    }
    // Whom it would reach is told all the same.
    let private = server.preview(&draft(&[shown_on], &[private])).await?;
    assert_eq!(names(&private["audience"], "statusPages"), ["Shop"]);

    // The project was blocked: none of its pages tells anybody anything.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
        .bind(server.project)
        .execute(&server.pool)
        .await?;
    let shown = server.preview(&draft(&[shown_on], &[])).await?;
    assert_eq!(shown["nothingSentReason"], "NoStatusPages");
    assert_eq!(
        names(&shown["audience"], "statusPages"),
        Vec::<String>::new()
    );
    assert!(server.post.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_form_names_what_is_the_projects_own() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let severity = server.severity().await?;
    let state = server.state_when_declared().await?;
    let monitor = server.monitor("checkout", json!({})).await?;
    let page = server.page("Shop", &[monitor], json!({})).await?;
    let others = json!({ "projectId": server.other_project()?, "color": "#2563eb", "order": 1 });
    let others_label = json!({ "projectId": server.other_project()?, "color": "#2563eb" });
    let others_label = server.named("Label", "Theirs", others_label).await?;
    let others_state = server.named("IncidentState", "Theirs", others.clone());
    let others_state = others_state.await?;
    let others_severity = server.named("IncidentSeverity", "Theirs", others).await?;
    let elsewhere = json!({ "projectId": server.other_project()? });
    let others_monitor = server.monitor("theirs", elsewhere.clone()).await?;
    let others_page = server.page("Theirs", &[], elsewhere).await?;
    let ticket = json!({ "name": "Ticket", "customFieldType": "Number" });
    server.record("IncidentCustomField", ticket).await?;

    // The first thing that is wrong is said.
    let mut incident = json!({
        "title": "Down",
        "incidentSeverityId": others_severity,
        "currentIncidentStateId": others_state,
        "labelIds": [others_label],
        "customFields": { "Ticket": "soon" },
        "monitorIds": [monitor, others_monitor],
        "statusPageIds": [page, others_page],
    });
    for (name, right, refusal) in [
        (
            "monitorIds",
            json!([monitor]),
            "One or more of these monitors were not found in this project.",
        ),
        (
            "statusPageIds",
            json!([page]),
            "One or more of these status pages were not found in this project.",
        ),
        (
            "incidentSeverityId",
            json!(severity),
            "This incident severity was not found in this project.",
        ),
        (
            "currentIncidentStateId",
            json!(state),
            "This incident state was not found in this project.",
        ),
        (
            "labelIds",
            json!([]),
            "One or more of these labels were not found in this project.",
        ),
        ("customFields", json!({ "Ticket": 7 }), "Ticket"),
    ] {
        let form = declaring(incident.clone());
        let refused = server
            .ask(&server.auth.owner_token, "preview", &form)
            .await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{name}");
        let error = refused.error()?;
        assert!(error.contains(refusal), "{name}: {error}");
        incident[name] = right;
    }
    server.preview(&declaring(incident)).await?;

    // An incident of another project, one that is none, one that was deleted, and one the
    // caller may not read are answered alike.
    let label = json!({ "color": "#2563eb" });
    let label = server.named("Label", "EU", label).await?;
    let row = |more: Value| {
        let mut incident = more;
        incident["incidentSeverityId"] = json!(severity);
        incident["currentIncidentStateId"] = json!(state);
        incident["monitors"] = json!([{ "_id": monitor }]);
        incident
    };
    let theirs = server.incident(row(json!({}))).await?;
    sqlx::query(r#"UPDATE "Incident" SET "projectId" = $2 WHERE "_id" = $1"#)
        .bind(theirs)
        .bind(server.other_project()?)
        .execute(&server.pool)
        .await?;
    let deleted = server.incident(row(json!({}))).await?;
    sqlx::query(r#"UPDATE "Incident" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&server.pool)
        .await?;
    let unlabelled = server.incident(row(json!({}))).await?;
    let labelled = json!({ "labels": [{ "_id": label }] });
    let labelled = server.incident(row(labelled)).await?;
    // A private one is for its owners, whatever its labels.
    let private = json!({ "labels": [{ "_id": label }], "isPrivate": true });
    let private = server.incident(row(private)).await?;
    let auth = &server.auth;
    let reader = UserTenantAccessPermission {
        is_sso_sign_in_awaited: false,
        permissions: vec![
            UserPermission::allow("CreateIncidentPublicNote"),
            UserPermission::allow("ReadProjectIncident").with_labels([label.to_string()]),
        ],
    };
    auth.resolver.set_user_tenant_permissions(
        &auth.viewer_user_id,
        &auth.project_id,
        reader,
        Vec::new(),
    );
    for (token, incident) in [
        (&auth.owner_token, theirs),
        (&auth.owner_token, deleted),
        (&auth.owner_token, Uuid::new_v4()),
        (&auth.viewer_token, unlabelled),
        (&auth.viewer_token, private),
    ] {
        let refused = server
            .ask(token, "preview", &writing(incident, "Fixed."))
            .await?;
        assert_eq!(refused.status, StatusCode::NOT_FOUND);
        assert_eq!(refused.error()?, "Incident not found");
    }
    let shown = server
        .ask(&auth.viewer_token, "preview", &writing(labelled, "Fixed."))
        .await?;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());
    Ok(())
}

/// A draft names the monitors that an incident its writer declares may name. One they may not
/// read is answered as one that is none, and nothing of it is told. A status page they may not
/// read is counted, and not named.
#[tokio::test]
async fn a_draft_names_only_what_its_writer_may_read() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let color = json!({ "color": "#2563eb" });
    let ours = server.named("Label", "Ours", color.clone()).await?;
    let theirs = server.named("Label", "Theirs", color).await?;
    // An incident takes it from its monitors, and the email about it says it.
    let region = json!({
        "name": "Region",
        "variableKey": "region",
        "customFieldType": "Text",
        "includeInSubscriberNotifications": true,
        "mapFromResourceType": "Monitor",
        "mapFromCustomFieldName": "Data center",
    });
    server.record("IncidentCustomField", region).await?;
    let checkout = json!({ "customFields": { "Data center": "Frankfurt" } });
    let checkout = server.monitor("checkout", checkout).await?;
    let payroll = json!({ "customFields": { "Data center": "Reykjavik" } });
    let payroll = server.monitor("payroll", payroll).await?;
    let shop = server.page("Shop", &[checkout, payroll], json!({})).await?;
    let staff = server.page("Staff", &[checkout], json!({})).await?;
    for (monitor, page, label) in [(checkout, shop, ours), (payroll, staff, theirs)] {
        let of_monitor = json!({ "monitorId": monitor, "labelId": label });
        server.write("MonitorLabel", of_monitor).await?;
        let of_page = json!({ "statusPageId": page, "labelId": label });
        server.write("StatusPageLabel", of_page).await?;
    }

    let auth = &server.auth;
    let writer_holds = |permissions: Vec<UserPermission>| {
        let held = UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions,
        };
        let (user, project) = (&auth.viewer_user_id, &auth.project_id);
        auth.resolver
            .set_user_tenant_permissions(user, project, held, Vec::new());
    };
    let everywhere = |permission: &str| UserPermission::allow(permission);
    let on_ours =
        |permission: &str| UserPermission::allow(permission).with_labels([ours.to_string()]);
    let draft = |monitors: &[Uuid], pages: &[Uuid]| {
        let incident = json!({ "title": "Down", "monitorIds": monitors, "statusPageIds": pages });
        let mut form = declaring(incident);
        form["statusPageId"] = json!(shop);
        form
    };
    writer_holds(vec![
        on_ours("CreateProjectIncident"),
        on_ours("ReadProjectMonitor"),
        on_ours("ReadProjectStatusPage"),
    ]);
    let theirs_too = draft(&[checkout, payroll], &[]);
    for route in ["preview", "send-test"] {
        let refused = server.ask(&auth.viewer_token, route, &theirs_too).await?;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{route}: {}",
            refused.text()
        );
        assert_eq!(
            refused.error()?,
            "One or more of these monitors were not found in this project.",
            "{route}"
        );
    }
    let form = draft(&[checkout], &[shop, staff]);
    let shown = server.ask(&auth.viewer_token, "preview", &form).await?;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());
    assert!(shown.text().contains("Frankfurt"), "{}", shown.text());
    assert!(!shown.text().contains("Staff"), "{}", shown.text());
    assert_eq!(shown.json()?["audience"]["hiddenStatusPageCount"], 1);
    assert!(server.post.take().is_empty());

    // Whoever reads no monitor at all still declares incidents about them, and sees the email.
    writer_holds(vec![
        everywhere("CreateProjectIncident"),
        everywhere("ReadProjectStatusPage"),
    ]);
    let form = draft(&[checkout, payroll], &[]);
    let shown = server.ask(&auth.viewer_token, "preview", &form).await?;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.text());
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_is_told_and_not_previewed_as_less() -> TestResult {
    let Some(server) = Server::new().await? else {
        return Ok(());
    };
    let severity = server.severity().await?;
    let state = server.state_when_declared().await?;
    let monitor = server.monitor("checkout", json!({})).await?;
    let page = json!({ "smtpConfigId": server.mail_server("mail.shop.example").await? });
    server.page("Shop", &[monitor], page).await?;
    let incident = json!({
        "incidentSeverityId": severity,
        "currentIncidentStateId": state,
        "monitors": [{ "_id": monitor }],
    });
    let incident = server.incident(incident).await?;
    let form = declaring(json!({ "title": "Down", "monitorIds": [monitor] }));
    let note = writing(incident, "Fixed.");
    for (table, forms) in [
        ("IncidentMonitor", &[&note][..]),
        ("IncidentLabel", &[&note]),
        // The email about a new incident does not name its state.
        ("IncidentState", &[&note]),
        ("IncidentCustomField", &[&form, &note]),
        ("MonitorGroupResource", &[&form, &note]),
        ("StatusPageResource", &[&form, &note]),
        ("StatusPageSubscriber", &[&form, &note]),
        ("StatusPageDomain", &[&form, &note]),
        ("ProjectSMTPConfig", &[&form, &note]),
        ("StatusPageSubscriberNotificationTemplate", &[&form, &note]),
    ] {
        let rename = |from: &str, to: &str| {
            sqlx::AssertSqlSafe(format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#))
        };
        sqlx::query(rename(table, "Away"))
            .execute(&server.pool)
            .await?;
        for form in forms {
            let failed = server
                .ask(&server.auth.owner_token, "preview", form)
                .await?;
            assert_unexplained(&failed).map_err(|error| format!("{table}: {error}"))?;
            assert!(!failed.text().contains(table), "{}", failed.text());
        }
        sqlx::query(rename("Away", table))
            .execute(&server.pool)
            .await?;
    }
    for form in [&form, &note] {
        let shown = server.preview(form).await?;
        assert_eq!(names(&shown, "statusPages"), ["Shop"]);
    }
    Ok(())
}
