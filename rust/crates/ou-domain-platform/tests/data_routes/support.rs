//! A platform on a database of its own, and the people who ask it.

use crate::common::{resolver, router, send, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::ProjectLlm;
use ou_code_host::hosts::http::CodeHostTransport;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{
    AuditUpdate, PermissionScope, PgHookRegistry, PgService, PgServiceConfig,
    RecordingAuditEmitter, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_observability::watched_tables::WatchedTableBilling;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::rule_run::RuleRuns;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_jobs::PgJobQueue;
use ou_model_hooks::resource_defaults;
use ou_security_connectors::ConnectorTransport;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Where the steps of a monitor with one step hold its criteria.
const CRITERIA: &str =
    "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray";

/// A person's session in the project, as the headers of their requests.
pub type Caller = Vec<(&'static str, &'static str)>;

/// How far a grant of a caller reaches.
#[derive(Clone, Copy)]
pub enum Limit {
    Project,
    Label(Uuid),
    Owned,
    /// No grant, but a block of the permission on what carries the label.
    BlockedOn(Uuid),
}

pub struct Platform {
    _database: ou_testkit::TestPgDatabase,
    pub pool: PgPool,
    pub state: Arc<PlatformDomainState>,
    pub router: Router,
    pub project: &'static str,
    /// What the project's audit log is told.
    pub audit: Arc<RecordingAuditEmitter>,
}

impl Platform {
    /// The platform, or none when no test PostgreSQL is configured.
    pub async fn start(clickhouse: Option<ClickHouseClient>) -> TestResult<Option<Self>> {
        Self::start_with_gate(clickhouse, Arc::new(NothingHeldBack)).await
    }

    /// The platform of a server that holds a trial without a card back as `trial_gate` says.
    pub async fn start_with_gate(
        clickhouse: Option<ClickHouseClient>,
        trial_gate: Arc<dyn TrialFeatureGate>,
    ) -> TestResult<Option<Self>> {
        Self::start_composed(clickhouse, trial_gate, |state| state).await
    }

    /// The platform of a server whose OneUptime AI is `llm`: a test's model.
    pub async fn start_asking(llm: Arc<dyn ProjectLlm>) -> TestResult<Option<Self>> {
        Self::start_composed(None, Arc::new(NothingHeldBack), |state| {
            state.with_project_llm(llm)
        })
        .await
    }

    /// The platform wired with `CodeTaskApiState`, optional ClickHouse, optional mock LLM,
    /// optional code-host transport (for local mock GitLab/Forgejo), and optional `Clouds`.
    pub async fn start_full(
        clickhouse: Option<ClickHouseClient>,
        llm: Option<Arc<dyn ProjectLlm>>,
        code_host_transport: Option<Arc<dyn CodeHostTransport>>,
        clouds: Option<Arc<Clouds>>,
    ) -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(pool.clone()), None),
        )?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: PlatformConfig::default().encryption_secret,
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        ));
        let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
        let usage = AiUsage::new(
            ai_store.clone(),
            ai_store.clone(),
            ai_store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(
            ai_store.clone(),
            RechargeGuard::without_valkey(),
            false,
            None,
        );
        let mut code_tasks = CodeTaskApiState::new(
            crate::common::auth_resolver(),
            Arc::clone(&service),
            pool.clone(),
            ai_store.clone(),
            ai_store,
            usage,
            billing,
        );
        if let Some(transport) = code_host_transport {
            code_tasks =
                code_tasks.with_code_hosts(CodeHosts::new(Arc::clone(&service), transport));
        }
        let config = PlatformConfig::default();
        let mut store = PgPlatformStore::new(pool.clone(), &config);
        if let Some(ch) = clickhouse {
            store = store.with_clickhouse(ch);
        }
        let mut state = PlatformDomainState::with_components(
            config,
            Arc::new(store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(service)
        .with_trial_gate(Arc::new(NothingHeldBack))
        .with_code_tasks(Arc::new(code_tasks));
        if let Some(llm) = llm {
            state = state.with_project_llm(llm);
        }
        if let Some(clouds) = clouds {
            state = state.with_clouds(clouds);
        }
        let state = Arc::new(state);
        let project: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
        let platform = Self {
            _database: database,
            pool,
            router: router(Arc::clone(&state)),
            state,
            project,
            audit,
        };
        platform
            .run(
                &[r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{project}', 1, 'Shop', 'shop')"#],
            )
            .await?;
        Ok(Some(platform))
    }

    /// The platform wired with `CodeTaskApiState` (for `fix_data_security_issue_with_ai`).
    pub async fn start_with_code_tasks() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(pool.clone()), None),
        )?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: PlatformConfig::default().encryption_secret,
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        ));
        let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
        let usage = AiUsage::new(
            ai_store.clone(),
            ai_store.clone(),
            ai_store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(
            ai_store.clone(),
            RechargeGuard::without_valkey(),
            false,
            None,
        );
        let code_tasks = Arc::new(CodeTaskApiState::new(
            crate::common::auth_resolver(),
            Arc::clone(&service),
            pool.clone(),
            ai_store.clone(),
            ai_store,
            usage,
            billing,
        ));
        let config = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &config);
        let state = Arc::new(
            PlatformDomainState::with_components(
                config,
                Arc::new(store) as Arc<dyn PlatformStore>,
                Arc::new(InMemoryDataSourceExecutor::default()),
                Arc::new(InMemoryOAuthProvider),
            )
            .with_hooked_service(service)
            .with_trial_gate(Arc::new(NothingHeldBack))
            .with_code_tasks(code_tasks),
        );
        let project: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
        let platform = Self {
            _database: database,
            pool,
            router: router(Arc::clone(&state)),
            state,
            project,
            audit,
        };
        platform
            .run(
                &[r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{project}', 1, 'Shop', 'shop')"#],
            )
            .await?;
        Ok(Some(platform))
    }

    /// The platform of a server that charges for watched tables as `billing` says.
    pub async fn start_with_watched_table_billing(
        billing: WatchedTableBilling,
    ) -> TestResult<Option<Self>> {
        Self::start_composed(None, Arc::new(NothingHeldBack), |state| {
            state.with_watched_table_billing(billing)
        })
        .await
    }

    /// The platform of a server whose way out to the BI tools is `transport`: a test's fake tool.
    pub async fn start_reading_bi_tools(
        transport: Arc<dyn ConnectorTransport>,
    ) -> TestResult<Option<Self>> {
        Self::start_composed(None, Arc::new(NothingHeldBack), |state| {
            state.with_bi_transport(transport)
        })
        .await
    }

    /// The platform of a server whose cloud client is `clouds`: a test's local fake cloud.
    pub async fn start_with_clouds(clouds: Arc<Clouds>) -> TestResult<Option<Self>> {
        Self::start_composed(None, Arc::new(NothingHeldBack), |state| {
            state.with_clouds(clouds)
        })
        .await
    }

    /// The platform of a server whose rules `runs` runs: a test's engine.
    pub async fn start_running_rules(runs: Arc<dyn RuleRuns>) -> TestResult<Option<Self>> {
        Self::start_composed(None, Arc::new(NothingHeldBack), |state| {
            state.with_rule_runs(runs)
        })
        .await
    }

    /// The platform, its state composed further by `compose`.
    pub async fn start_composed(
        clickhouse: Option<ClickHouseClient>,
        trial_gate: Arc<dyn TrialFeatureGate>,
        compose: impl FnOnce(PlatformDomainState) -> PlatformDomainState,
    ) -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(pool.clone()), None),
        )?;
        // What a route makes as its caller - a data product's monitor and SLO - starts as the
        // server's own hooks start it: a new monitor in the project's operational status.
        hooks.register(
            "Monitor",
            Arc::new(resource_defaults::MonitorHooks::default()),
        )?;
        hooks.register(
            "ServiceLevelObjective",
            Arc::new(resource_defaults::ServiceLevelObjectiveHooks),
        )?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: PlatformConfig::default().encryption_secret,
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        ));
        let config = PlatformConfig::default();
        let mut store = PgPlatformStore::new(pool.clone(), &config);
        if let Some(clickhouse) = clickhouse {
            store = store.with_clickhouse(clickhouse);
        }
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(service)
        .with_trial_gate(trial_gate);
        let state = Arc::new(compose(state));
        let project: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
        let platform = Self {
            _database: database,
            pool,
            router: router(Arc::clone(&state)),
            state,
            project,
            audit,
        };
        platform
            .run(
                &[r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{project}', 1, 'Shop', 'shop')"#],
            )
            .await?;
        Ok(Some(platform))
    }

    /// A member of the project holding `permissions` (comma-separated).
    pub async fn member(&self, permissions: &'static str) -> TestResult<Caller> {
        let user: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
        self.run(&[&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ('{user}', 1, '{user}@example.com', 'Ada', '{user}')"#
        )])
        .await?;
        Ok(crate::common::member_headers(
            user,
            self.project,
            permissions,
        ))
    }

    /// A member of the project holding each of `grants` - a permission, and the labels it
    /// reaches only records of - and their id.
    pub async fn member_with(
        &self,
        grants: &[(&str, &[String])],
    ) -> TestResult<(Caller, &'static str)> {
        let user: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
        self.run(&[&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ('{user}', 1, '{user}@example.com', 'Ada', '{user}')"#
        )])
        .await?;
        Ok((
            crate::common::member_with_grants(user, self.project, grants),
            user,
        ))
    }

    /// A member of the project holding each of `grants`, as far as it reaches, and their id.
    pub async fn limited_member(
        &self,
        grants: &[(&str, Limit)],
    ) -> TestResult<(Caller, &'static str)> {
        let (caller, user) = self.member_with(&[]).await?;
        let permissions = grants
            .iter()
            .map(|(permission, limit)| {
                let grant = UserPermission::allow(*permission);
                match limit {
                    Limit::Project => grant,
                    Limit::Label(label) => UserPermission {
                        label_ids: vec![label.to_string()],
                        ..grant
                    },
                    Limit::Owned => UserPermission {
                        scope: Some(PermissionScope::Owned),
                        ..grant
                    },
                    Limit::BlockedOn(label) => {
                        UserPermission::block(*permission).with_labels([label.to_string()])
                    }
                }
            })
            .collect();
        resolver().set_user_tenant_permissions(
            user,
            self.project,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        Ok((caller, user))
    }

    /// A label of the project.
    pub async fn label(&self) -> TestResult<Uuid> {
        let label = Uuid::new_v4();
        self.run(&[&format!(
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                VALUES ('{label}', 1, '{{project}}', 'Production', 'production', '#111111')"##
        )])
        .await?;
        Ok(label)
    }

    /// A member of the project holding `allow` while blocked by a team from `blocked`.
    pub async fn member_with_blocked(
        &self,
        allow: &'static str,
        blocked: &'static str,
    ) -> TestResult<Caller> {
        let user: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
        self.run(&[&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ('{user}', 1, '{user}@example.com', 'Ada', '{user}')"#
        )])
        .await?;
        Ok(crate::common::member_with_blocked_headers(
            user,
            self.project,
            allow,
            blocked,
        ))
    }

    /// A member signed in over a read-only MCP OAuth connection.
    pub async fn read_only_mcp_member(&self, permissions: &'static str) -> TestResult<Caller> {
        let user: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
        self.run(&[&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ('{user}', 1, '{user}@example.com', 'Ada', '{user}')"#
        )])
        .await?;
        Ok(crate::common::mcp_member_headers(
            user,
            self.project,
            permissions,
            false,
        ))
    }

    /// The changes of the records of `table` the audit log was told of.
    pub fn changes_told(&self, table: &str) -> Vec<AuditUpdate> {
        let mut told = self.audit.updates();
        told.retain(|update| update.event.table_name == table);
        told
    }

    /// Runs `statements`, `{project}` standing for the project.
    pub async fn run(&self, statements: &[&str]) -> TestResult {
        for statement in statements {
            let statement = statement.replace("{project}", self.project);
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// The rows `sql` reads, as JSON; `{project}` stands for the project.
    pub async fn read(&self, sql: &str) -> TestResult<Vec<Value>> {
        let sql = format!(
            "SELECT to_jsonb(found) FROM ({}) AS found",
            sql.replace("{project}", self.project)
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// What `POST /api/data-observability{path}` answers `caller`.
    pub async fn post(
        &self,
        caller: &Caller,
        path: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        self.post_api(caller, &format!("/data-observability{path}"), body)
            .await
    }

    /// What `POST /api{path}` answers `caller`.
    pub async fn post_api(
        &self,
        caller: &Caller,
        path: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let uri = format!("/api{path}");
        let response = send_json(&self.router, Method::POST, &uri, caller, &body).await?;
        Ok((response.status, response.json()?))
    }

    /// [`Self::post`], answered 200.
    pub async fn ask(&self, caller: &Caller, path: &str, body: Value) -> TestResult<Value> {
        let (status, answer) = self.post(caller, path, body).await?;
        if status == StatusCode::OK {
            Ok(answer)
        } else {
            Err(format!("{path} answered {status}: {answer}").into())
        }
    }

    /// What needs someone in Data Observability, worst first, as `caller` is told. Everything that
    /// tells of it is asked, at one moment, and all of it tells the same: the Issues page, the
    /// Overview, Home, and the numbers beside the menu entries.
    pub async fn told(&self, caller: &Caller) -> TestResult<Vec<Value>> {
        let clock = *self.state.config.now_override.read();
        let now = self.state.config.now();
        self.state.config.set_now(Some(now));

        let page = self
            .ask(caller, "/issues", json!({ "limit": 1_000 }))
            .await?;
        let items = page["items"].as_array().cloned().unwrap_or_default();
        let count = json!(items.len());
        let first = |most: usize| json!(items.iter().take(most).collect::<Vec<_>>());
        assert_eq!((&page["count"], &page["totalCount"]), (&count, &count));

        let overview = self.ask(caller, "/overview", json!({})).await?;
        assert_eq!(overview["attention"], first(20), "the Overview");
        assert_eq!(overview["attentionCount"], count, "the Overview");

        let menu = self.ask(caller, "/attention/count", json!({})).await?;
        assert_eq!(menu["count"], count, "the number of the product's menu");

        let badges = json!({ "includeDataObservability": true });
        let (status, header) = self
            .post_api(caller, "/dashboard/header-counts", badges)
            .await?;
        assert_eq!(
            (status, &header["dataObservabilityIssuesCount"]),
            (StatusCode::OK, &count),
            "the number of the header"
        );

        let signals = json!({ "signals": ["openDataObservabilityIssues"] });
        let (status, home) = self
            .post_api(caller, "/dashboard/home-overview", signals)
            .await?;
        assert_eq!(
            (status, &home["openDataObservabilityIssues"]),
            (
                StatusCode::OK,
                &json!({ "items": first(5), "count": count })
            ),
            "Home"
        );
        self.state.config.set_now(clock);
        Ok(items)
    }

    /// Works out how each check stands, as the server does whenever one runs and whenever an alert
    /// of it opens, moves or goes: a check that a test writes down keeps nothing of it.
    pub async fn refresh_checks(&self) -> TestResult {
        let checks: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "_id" FROM "DataCheck""#)
            .fetch_all(&self.pool)
            .await?;
        ou_db_pg::data_check_health::refresh_checks(&self.pool, &checks, None).await;
        Ok(())
    }

    /// What `GET {uri}` answers anyone.
    pub async fn get(&self, uri: &str) -> TestResult<HttpResponse> {
        send(&self.router, Method::GET, uri, &[], None).await
    }

    /// The steps a monitor has.
    pub async fn steps_of(&self, monitor: &str) -> TestResult<Value> {
        let steps = sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(monitor)?);
        Ok(steps.fetch_one(&self.pool).await?)
    }

    /// Gives a monitor other steps, as its own page does.
    pub async fn save_steps(&self, monitor: &str, steps: &Value) -> TestResult {
        sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(monitor)?)
            .bind(steps)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Edits a monitor that was made for a record, as people do on its own page: the policy its
    /// incident and its alert page, their title, no incident, and a criteria of their own before
    /// the others. Returns the policy.
    pub async fn choose_in_monitor(&self, monitor: &str) -> TestResult<Uuid> {
        let policy = Uuid::new_v4();
        self.run(&[&format!(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{policy}', 1, '{{project}}', 'Finance', '{policy}')"#
        )])
        .await?;
        let mut steps = self.steps_of(monitor).await?;
        let criteria = steps.pointer_mut(CRITERIA).and_then(Value::as_array_mut);
        let criteria = criteria.ok_or("the monitor has no criteria")?;
        let made = &mut criteria[0]["value"];
        made["createIncidents"] = json!(false);
        for records in ["incidents", "alerts"] {
            made[records][0]["onCallPolicyIds"] = json!([policy.to_string()]);
            made[records][0]["title"] = json!("Call finance first");
        }
        let mut own = criteria[0].clone();
        own["value"]["id"] = json!(Uuid::new_v4().to_string());
        own["value"]["name"] = json!("Far too many");
        own["value"]["description"] = json!("Agreed with finance.");
        own["value"]["filters"][0]["value"] = json!(1000);
        criteria.insert(0, own);
        self.save_steps(monitor, &steps).await?;
        Ok(policy)
    }

    /// Checks that what [`Self::choose_in_monitor`] chose is still there. Returns the criteria
    /// that was made with the monitor.
    pub async fn chosen_in_monitor(&self, monitor: &str, policy: Uuid) -> TestResult<Value> {
        let steps = self.steps_of(monitor).await?;
        let criteria = steps.pointer(CRITERIA).and_then(Value::as_array);
        let criteria = criteria.ok_or("the monitor has no criteria")?;
        assert_eq!(criteria.len(), 3, "{steps}");
        let (own, made) = (&criteria[0]["value"], &criteria[1]["value"]);
        assert_eq!(own["name"], "Far too many");
        assert_eq!(own["filters"][0]["value"], 1000);
        for criteria in [own, made] {
            assert_eq!(criteria["createIncidents"], false);
            for records in ["incidents", "alerts"] {
                let record = &criteria[records][0];
                assert_eq!(record["onCallPolicyIds"], json!([policy.to_string()]));
                assert_eq!(record["title"], "Call finance first");
            }
        }
        Ok(made.clone())
    }

    /// What the jobs called `name` queued so far are about; none of them any more.
    pub async fn take_jobs(&self, name: &str) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = $1 RETURNING "payload"->'data'"#,
        )
        .bind(name)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The stores the jobs queued so far collect; none of the jobs any more.
    pub async fn take_collections(&self) -> TestResult<Vec<String>> {
        Ok(self
            .take_jobs("DataObservability:CollectStore")
            .await?
            .iter()
            .filter_map(|data| data["dataStoreId"].as_str())
            .map(str::to_string)
            .collect())
    }
}

/// A refusal thrown to Node's error handler.
pub fn refused(why: &str) -> Value {
    json!({ "error": why })
}
