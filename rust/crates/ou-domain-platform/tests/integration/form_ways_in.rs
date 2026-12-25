//! Forms of one project, and the three ways a visitor can send one in: by its link, on its own
//! domain and on a status page it is on. For tests of what happens to what a visitor wrote.

use crate::common::{send_json, HttpResponse, TestResult};
use axum::http::Method;
use axum::Router;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_domain_platform::status_pages_forms::{FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE};
use ou_domain_platform::testing::TwinStore;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_security::{FormRateLimit, FormRateLimitConfig, InMemoryRateLimitStore};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// How a visitor reaches a form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WayIn {
    Link,
    OwnDomain,
    StatusPage,
}

/// What a form's submission becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Incident,
    Alert,
    ScheduledMaintenance,
}

impl Target {
    /// Its table, which is also how a form names it.
    pub fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    /// The column by which a note, a feed item or a submission names its record.
    pub fn id_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
            Self::ScheduledMaintenance => "scheduledMaintenanceId",
        }
    }
}

/// Every target by the form's link, and an incident form by the other two ways.
pub const WAYS_AND_TARGETS: [(WayIn, Target); 5] = [
    (WayIn::Link, Target::Incident),
    (WayIn::OwnDomain, Target::Incident),
    (WayIn::StatusPage, Target::Incident),
    (WayIn::Link, Target::Alert),
    (WayIn::Link, Target::ScheduledMaintenance),
];

/// A project that takes incidents, alerts and maintenance events from its forms.
pub struct FormProject {
    pub pool: PgPool,
    pub id: Uuid,
    severity_id: Uuid,
    rows: Arc<TwinStore>,
    _database: TestPgDatabase,
}

/// One of its forms.
pub struct TestForm {
    pub id: Uuid,
    share_key: Uuid,
    status_page_id: Uuid,
    domain: String,
}

fn config() -> PlatformConfig {
    PlatformConfig {
        is_billing_enabled: false,
        ..PlatformConfig::default()
    }
}

impl FormProject {
    pub async fn start() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = Self {
            id: Uuid::new_v4(),
            severity_id: Uuid::new_v4(),
            rows: TwinStore::over(pool.clone(), &config()),
            pool,
            _database: database,
        };
        for (table, is_first) in [
            ("IncidentState", "isCreatedState"),
            ("AlertState", "isCreatedState"),
            ("ScheduledMaintenanceState", "isScheduledState"),
        ] {
            let state = json!({ "name": "New", "color": "#f59e0b", "order": 1, is_first: true });
            project.add(table, state).await?;
        }
        for table in ["IncidentSeverity", "AlertSeverity"] {
            let severity = json!({
                "_id": project.severity_id, "name": "High", "color": "#ef4444", "order": 1
            });
            project.add(table, severity).await?;
        }
        Ok(Some(project))
    }

    /// Keeps `row` in `table` as a row of the project, and answers its id.
    pub async fn add(&self, table: &str, mut row: Value) -> TestResult<Uuid> {
        if row["_id"].is_null() {
            row["_id"] = json!(Uuid::new_v4());
        }
        if row["projectId"].is_null() {
            row["projectId"] = json!(self.id);
        }
        let id = serde_json::from_value(row["_id"].clone())?;
        self.rows.seed_row(table, row).await?;
        Ok(id)
    }

    /// A database service with the hooks that number a record, write its feed and check it.
    pub fn service(&self) -> TestResult<Arc<PgService>> {
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(self.pool.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(self.pool.clone()), None),
        )?;
        register_incident_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false).with_postgres(self.pool.clone()),
        )?;
        Ok(Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: config().encryption_secret,
                hooks,
                ..PgServiceConfig::default()
            },
        )))
    }

    /// The platform that serves the project's forms, and turns no visitor away for coming often.
    pub fn platform(&self) -> TestResult<PlatformDomainState> {
        let limits = FormRateLimitConfig {
            submit_per_form_and_ip: 1000,
            submit_per_ip: 1000,
            submit_per_form_limit: 1000,
            ..FormRateLimitConfig::default()
        };
        Ok(PlatformDomainState::with_components(
            config(),
            Arc::new(PgPlatformStore::new(self.pool.clone(), &config())),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(self.service()?)
        .with_form_rate_limit(FormRateLimit::new(
            Arc::new(InMemoryRateLimitStore::new()),
            limits,
        )))
    }

    /// A form named `name` that creates `target`, on a domain of its own and on a status page. It
    /// asks for a title, a description, a name and an email address, and for what `questions` ask.
    pub async fn add_form(
        &self,
        name: &str,
        target: Target,
        questions: &[Value],
        settings: Value,
    ) -> TestResult<TestForm> {
        let mut fields = vec![
            json!({ "id": "title", "source": "TargetField", "label": "Title", "targetField": "title", "isRequired": true }),
            json!({ "id": "description", "source": "TargetField", "label": "Description", "targetField": "description" }),
            json!({ "id": "name", "source": "Submitter", "label": "Name", "submitterField": "Name" }),
            json!({ "id": "email", "source": "Submitter", "label": "Email", "submitterField": "Email" }),
        ];
        if target == Target::ScheduledMaintenance {
            fields.extend([
                json!({ "id": "startsAt", "source": "TargetField", "label": "From", "targetField": "startsAt" }),
                json!({ "id": "endsAt", "source": "TargetField", "label": "To", "targetField": "endsAt" }),
            ]);
        }
        fields.extend_from_slice(questions);
        let mut target_settings = settings;
        match target {
            Target::Incident => target_settings["incidentSeverityId"] = json!(self.severity_id),
            Target::Alert => target_settings["alertSeverityId"] = json!(self.severity_id),
            Target::ScheduledMaintenance => {}
        }
        let share_key = Uuid::new_v4();
        let id = self
            .add(
                "Form",
                json!({
                    "name": name,
                    "shareKey": share_key,
                    "isEnabled": true,
                    "enableFollowUps": true,
                    "targetType": target.table(),
                    "fields": fields,
                    "targetSettings": target_settings,
                }),
            )
            .await?;

        let domain = format!("forms-{}.example.com", id.simple());
        let domain_id = self
            .add(
                "Domain",
                json!({ "domain": domain, "domainVerificationText": id, "isVerified": true }),
            )
            .await?;
        let form_domain = json!({
            "domainId": domain_id,
            "formId": id,
            "subdomain": "",
            "fullDomain": domain,
            "cnameVerificationToken": Uuid::new_v4(),
            "isCnameVerified": true,
        });
        self.add("FormDomain", form_domain).await?;
        let status_page_id = self
            .add(
                "StatusPage",
                json!({ "name": "Status", "isPublicStatusPage": true }),
            )
            .await?;
        sqlx::query(r#"INSERT INTO "StatusPageForm" ("statusPageId", "formId") VALUES ($1, $2)"#)
            .bind(status_page_id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(TestForm {
            id,
            share_key,
            status_page_id,
            domain,
        })
    }

    /// The one record that `form` created, whole, with its id.
    pub async fn record_of(&self, form: &TestForm, target: Target) -> TestResult<(Uuid, Value)> {
        let (table, id_column) = (target.table(), target.id_column());
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT record."_id", to_jsonb(record)
               FROM "{table}" record
               JOIN "FormSubmission" submission ON submission."{id_column}" = record."_id"
               WHERE submission."formId" = $1"#
        )))
        .bind(form.id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The private notes on a record, in the order they were written.
    pub async fn notes_on(&self, target: Target, record_id: Uuid) -> TestResult<Vec<String>> {
        self.texts_on(target, record_id, "InternalNote", "note")
            .await
    }

    /// What the feed of a record says.
    pub async fn feed_of(&self, target: Target, record_id: Uuid) -> TestResult<Vec<String>> {
        self.texts_on(target, record_id, "Feed", "feedInfoInMarkdown")
            .await
    }

    async fn texts_on(
        &self,
        target: Target,
        record_id: Uuid,
        kind: &str,
        column: &str,
    ) -> TestResult<Vec<String>> {
        let (table, id_column) = (target.table(), target.id_column());
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}" FROM "{table}{kind}" WHERE "{id_column}" = $1 ORDER BY "createdAt""#
        )))
        .bind(record_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

impl TestForm {
    /// Posts `body` to what the form answers at `route` (`submit`, `follow-up/reply`).
    pub async fn post(
        &self,
        router: &Router,
        way: WayIn,
        route: &str,
        body: &Value,
    ) -> TestResult<HttpResponse> {
        let own_origin = format!("https://{}", self.domain);
        let page = (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE);
        let (path, headers) = match way {
            WayIn::Link => (
                format!("/api/form/public/{}/{route}", self.share_key),
                vec![("origin", "https://oneuptime.com"), page],
            ),
            WayIn::OwnDomain => (
                format!("/api/form/custom-domain/{route}"),
                vec![
                    ("host", self.domain.as_str()),
                    ("origin", own_origin.as_str()),
                    page,
                ],
            ),
            WayIn::StatusPage => (
                format!(
                    "/api/status-page/forms/{}/{}/{route}",
                    self.status_page_id, self.id
                ),
                Vec::new(),
            ),
        };
        send_json(router, Method::POST, &path, &headers, body).await
    }

    pub async fn submit(
        &self,
        router: &Router,
        way: WayIn,
        answers: &Value,
    ) -> TestResult<HttpResponse> {
        let body = json!({ "data": { "answers": answers } });
        self.post(router, way, "submit", &body).await
    }
}
