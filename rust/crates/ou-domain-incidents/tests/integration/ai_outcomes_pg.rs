//! AI Results (`POST /ai-activity/outcomes` and `/ai-activity/outcomes/records`, #15183) on a
//! real PostgreSQL, through the router, as the Dashboard asks them: the Data Security parts -
//! OneUptime AI's proposals, its analyses, its verdicts on issues and the leaks pull requests'
//! production reviews caught - counted from the rows in the database and opened as the records
//! they count, as Node's `AiOutcomesReader`, `AiOutcomesIssueVerdicts` and `AiOutcomesLeaks` read
//! them; a part the caller may not read refused; and every incident an AI number is about read
//! as the caller may read it, its labels included.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::testing::store_record;
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_wire::HEADER_TENANT_ID;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "ai-outcomes-test-secret";
pub(crate) const CANNOT_READ: &str =
    "Your role cannot read what this number counts. A Project Admin can give you access.";

/// The moment the page is read: a Wednesday afternoon. The window is the twelve weeks of UTC
/// days ending with today, its last week from Thursday 2026-03-12.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 18, 15, 0, 0)
        .single()
        .unwrap_or_default()
}

pub(crate) fn ago(duration: Duration) -> DateTime<Utc> {
    now() - duration
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) struct World {
    pub(crate) pool: PgPool,
    pub(crate) resolver: Arc<InMemoryAuthResolver>,
    router: Router,
    pub(crate) project: Uuid,
    state_id: Uuid,
    severity: Uuid,
}

fn service(pool: &PgPool, hooks: PgHookRegistry) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )
}

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

async fn world() -> TestResult<Option<(ou_testkit::TestPgDatabase, World)>> {
    world_with(PgHookRegistry::new()).await
}

/// A project on a server whose records have `hooks`.
pub(crate) async fn world_with(
    hooks: PgHookRegistry,
) -> TestResult<Option<(ou_testkit::TestPgDatabase, World)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let [project, state_id, severity] = [(); 3].map(|()| Uuid::new_v4());
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'AI Results', $1::text, NOW(), NOW())"#,
        &[project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Identified', $1::text, '#000000', 1, TRUE, FALSE, FALSE, NOW(), NOW())"#,
        &[state_id, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev 1', $1::text, '#000000', 1, NOW(), NOW())"#,
        &[severity, project],
    )
    .await?;
    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let state = IncidentsDomainState::new(
        resolver.clone(),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        SECRET,
        Arc::new(ManualClock::new(now())),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::new(service(&pool, hooks)));
    Ok(Some((
        database,
        World {
            pool,
            resolver,
            router: build_router(state),
            project,
            state_id,
            severity,
        },
    )))
}

impl World {
    /// A person of the project holding `permissions` there, with their headers.
    pub(crate) async fn person(&self, permissions: Vec<UserPermission>) -> TestResult<HeaderMap> {
        self.person_with_id(Uuid::new_v4(), permissions).await
    }

    /// The person `user` of the project, holding `permissions` there, with their headers.
    pub(crate) async fn person_with_id(
        &self,
        user: Uuid,
        permissions: Vec<UserPermission>,
    ) -> TestResult<HeaderMap> {
        exec(
            &self.pool,
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $1::text || '@example.com', 'Person', $1::text, NOW(), NOW())"#,
            &[user],
        )
        .await?;
        self.resolver.set_user_global_permissions(
            user.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![self.project.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        self.resolver.set_user_tenant_permissions(
            user.to_string(),
            self.project.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}"))?,
        );
        headers.insert(
            HEADER_TENANT_ID,
            HeaderValue::from_str(&self.project.to_string())?,
        );
        Ok(headers)
    }

    pub(crate) async fn owner(&self) -> TestResult<HeaderMap> {
        self.person(vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::allow("ProjectAdmin"),
        ])
        .await
    }

    pub(crate) async fn post(
        &self,
        path: &str,
        headers: &HeaderMap,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let mut request = Request::builder().method(Method::POST).uri(path);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let request = request
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    pub(crate) async fn outcomes(&self, headers: &HeaderMap) -> TestResult<Value> {
        let (status, body) = self
            .post("/ai-activity/outcomes", headers, json!({}))
            .await?;
        if status != StatusCode::OK {
            return Err(format!("{status}: {body}").into());
        }
        Ok(body)
    }

    pub(crate) async fn records(
        &self,
        headers: &HeaderMap,
        ask: Value,
    ) -> TestResult<(StatusCode, Value)> {
        self.post("/ai-activity/outcomes/records", headers, ask)
            .await
    }

    async fn store(&self, public_by_design: bool) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "isPublicByDesign", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Store', $1::text, 'S3Bucket', $3, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(public_by_design)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn issue(
        &self,
        store: Uuid,
        title: &str,
        check_id: &str,
        status: &str,
        verdict: Option<&str>,
        analyzed_at: Option<DateTime<Utc>>,
        first_detected_at: DateTime<Utc>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "severity", "status", "aiVerdict", "aiAnalyzedAt",
                   "firstDetectedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, $4, $5, 'High', $6, $7, $8, $9, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(store)
        .bind(check_id)
        .bind(title)
        .bind(status)
        .bind(verdict)
        .bind(analyzed_at)
        .bind(first_detected_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A proposal for `issue`, settled as `status` says at `settled_at` (its `appliedAt`,
    /// `failedAt` or `dismissedAt`).
    #[allow(clippy::too_many_arguments)]
    async fn proposal(
        &self,
        issue: Uuid,
        title: &str,
        kind: &str,
        status: &str,
        settled_at: Option<DateTime<Utc>>,
        verified_at: Option<DateTime<Utc>>,
        approved_by: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let column = match status {
            "Failed" => "failedAt",
            "Dismissed" => "dismissedAt",
            _ => "appliedAt",
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId",
                   "dataSecurityIssueId", "kind", "work", "safety", "status", "title", "planKey",
                   "planFingerprint", "autonomy", "{column}", "verifiedAt", "approvedByUserId",
                   "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Telemetry', 'Safe', $5, $6, $1::text, $1::text, 'Ask',
                   $7, $8, $9, NOW(), NOW())"#
        )))
        .bind(id)
        .bind(self.project)
        .bind(issue)
        .bind(kind)
        .bind(status)
        .bind(title)
        .bind(settled_at)
        .bind(verified_at)
        .bind(approved_by)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn analysis(
        &self,
        issue: Uuid,
        store: Uuid,
        did_analyze: bool,
        at: DateTime<Utc>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiDecision" ("_id", "version", "projectId",
                   "dataSecurityIssueId", "dataStoreId", "didAnalyze", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $6)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(issue)
        .bind(store)
        .bind(did_analyze)
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn repository(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        exec(
            &self.pool,
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                   "repositoryHostedAt", "organizationName", "repositoryName", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'checkout', $1::text, 'GitHub', 'acme', 'checkout', NOW(), NOW())"#,
            &[id, self.project],
        )
        .await?;
        Ok(id)
    }

    /// A pull request's production review that caught `leaks` (`ProductionReviewTaskContext`).
    async fn review(
        &self,
        repository: Uuid,
        number: i64,
        title: &str,
        leaks: Value,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let task_context = json!({
            "github": {
                "codeRepositoryId": repository.to_string(),
                "installationId": "12",
                "organizationName": "acme",
                "repositoryName": "checkout",
                "commandType": "ProductionReview",
                "pullRequestNumber": number,
            },
            "productionReview": {
                "requestNumber": 2,
                "requestedAt": iso(ago(Duration::days(3))),
                "headSha": "abc123",
                "caughtLeaks": leaks,
            },
        });
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                   "codeFixTaskType", "taskContext", "title", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'GitHubPullRequestProductionReview', $3,
                   $4, $5, $6)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(task_context)
        .bind(title)
        .bind(ago(Duration::days(4)))
        .bind(ago(Duration::hours(1)))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// An incident labelled `label`, when one is given.
    pub(crate) async fn incident(&self, title: &str, label: Option<Uuid>) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId",
                   "incidentSeverityId", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $1::text, $4, $5, 1, 'System', $6, $6)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(title)
        .bind(self.state_id)
        .bind(self.severity)
        .bind(ago(Duration::days(2)))
        .execute(&self.pool)
        .await?;
        if let Some(label) = label {
            exec(
                &self.pool,
                r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#,
                &[id, label],
            )
            .await?;
        }
        Ok(id)
    }

    /// A fix task of `incident` (none for an exception's), a later turn of it (a reply, which
    /// names no incident), and the verified pull request that later turn opened.
    pub(crate) async fn fix_pull_request(
        &self,
        incident: Option<Uuid>,
        title: &str,
    ) -> TestResult<Uuid> {
        let [first_turn, reply, pull_request] = [(); 3].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                   "triggeredByIncidentId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4, $4)"#,
        )
        .bind(first_turn)
        .bind(self.project)
        .bind(incident)
        .bind(ago(Duration::hours(6)))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                   "codeTaskId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4, $4)"#,
        )
        .bind(reply)
        .bind(self.project)
        .bind(first_turn)
        .bind(ago(Duration::hours(5)))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "title",
                   "pullRequestNumber", "pullRequestUrl", "aiRunId", "productionStatus",
                   "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 7, 'https://github.com/acme/checkout/pull/7', $4,
                   'Verified', $5, $5)"#,
        )
        .bind(pull_request)
        .bind(self.project)
        .bind(title)
        .bind(reply)
        .bind(ago(Duration::hours(4)))
        .execute(&self.pool)
        .await?;
        Ok(pull_request)
    }

    pub(crate) async fn label(&self, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, '#000000', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Stores a record of the project, and answers its id.
    pub(crate) async fn keep(&self, table: &str, row: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut record = json!({ "_id": id, "version": 1, "projectId": self.project });
        if let (Value::Object(record), Value::Object(row)) = (&mut record, row) {
            record.extend(row);
            store_record(&self.pool, table, record).await?;
        }
        Ok(id)
    }

    /// An investigation of `incident` that a person confirmed.
    async fn confirmed_investigation(&self, incident: Uuid, at: DateTime<Utc>) -> TestResult<Uuid> {
        let run = json!({
            "runType": "Investigation",
            "status": "Completed",
            "humanVerdict": "Confirmed",
            "modelName": "gpt-5.1",
            "analysisTldr": "The deploy at 14:02 broke checkout.",
            "triggeredByIncidentId": incident,
            "createdAt": iso(at),
        });
        self.keep("AIRun", run).await
    }
}

pub(crate) fn ids_of(records: &Value) -> Vec<String> {
    records
        .as_array()
        .map(|records| {
            records
                .iter()
                .filter_map(|record| record["id"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The project's Data Security work, as the page and its records read it: the proposals that
/// settled in the window by the date each settled, the issues analyzed once each, OneUptime AI's
/// verdicts against what people decided, and the leaks reviews caught against the issues found
/// after - each in its week.
#[tokio::test]
async fn data_security_is_counted_and_opened_from_the_rows_in_the_database() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let owner = w.owner().await?;
    let approver = Uuid::new_v4();
    exec(
        &w.pool,
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $1::text || '@example.com', 'Approver', $1::text, NOW(), NOW())"#,
        &[approver],
    )
    .await?;
    let store = w.store(false).await?;
    let public_store = w.store(true).await?;
    // A leak check's issue, analyzed, Real, fixed.
    let logs_public = w
        .issue(
            store,
            "Bucket logs are public",
            "public-read",
            "Resolved",
            Some("Real"),
            Some(ago(Duration::days(1))),
            ago(Duration::days(3)),
        )
        .await?;
    // Likely by design, resolved, on a store marked public by design: agreed.
    let open_data = w
        .issue(
            public_store,
            "Open data set is readable",
            "unused-store",
            "Resolved",
            Some("LikelyByDesign"),
            Some(ago(Duration::days(2))),
            ago(Duration::days(20)),
        )
        .await?;
    // Real, marked not an issue: disagreed, in the week before.
    let old_table = w
        .issue(
            store,
            "Old table",
            "unused-store",
            "Not an issue",
            Some("Real"),
            Some(ago(Duration::days(9))),
            ago(Duration::days(100)),
        )
        .await?;
    // A leak found after it shipped; OneUptime AI could not tell.
    let secrets = w
        .issue(
            store,
            "Secrets in checkout logs",
            "secrets-in-telemetry",
            "Open",
            Some("CannotTell"),
            Some(ago(Duration::days(1))),
            ago(Duration::days(1)),
        )
        .await?;

    let proven = w
        .proposal(
            logs_public,
            "Scrub card numbers from checkout logs",
            "ScrubTelemetry",
            "Applied",
            Some(ago(Duration::days(2))),
            Some(ago(Duration::days(1))),
            Some(approver),
        )
        .await?;
    let dismissed = w
        .proposal(
            open_data,
            "Block public access",
            "BlockPublicAccess",
            "Dismissed",
            Some(ago(Duration::days(1))),
            None,
            None,
        )
        .await?;
    w.proposal(
        old_table,
        "Block public access",
        "BlockPublicAccess",
        "Failed",
        Some(ago(Duration::days(8))),
        None,
        None,
    )
    .await?;
    // Waiting for a person, and one settled before the window: neither counts.
    w.proposal(
        logs_public,
        "Scrub",
        "ScrubTelemetry",
        "Proposed",
        None,
        None,
        None,
    )
    .await?;
    w.proposal(
        open_data,
        "Old change",
        "ScrubTelemetry",
        "AppliedWithoutAsking",
        Some(ago(Duration::days(100))),
        None,
        None,
    )
    .await?;

    let first_analysis = w
        .analysis(logs_public, store, true, ago(Duration::days(2)))
        .await?;
    w.analysis(logs_public, store, true, ago(Duration::days(1)))
        .await?;
    w.analysis(open_data, public_store, false, ago(Duration::days(1)))
        .await?;
    let old_analysis = w
        .analysis(old_table, store, true, ago(Duration::days(9)))
        .await?;

    let repository = w.repository().await?;
    let review = w
        .review(
            repository,
            42,
            "Add checkout logging",
            json!([
                { "key": "k1", "kind": "Secret", "checkId": "secrets-in-telemetry", "isBlocking": true,
                  "at": iso(ago(Duration::days(2))), "fixedAt": iso(ago(Duration::days(1))) },
                { "key": "k2", "kind": "PersonalData", "checkId": "sensitive-data-in-telemetry",
                  "isBlocking": false, "at": iso(ago(Duration::days(3))) },
                { "key": "k3", "checkId": "plaintext-passwords", "at": 7 }
            ]),
        )
        .await?;

    let outcomes = w.outcomes(&owner).await?;
    assert_eq!(
        outcomes["dataSecurity"],
        json!({
            "issuesAnalyzed": 2,
            "changes": { "proven": 1, "waiting": 0, "undone": 0, "failed": 1 },
            "proposals": { "approved": 1, "dismissed": 1 },
            "kinds": [
                { "kind": "ScrubTelemetry", "proven": 1, "waiting": 0, "undone": 0, "failed": 0, "approved": 1, "dismissed": 0 },
                { "kind": "BlockPublicAccess", "proven": 0, "waiting": 0, "undone": 0, "failed": 1, "approved": 0, "dismissed": 1 },
            ],
            // Opened three days ago, its check passed a day ago.
            "medianMinutesToCheckPassed": 2880,
            "issuesCheckPassed": 1,
        })
    );
    assert_eq!(
        outcomes["issueVerdicts"],
        json!({
            "agreed": 2, "disagreed": 1, "waiting": 0, "cannotTell": 1,
            "real": 2, "likelyByDesign": 1, "likelyWrongFinding": 0,
        })
    );
    assert_eq!(
        outcomes["leaks"],
        json!({ "fixed": 1, "open": 1, "foundAfter": 2 })
    );
    assert_eq!(outcomes["windowStart"], "2025-12-25T00:00:00.000Z");
    assert_eq!(outcomes["windowEnd"], "2026-03-18T15:00:00.000Z");
    assert_eq!(outcomes["isPartial"], false);
    let weeks = outcomes["weeks"].as_array().ok_or("weeks")?;
    assert_eq!(weeks.len(), 12);
    assert_eq!(weeks[11]["weekStart"], "2026-03-12");
    assert_eq!(weeks[11]["dataSecurityChangesProven"], 1);
    assert_eq!(weeks[11]["dataSecurityChangesMade"], 1);
    assert_eq!(weeks[11]["verdictsAgreed"], 2);
    assert_eq!(weeks[11]["verdictsDecided"], 2);
    assert_eq!(weeks[11]["leaksCaught"], 2);
    assert_eq!(weeks[11]["leaksCounted"], 4);
    assert_eq!(weeks[10]["weekStart"], "2026-03-05");
    assert_eq!(weeks[10]["dataSecurityChangesMade"], 0);
    assert_eq!(weeks[10]["verdictsDecided"], 1);
    assert_eq!(weeks[10]["verdictsAgreed"], 0);

    let (status, body) = w
        .records(
            &owner,
            json!({ "part": "dataSecurityChanges", "outcome": "proven" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "part": "dataSecurityChanges",
            "outcome": "proven",
            "total": 1,
            "nextSkip": null,
            "records": [{
                "id": proven.to_string(),
                "at": iso(ago(Duration::days(2))),
                "dataSecurityIssue": { "id": logs_public.to_string(), "title": "Bucket logs are public" },
                "proposalTitle": "Scrub card numbers from checkout logs",
                "proposalKind": "ScrubTelemetry",
            }],
        })
    );
    let (_, body) = w
        .records(
            &owner,
            json!({ "part": "dataSecurityProposals", "outcome": "dismissed" }),
        )
        .await?;
    assert_eq!(ids_of(&body["records"]), vec![dismissed.to_string()]);
    assert_eq!(
        body["records"][0]["dataSecurityIssue"]["title"],
        "Open data set is readable"
    );
    // The number as it was counted three days ago: the change was made since.
    let (_, body) = w
        .records(
            &owner,
            json!({
                "part": "dataSecurityChanges",
                "outcome": "proven",
                "windowEnd": iso(ago(Duration::days(3))),
            }),
        )
        .await?;
    assert_eq!(body["total"], 0);
    // An issue analyzed twice is one record, at its first analysis.
    let (_, body) = w
        .records(
            &owner,
            json!({ "part": "dataSecurityAnalyses", "outcome": "analyzed" }),
        )
        .await?;
    assert_eq!(
        ids_of(&body["records"]),
        vec![first_analysis.to_string(), old_analysis.to_string()]
    );
    assert_eq!(
        body["records"][1]["dataSecurityIssue"]["title"],
        "Old table"
    );

    let (_, body) = w
        .records(
            &owner,
            json!({ "part": "issueVerdicts", "outcome": "agreed" }),
        )
        .await?;
    assert_eq!(
        body["records"],
        json!([
            {
                "id": logs_public.to_string(),
                "at": iso(ago(Duration::days(1))),
                "dataSecurityIssue": { "id": logs_public.to_string(), "title": "Bucket logs are public" },
                "issueVerdict": "Real",
                "issueStatus": "Resolved",
            },
            {
                "id": open_data.to_string(),
                "at": iso(ago(Duration::days(2))),
                "dataSecurityIssue": { "id": open_data.to_string(), "title": "Open data set is readable" },
                "issueVerdict": "LikelyByDesign",
                "issueStatus": "Resolved",
            },
        ])
    );

    let (_, body) = w
        .records(&owner, json!({ "part": "leaks", "outcome": "fixed" }))
        .await?;
    assert_eq!(
        body["records"],
        json!([{
            "id": format!("{review}:k1"),
            "at": iso(ago(Duration::days(2))),
            "checkId": "secrets-in-telemetry",
            "pullRequestNumber": 42,
            "pullRequestTitle": "Add checkout logging",
        }])
    );
    let (_, body) = w
        .records(&owner, json!({ "part": "leaks", "outcome": "foundAfter" }))
        .await?;
    assert_eq!(
        ids_of(&body["records"]),
        vec![secrets.to_string(), logs_public.to_string()]
    );
    assert_eq!(body["records"][0]["checkId"], "secrets-in-telemetry");
    Ok(())
}

/// A caller who may not read Data Security gets none of its numbers (null, not zeros), and the
/// records of a number they may not read are refused, as Node refused them.
#[tokio::test]
async fn a_part_the_caller_may_not_read_is_left_out_and_its_records_refused() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let store = w.store(false).await?;
    let issue = w
        .issue(
            store,
            "Bucket logs are public",
            "public-read",
            "Open",
            Some("Real"),
            Some(ago(Duration::days(1))),
            ago(Duration::days(1)),
        )
        .await?;
    w.proposal(
        issue,
        "Block public access",
        "BlockPublicAccess",
        "Dismissed",
        Some(ago(Duration::days(1))),
        None,
        None,
    )
    .await?;
    let viewer = w
        .person(vec![UserPermission::allow("IncidentViewer")])
        .await?;
    let outcomes = w.outcomes(&viewer).await?;
    assert_eq!(outcomes["dataSecurity"], Value::Null);
    assert_eq!(outcomes["issueVerdicts"], Value::Null);
    assert_eq!(outcomes["leaks"], Value::Null);
    assert_eq!(outcomes["pages"], Value::Null);
    assert_eq!(outcomes["remediationFixes"], Value::Null);
    assert_eq!(outcomes["pullRequestFixes"], Value::Null);
    assert_eq!(outcomes["models"], Value::Null);
    assert_eq!(
        outcomes["rootCauses"],
        json!({ "confirmed": 0, "partial": 0, "wrong": 0, "judgedByPeople": 0, "completed": 0 })
    );
    for (part, outcome) in [
        ("dataSecurityAnalyses", "analyzed"),
        ("dataSecurityChanges", "proven"),
        ("dataSecurityProposals", "dismissed"),
        ("issueVerdicts", "waiting"),
        ("leaks", "foundAfter"),
        ("pages", "holding"),
        ("remediationFixes", "verified"),
        ("pullRequestFixes", "verified"),
    ] {
        let (status, body) = w
            .records(&viewer, json!({ "part": part, "outcome": outcome }))
            .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{part}: {body}");
        assert_eq!(body["message"], CANNOT_READ, "{part}");
    }

    // Data Security's own viewer reads its numbers, and the issues; the leaks need the code
    // repositories too.
    let security = w
        .person(vec![UserPermission::allow("SecurityViewer")])
        .await?;
    let outcomes = w.outcomes(&security).await?;
    assert_eq!(outcomes["dataSecurity"]["proposals"]["dismissed"], 1);
    assert_eq!(outcomes["issueVerdicts"]["waiting"], 1);
    assert_eq!(outcomes["leaks"], Value::Null);
    assert_eq!(outcomes["rootCauses"], Value::Null);
    let (status, body) = w
        .records(
            &security,
            json!({ "part": "rootCauses", "outcome": "confirmed" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["message"], CANNOT_READ);
    Ok(())
}

/// A production review counts, and its pull request is listed, for whoever may read its
/// repository: a role limited to a label has the reviews of that label's repositories.
#[tokio::test]
async fn a_review_counts_for_those_who_may_read_its_repository() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let payments = w.label("Payments").await?;
    let (labelled, other) = (w.repository().await?, w.repository().await?);
    exec(
        &w.pool,
        r#"INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId") VALUES ($1, $2)"#,
        &[labelled, payments],
    )
    .await?;
    let at = iso(ago(Duration::days(2)));
    let caught = json!([{ "key": "k1", "at": at, "checkId": "secrets-in-telemetry" }]);
    for (repository, number) in [(labelled, 41), (other, 42)] {
        w.review(repository, number, "Add logging", caught.clone())
            .await?;
    }

    let repositories = || UserPermission::allow("CodeViewer");
    let of_payments = || vec![payments.to_string()];
    let blocked = UserPermission::block("ReadCodeRepository").with_labels(of_payments());
    for (code, numbers) in [
        (vec![repositories()], vec![41, 42]),
        (vec![repositories().with_labels(of_payments())], vec![41]),
        (vec![repositories(), blocked], vec![42]),
    ] {
        let held = [code, vec![UserPermission::allow("SecurityViewer")]].concat();
        let reader = w.person(held).await?;
        let outcomes = w.outcomes(&reader).await?;
        let counted = json!({ "fixed": 0, "open": numbers.len(), "foundAfter": 0 });
        assert_eq!(outcomes["leaks"], counted, "{numbers:?}");
        assert_eq!(outcomes["weeks"][11]["leaksCaught"], numbers.len());
        let (status, body) = w
            .records(&reader, json!({ "part": "leaks", "outcome": "open" }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut listed: Vec<i64> = body["records"]
            .as_array()
            .ok_or("no records")?
            .iter()
            .filter_map(|record| record["pullRequestNumber"].as_i64())
            .collect();
        listed.sort_unstable();
        assert_eq!(listed, numbers);
    }
    Ok(())
}

/// Every incident an AI number or entry is about is read as the caller may read it: a role
/// limited to a label counts and opens the investigations of that label's incidents alone, in
/// AI Results and in the AI logs.
#[tokio::test]
async fn ai_activity_reads_incidents_as_the_callers_labels_allow() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let payments = w.label("Payments").await?;
    let search = w.label("Search").await?;
    let checkout = w.incident("Checkout is down", Some(payments)).await?;
    let results = w.incident("Search is slow", Some(search)).await?;
    let mine = w
        .confirmed_investigation(checkout, ago(Duration::hours(3)))
        .await?;
    let theirs = w
        .confirmed_investigation(results, ago(Duration::hours(2)))
        .await?;

    // A fix of the Search incident, opened by a later turn of its task, and an exception's.
    let search_fix = w
        .fix_pull_request(Some(results), "Add an index to search")
        .await?;
    let exception_fix = w.fix_pull_request(None, "Handle a null cart").await?;

    let payments_viewer = w
        .person(vec![
            UserPermission::allow("IncidentViewer").with_labels(vec![payments.to_string()]),
            UserPermission::allow("ReadProjectAIAgentTask"),
        ])
        .await?;
    let outcomes = w.outcomes(&payments_viewer).await?;
    assert_eq!(outcomes["rootCauses"]["confirmed"], 1);
    assert_eq!(outcomes["rootCauses"]["completed"], 1);
    // The task's first turn says what its pull requests fix: the Search incident's is not
    // theirs to count; an exception's is.
    assert_eq!(outcomes["pullRequestFixes"]["verified"], 1);
    let (status, body) = w
        .records(
            &payments_viewer,
            json!({ "part": "pullRequestFixes", "outcome": "verified" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids_of(&body["records"]), vec![exception_fix.to_string()]);
    assert_eq!(body["records"][0].get("subject"), None);
    let (status, body) = w
        .records(
            &payments_viewer,
            json!({ "part": "rootCauses", "outcome": "confirmed" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids_of(&body["records"]), vec![mine.to_string()]);
    assert_eq!(body["records"][0]["subject"]["title"], "Checkout is down");
    let (status, body) = w
        .post("/ai-activity/incident/logs", &payments_viewer, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids_of(&body["entries"]), vec![mine.to_string()]);

    let owner = w.owner().await?;
    let (_, body) = w
        .records(
            &owner,
            json!({ "part": "rootCauses", "outcome": "confirmed" }),
        )
        .await?;
    assert_eq!(
        ids_of(&body["records"]),
        vec![theirs.to_string(), mine.to_string()]
    );
    let (_, body) = w
        .records(
            &owner,
            json!({ "part": "pullRequestFixes", "outcome": "verified" }),
        )
        .await?;
    // The same moment: by id.
    let mut both = vec![search_fix.to_string(), exception_fix.to_string()];
    both.sort();
    assert_eq!(ids_of(&body["records"]), both);
    let search_record = body["records"]
        .as_array()
        .and_then(|records| {
            records
                .iter()
                .find(|record| record["id"] == search_fix.to_string())
        })
        .ok_or("the Search fix")?;
    assert_eq!(search_record["subject"]["title"], "Search is slow");
    assert_eq!(search_record["pullRequestNumber"], 7);
    assert_eq!(
        search_record["pullRequestUrl"],
        "https://github.com/acme/checkout/pull/7"
    );
    Ok(())
}

/// AI Results are of the last twelve weeks. An investigation without a short summary is listed
/// with the one its report opens with. A fix pull request counts for the model of the
/// investigation that was there when its task started, however late a reply opened it.
#[tokio::test]
async fn results_are_of_twelve_weeks_and_say_what_a_report_found() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let checkout = w.incident("Checkout is down", None).await?;
    w.confirmed_investigation(checkout, ago(Duration::days(100)))
        .await?;
    let first = w
        .confirmed_investigation(checkout, ago(Duration::hours(8)))
        .await?;
    let second = json!({
        "runType": "Investigation",
        "status": "Completed",
        "humanVerdict": "Confirmed",
        "modelName": "gpt-4o",
        "triggeredByIncidentId": checkout,
        // The task started before it, and was answered after it.
        "createdAt": iso(ago(Duration::minutes(330))),
    });
    let second = w.keep("AIRun", second).await?;
    let report = json!({
        "incidentId": checkout,
        "aiRunId": second,
        "incidentFeedEventType": "RootCause",
        "feedInfoInMarkdown": "**Summary**\nA lock is held too long [C1].\n\n**Suggested next steps**\n1. Let go of it earlier [C1].",
        "displayColor": "#3b82f6",
    });
    w.keep("IncidentFeed", report).await?;
    w.fix_pull_request(Some(checkout), "Let go of the lock")
        .await?;

    let owner = w.owner().await?;
    let outcomes = w.outcomes(&owner).await?;
    assert_eq!(outcomes["rootCauses"]["confirmed"], 2, "{outcomes}");
    assert_eq!(
        outcomes["models"]["fixes"],
        json!([{ "modelName": "gpt-5.1", "value": 1, "total": 1 }]),
        "{outcomes}"
    );
    let ask = json!({ "part": "rootCauses", "outcome": "confirmed" });
    let (status, body) = w.records(&owner, ask).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids = [second, first].map(|id| id.to_string());
    assert_eq!(ids_of(&body["records"]), ids, "{body}");
    let records = &body["records"];
    assert_eq!(records[0]["summary"], "A lock is held too long.", "{body}");
    assert_eq!(
        records[1]["summary"], "The deploy at 14:02 broke checkout.",
        "{body}"
    );
    Ok(())
}
