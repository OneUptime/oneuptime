//! Each message to the subscribers of a status page is sent again by what the Dashboard's Resend
//! and Retry ask the API for (#18514).

use super::{object, on_a_deep_stack, Page, TestResult};
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

/// The name of a status page, and the kind of a message its subscriber was sent.
type Message = (String, String);

/// A project whose status pages have one subscriber each, whose webhook keeps every message, and
/// the routes its records are changed over, with the hooks of the project's service.
struct Shop {
    page: Page,
    api: Router,
    auth: Arc<InMemoryAuthResolver>,
    posted: Arc<Mutex<Vec<Message>>>,
    severity: Uuid,
    monitor: Uuid,
    /// "Shop status", which shows the monitor.
    status_page: Uuid,
    /// The second states of an incident and of a maintenance event.
    acknowledged: Uuid,
    ongoing: Uuid,
}

impl Shop {
    async fn new() -> TestResult<Option<Self>> {
        let Some(page) = Page::new().await? else {
            return Ok(None);
        };
        let auth = Arc::new(InMemoryAuthResolver::new("subscriber-messages-test"));
        auth.add_project(ProjectAuthState {
            project_id: page.project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let api = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(page.pool.clone(), None)),
            auth_resolver: auth.clone(),
            service_config: PgServiceConfig {
                hooks: page.service.hooks().clone(),
                ..PgServiceConfig::default()
            },
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });

        let project = json!({ "_id": page.project, "name": "Shop" });
        page.row("Project", project).await?;
        let state = |table: &'static str, name: &str, order: i32, flag: &str| {
            let state = json!({ "name": name, "color": "#2563eb", "order": order, flag: true });
            page.row(table, state)
        };
        state("IncidentState", "Identified", 1, "isCreatedState").await?;
        let acknowledged = state("IncidentState", "Acknowledged", 2, "isAcknowledgedState").await?;
        state("IncidentState", "Resolved", 3, "isResolvedState").await?;
        let maintenance = "ScheduledMaintenanceState";
        state(maintenance, "Scheduled", 1, "isScheduledState").await?;
        let ongoing = state(maintenance, "Ongoing", 2, "isOngoingState").await?;
        state(maintenance, "Ended", 3, "isEndedState").await?;
        state(maintenance, "Completed", 4, "isResolvedState").await?;
        let severity = json!({ "name": "Major", "color": "#dc2626", "order": 1 });
        let severity = page.row("IncidentSeverity", severity).await?;
        let status = json!({ "name": "Operational", "color": "#10b981", "priority": 1, "isOperationalState": true });
        let status = page.row("MonitorStatus", status).await?;
        let monitor = json!({ "name": "Checkout", "monitorType": "Website", "currentMonitorStatusId": status });
        let monitor = page.row("Monitor", monitor).await?;
        let mut shop = Self {
            page,
            api,
            auth,
            posted: Arc::default(),
            severity,
            monitor,
            status_page: Uuid::nil(),
            acknowledged,
            ongoing,
        };
        shop.status_page = shop.status_page_called("Shop status").await?;
        Ok(Some(shop))
    }

    /// A status page that shows the monitor, with its subscriber.
    async fn status_page_called(&self, name: &str) -> TestResult<Uuid> {
        let status_page = json!({
            "name": name,
            "isPublicStatusPage": true,
            "sendSubscriberNotifications": true,
            "enableWebhookSubscribers": true,
        });
        let status_page = self.page.row("StatusPage", status_page).await?;
        let resource = json!({ "statusPageId": status_page, "monitorId": self.monitor, "displayName": "Checkout", "order": 1 });
        self.page.row("StatusPageResource", resource).await?;
        let subscriber = json!({
            "statusPageId": status_page,
            "subscriberWebhook": self.webhook().await?,
            "isAddedByTeam": true,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true,
            "isSubscriptionConfirmed": true,
        });
        self.page.row("StatusPageSubscriber", subscriber).await?;
        Ok(status_page)
    }

    /// The address that keeps each message it is sent.
    async fn webhook(&self) -> TestResult<String> {
        let keep = |State(posted): State<Arc<Mutex<Vec<Message>>>>, Json(body): Json<Value>| async move {
            let text = |key: &str| body[key].as_str().unwrap_or_default().to_string();
            let message = (text("statusPageName"), text("eventType"));
            posted.lock().await.push(message);
            StatusCode::OK
        };
        let app = Router::new()
            .route("/hook", post(keep))
            .with_state(Arc::clone(&self.posted));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}/hook", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(address)
    }

    /// An incident, an episode with it, and a maintenance event that is shown on `status_pages`.
    async fn records(&self, status_pages: &[Uuid]) -> TestResult<[Uuid; 3]> {
        let incident = json!({
            "title": "Checkout is down",
            "incidentSeverityId": self.severity,
            "monitors": [{ "_id": self.monitor }],
        });
        let incident = self.create("Incident", incident, json!({})).await?;
        let episode = json!({
            "title": "Checkout outage",
            "incidentSeverityId": self.severity,
            "isVisibleOnStatusPage": true,
            "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated": true,
        });
        let members = json!({ "incidentIdsToAdd": [incident] });
        let episode = self.create("IncidentEpisode", episode, members).await?;
        let event = json!({
            "title": "New database",
            "startsAt": Utc::now() + Duration::hours(1),
            "endsAt": Utc::now() + Duration::hours(2),
            "monitors": [{ "_id": self.monitor }],
            "statusPages": listed(status_pages),
            "shouldStatusPageSubscribersBeNotifiedOnEventCreated": true,
        });
        let event = self
            .create("ScheduledMaintenance", event, json!({}))
            .await?;
        Ok([incident, episode, event])
    }

    /// Creates a record as the Dashboard and the API do.
    async fn create(&self, table: &str, record: Value, misc: Value) -> TestResult<Uuid> {
        self.page.create(table, record, misc).await
    }

    /// Runs one job, and takes the messages that were sent since the last time, page by page.
    async fn sent_by(&self, job: SubscriberNotificationJobKind) -> TestResult<Vec<Message>> {
        run_subscriber_notification_job(&self.page.deps, &JobDeadline::none(), job)
            .await
            .map_err(|err| err.to_string())?;
        let mut sent = std::mem::take(&mut *self.posted.lock().await);
        sent.sort();
        Ok(sent)
    }

    /// The columns `of` of a row, as they are stored.
    async fn stored(&self, (table, id): (&str, Uuid), of: &[&str]) -> TestResult<Value> {
        let columns: Vec<String> = of
            .iter()
            .map(|name| format!("'{name}', \"{name}\""))
            .collect();
        let sql = format!(
            r#"SELECT jsonb_build_object({}) FROM "{table}" WHERE "_id" = $1"#,
            columns.join(", ")
        );
        let stored = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
        Ok(stored.bind(id).fetch_one(&self.page.pool).await?)
    }

    /// Writes `values` into a row as they are.
    async fn store(&self, (table, id): (&str, Uuid), values: Value) -> TestResult {
        let values = object(values);
        let columns: Vec<String> = values.keys().map(|name| format!("\"{name}\"")).collect();
        let columns = columns.join(", ");
        let sql = format!(
            r#"UPDATE "{table}" SET ({columns}) =
                   (SELECT {columns} FROM json_populate_record(NULL::"{table}", $1::json))
               WHERE "_id" = $2"#
        );
        let update = sqlx::query(sqlx::AssertSqlSafe(sql));
        update
            .bind(Value::Object(values))
            .bind(id)
            .execute(&self.page.pool)
            .await?;
        Ok(())
    }

    /// The session of somebody who has `role` in the project.
    async fn session_of(&self, role: &str) -> TestResult<String> {
        let person = json!({ "name": role, "email": format!("{role}@example.com") });
        let user = self.page.row("User", person).await?.to_string();
        let projects = UserGlobalAccessPermission {
            project_ids: vec![self.page.project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        };
        self.auth
            .set_user_global_permissions(user.as_str(), projects);
        let held = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(role)],
            is_sso_sign_in_awaited: false,
        };
        self.auth.set_user_tenant_permissions(
            user.as_str(),
            self.page.project.to_string(),
            held,
            Vec::new(),
        );
        Ok(self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: Some(format!("session-{role}")),
            is_master_admin: false,
            exp: None,
        })?)
    }

    /// Asks for a change of the record at `path` as the Dashboard does: what is answered.
    async fn put(
        &self,
        session: &str,
        path: &str,
        data: Value,
        misc: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let change = json!({ "data": data, "miscDataProps": misc });
        let request = Request::put(format!("/api/{path}"))
            .header("authorization", format!("Bearer {session}"))
            .header("tenantid", self.page.project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&change)?))?;
        let response = self.api.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }
}

/// Records as a list of another record names them.
fn listed(ids: &[Uuid]) -> Vec<Value> {
    ids.iter().map(|id| json!({ "_id": id })).collect()
}

/// One message to the subscriber of each of `pages`.
fn to(pages: &[&str], kind: SubscriberNotificationJobKind) -> Vec<Message> {
    // A webhook calls a message as its job is called here.
    let kind = format!("{kind:?}");
    let messages = pages.iter().map(|page| (page.to_string(), kind.clone()));
    messages.collect()
}

const CREATED: &str = "subscriberNotificationStatusOnIncidentCreated";
const BOTH: [&str; 2] = ["Partner status", "Shop status"];

/// What Resend and Retry ask for on each of the Dashboard's pages that offer them, after a message
/// that went out and after one that failed.
#[test]
fn every_message_is_sent_again_as_the_dashboard_asks_for_it() -> TestResult {
    use SubscriberNotificationJobKind as Kind;
    on_a_deep_stack(|| async {
        let Some(shop) = Shop::new().await? else {
            return Ok(());
        };
        let partner = shop.status_page_called("Partner status").await?;
        let both = [shop.status_page, partner];
        let [incident, episode, event] = shop.records(&both).await?;
        let postmortem = json!({
            "postmortemNote": "A certificate had expired.",
            "showPostmortemOnStatusPage": true,
            "notifySubscribersOnPostmortemPublished": true,
        });
        shop.store(("Incident", incident), postmortem).await?;
        let new = |table: &'static str, record: Value| shop.create(table, record, json!({}));
        let acknowledged = json!({
            "incidentId": incident,
            "incidentStateId": shop.acknowledged,
            "shouldStatusPageSubscribersBeNotified": true,
        });
        let acknowledged = new("IncidentStateTimeline", acknowledged).await?;
        let begun = json!({
            "scheduledMaintenanceId": event,
            "scheduledMaintenanceStateId": shop.ongoing,
            "shouldStatusPageSubscribersBeNotified": true,
        });
        let begun = new("ScheduledMaintenanceStateTimeline", begun).await?;
        let announcement = json!({
            "title": "We are moving",
            "description": "The office is closed on Monday.",
            "showAnnouncementAt": Utc::now() - Duration::hours(1),
            "statusPages": listed(&both),
            "shouldStatusPageSubscribersBeNotified": true,
        });
        let announcement = new("StatusPageAnnouncement", announcement).await?;
        let note = |table: &'static str, record: &str, id: Uuid| {
            let note = json!({
                record: id,
                "note": "We look into it.",
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
            });
            new(table, note)
        };
        let of_incident = note("IncidentPublicNote", "incidentId", incident).await?;
        let of_episode = note("IncidentEpisodePublicNote", "incidentEpisodeId", episode).await?;
        let notes_of_events = "ScheduledMaintenancePublicNote";
        let of_event = note(notes_of_events, "scheduledMaintenanceId", event).await?;

        // Subscribers have heard all of it once, in the order in which it happened.
        for kind in [
            Kind::IncidentCreated,
            Kind::IncidentStateChanged,
            Kind::IncidentNoteCreated,
            Kind::IncidentPostmortemPublished,
            Kind::EpisodeCreated,
            Kind::EpisodeStateChanged,
            Kind::EpisodeNoteCreated,
            Kind::ScheduledMaintenanceCreated,
            Kind::ScheduledMaintenanceStateChanged,
            Kind::ScheduledMaintenanceNoteCreated,
            Kind::AnnouncementCreated,
        ] {
            shop.sent_by(kind).await?;
        }

        let queued = json!("Notification queued for resending");
        let said = "subscriberNotificationStatusMessage";
        let note_said = "subscriberNotificationStatusMessageOnNoteUpdated";
        let member = shop.session_of("ProjectMember").await?;
        for (path, row, status, beside, misc, kind) in [
            (
                "incident",
                ("Incident", incident),
                CREATED,
                json!({ "_id": incident }),
                json!({ "resendIncidentCreatedToAllStatusPages": true }),
                Kind::IncidentCreated,
            ),
            (
                "incident",
                ("Incident", incident),
                "subscriberNotificationStatusOnPostmortemPublished",
                json!({ "subscriberNotificationStatusMessageOnPostmortemPublished": queued }),
                json!({}),
                Kind::IncidentPostmortemPublished,
            ),
            (
                "incident-state-timeline",
                ("IncidentStateTimeline", acknowledged),
                "subscriberNotificationStatus",
                json!({ said: null }),
                json!({}),
                Kind::IncidentStateChanged,
            ),
            (
                "scheduled-maintenance",
                ("ScheduledMaintenance", event),
                "subscriberNotificationStatusOnEventScheduled",
                json!({ said: queued }),
                json!({}),
                Kind::ScheduledMaintenanceCreated,
            ),
            (
                "scheduled-maintenance-state-timeline",
                ("ScheduledMaintenanceStateTimeline", begun),
                "subscriberNotificationStatus",
                json!({ said: null }),
                json!({}),
                Kind::ScheduledMaintenanceStateChanged,
            ),
            (
                "status-page-announcement",
                ("StatusPageAnnouncement", announcement),
                "subscriberNotificationStatus",
                json!({ said: queued }),
                json!({}),
                Kind::AnnouncementCreated,
            ),
            (
                "status-page-announcement",
                ("StatusPageAnnouncement", announcement),
                "subscriberNotificationStatusOnAnnouncementUpdated",
                json!({ "subscriberNotificationStatusMessageOnAnnouncementUpdated": queued }),
                json!({}),
                Kind::AnnouncementUpdated,
            ),
            (
                "incident-public-note",
                ("IncidentPublicNote", of_incident),
                "subscriberNotificationStatusOnNoteCreated",
                json!({ said: null }),
                json!({}),
                Kind::IncidentNoteCreated,
            ),
            (
                "incident-public-note",
                ("IncidentPublicNote", of_incident),
                "subscriberNotificationStatusOnNoteUpdated",
                json!({ note_said: queued }),
                json!({}),
                Kind::IncidentNoteUpdated,
            ),
            (
                "incident-episode-public-note",
                ("IncidentEpisodePublicNote", of_episode),
                "subscriberNotificationStatusOnNoteCreated",
                json!({ said: null }),
                json!({}),
                Kind::EpisodeNoteCreated,
            ),
            (
                "incident-episode-public-note",
                ("IncidentEpisodePublicNote", of_episode),
                "subscriberNotificationStatusOnNoteUpdated",
                json!({ note_said: queued }),
                json!({}),
                Kind::EpisodeNoteUpdated,
            ),
            (
                "scheduled-maintenance-public-note",
                (notes_of_events, of_event),
                "subscriberNotificationStatusOnNoteCreated",
                json!({ said: null }),
                json!({}),
                Kind::ScheduledMaintenanceNoteCreated,
            ),
            (
                "scheduled-maintenance-public-note",
                (notes_of_events, of_event),
                "subscriberNotificationStatusOnNoteUpdated",
                json!({ note_said: queued }),
                json!({}),
                Kind::ScheduledMaintenanceNoteUpdated,
            ),
        ] {
            for before in ["Success", "Failed"] {
                let what = format!("{kind:?} after {before}");
                shop.store(row, json!({ status: before })).await?;
                let mut data = beside.clone();
                data[status] = json!("Pending");
                let path = format!("{path}/{}", row.1);
                let (answered, answer) = shop.put(&member, &path, data, misc.clone()).await?;
                assert_eq!(answered, StatusCode::OK, "{what}: {answer}");
                let stored = shop.stored(row, &[status]).await?;
                assert_eq!(stored, json!({ status: "Pending" }), "{what}");
                assert_eq!(shop.sent_by(kind).await?, to(&BOTH, kind), "{what}");
                let stored = shop.stored(row, &[status]).await?;
                assert_eq!(stored, json!({ status: "Success" }), "{what}");
            }
        }
        Ok(())
    })
}

/// An announcement that is made without notifying subscribers says so from the start, and not
/// "Sending Soon" until it is shown (#20514).
#[test]
fn an_announcement_that_tells_nobody_says_so_from_the_start() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(shop) = Shop::new().await? else {
            return Ok(());
        };
        let skipped =
            "Notifications skipped as subscribers are not to be notified for this announcement.";
        for (tells, status, reason) in [
            (json!(false), "Skipped", json!(skipped)),
            (json!(true), "Pending", Value::Null),
        ] {
            let announcement = json!({
                "title": "We are moving",
                "description": "The office is closed on Monday.",
                "showAnnouncementAt": Utc::now() + Duration::days(7),
                "statusPages": listed(&[shop.status_page]),
                "shouldStatusPageSubscribersBeNotified": tells,
            });
            let table = "StatusPageAnnouncement";
            let made = shop.create(table, announcement, json!({})).await?;
            let [says, why] = [
                "subscriberNotificationStatus",
                "subscriberNotificationStatusMessage",
            ];
            let stored = shop.stored((table, made), &[says, why]).await?;
            assert_eq!(stored, json!({ says: status, why: reason }), "{tells}");
        }
        Ok(())
    })
}

/// The incident keeps a record of the pages that were told of it, which a send leaves out: whether
/// it is emptied decides whom Resend and Retry reach.
#[test]
fn a_new_incident_is_told_again_to_the_pages_that_were_asked_for() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(shop) = Shop::new().await? else {
            return Ok(());
        };
        shop.status_page_called("Partner status").await?;
        let [incident, ..] = shop.records(&[shop.status_page]).await?;
        let row = ("Incident", incident);
        let path = format!("incident/{incident}");
        let member = shop.session_of("ProjectMember").await?;
        let told = "statusPagesNotifiedOnCreation";
        let as_before = |status: &str| json!({ CREATED: status, told: [shop.status_page] });
        let to_all = json!({ "resendIncidentCreatedToAllStatusPages": true });

        let conflicting = "A request to send the incident-created notification to every status page again cannot also set its status. Leave the status out.";
        let on_its_way = "The notification that this incident was created is queued or being sent right now. Wait until it has finished, then send it again.";
        let never_sent = "Subscribers were never sent the notification that this incident was created (it was skipped), so there is nothing to send again.";
        for (before, asked, refusal) in [
            ("Success", json!("Skipped"), conflicting),
            ("Failed", json!("Success"), conflicting),
            ("Failed", Value::Null, conflicting),
            ("Skipped", json!("Pending"), never_sent),
            ("Pending", json!("Pending"), on_its_way),
            ("InProgress", json!("Pending"), on_its_way),
        ] {
            shop.store(row, as_before(before)).await?;
            let data = json!({ CREATED: asked });
            let answer = shop.put(&member, &path, data, to_all.clone()).await?;
            let refused = (StatusCode::BAD_REQUEST, json!({ "error": refusal }));
            assert_eq!(answer, refused, "{before} {asked}");
            let stored = shop.stored(row, &[CREATED, told]).await?;
            assert_eq!(stored, as_before(before), "{before} {asked}");
        }
        // Somebody who may only read incidents.
        shop.store(row, as_before("Success")).await?;
        let viewer = shop.session_of("Viewer").await?;
        let pending = json!({ CREATED: "Pending" });
        let (answered, answer) = shop
            .put(&viewer, &path, pending.clone(), to_all.clone())
            .await?;
        assert_eq!(answered, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        let stored = shop.stored(row, &[CREATED, told]).await?;
        assert_eq!(stored, as_before("Success"));

        for (before, misc, reached) in [
            ("Success", to_all.clone(), &BOTH[..]),
            ("Failed", to_all, &BOTH[..]),
            // The status alone: Retry goes on after the pages that were told.
            ("Failed", json!({}), &BOTH[..1]),
            ("Success", json!({}), &BOTH[..]),
            ("Skipped", json!({}), &BOTH[..]),
        ] {
            let what = format!("{before} {misc}");
            shop.store(row, as_before(before)).await?;
            let (answered, answer) = shop.put(&member, &path, pending.clone(), misc).await?;
            assert_eq!(answered, StatusCode::OK, "{what}: {answer}");
            let still_told = if reached.len() == BOTH.len() {
                json!([])
            } else {
                json!([shop.status_page])
            };
            let stored = shop.stored(row, &[CREATED, told]).await?;
            let waits = json!({ CREATED: "Pending", told: still_told });
            assert_eq!(stored, waits, "{what}");
            let kind = SubscriberNotificationJobKind::IncidentCreated;
            assert_eq!(shop.sent_by(kind).await?, to(reached, kind), "{what}");
        }

        // A hidden incident is shown, and its subscribers are to be told of it: also then a
        // status that the request sets itself is the one it gets.
        let shown = "isVisibleOnStatusPage";
        let publish = json!({ "notifySubscribersOfIncidentCreatedOnPublish": true });
        for (data, status) in [
            (json!({ shown: true, CREATED: "Skipped" }), "Skipped"),
            (json!({ shown: true }), "Pending"),
        ] {
            let hidden = json!({ shown: false, CREATED: "Skipped" });
            shop.store(row, hidden).await?;
            let (answered, answer) = shop.put(&member, &path, data, publish.clone()).await?;
            assert_eq!(answered, StatusCode::OK, "{status}: {answer}");
            let stored = shop.stored(row, &[shown, CREATED]).await?;
            assert_eq!(stored, json!({ shown: true, CREATED: status }));
        }
        Ok(())
    })
}
