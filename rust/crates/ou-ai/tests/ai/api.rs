//! The AI routes, answered as Node's answer them, over the stores in memory and on
//! PostgreSQL.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_ai::api::{
    AiApiState, AI_USAGE_NOT_PERMITTED_MESSAGE, AUTHENTICATION_REQUIRED_MESSAGE,
    LLM_PROVIDERS_NOT_PERMITTED_MESSAGE, NOT_AUTHORIZED_FOR_PROJECT_MESSAGE,
    PROJECT_ID_REQUIRED_MESSAGE, RETIRED_AI_INVESTIGATION_RULE_MESSAGE,
    RETIRED_AI_INVESTIGATION_RULE_PATH,
};
use ou_ai::billing::{
    AiBilling, AiCreditCharger, ChargeError, CustomerCharge, RechargeGuard,
    NO_PAYMENT_PROVIDER_MESSAGE,
};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::memory::InMemoryProject;
use ou_ai::store::{LlmLogRecord, LlmLogStatus, ProjectAiRow, ProjectBillingDetails};
use ou_ai::usage::AiUsage;
use ou_base_api::{InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims};
use ou_billing::BalanceRecharged;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{provider, Stores, TestResult, OTHER_PROJECT, OTHER_USER, PROJECT, USER};

const MASTER_ADMIN: Uuid = Uuid::from_u128(0x7777_7777_7777_4777_8777_7777_7777_7777);

#[derive(Debug, Default)]
struct Charger {
    refuse: Mutex<bool>,
    charges: Mutex<usize>,
}

#[async_trait::async_trait]
impl AiCreditCharger for Charger {
    async fn record_marketplace_recharge(
        &self,
        _: Uuid,
        _: f64,
        _: bool,
    ) -> Result<BalanceRecharged, ChargeError> {
        Ok(BalanceRecharged::Charged)
    }

    async fn has_payment_methods(&self, _: Option<&str>) -> Result<bool, ChargeError> {
        Ok(true)
    }

    async fn charge_customer(&self, _: &CustomerCharge) -> Result<BalanceRecharged, ChargeError> {
        *self.charges.lock() += 1;
        if *self.refuse.lock() {
            return Err(ChargeError::Refused("Declined".to_string()));
        }
        Ok(BalanceRecharged::Charged)
    }
}

struct App {
    router: Router,
    resolver: Arc<InMemoryAuthResolver>,
    stores: Stores,
    charger: Arc<Charger>,
    guard: RechargeGuard,
}

fn app(stores: Stores, is_billing_enabled: bool) -> App {
    app_with(stores, is_billing_enabled, true)
}

/// The routes over `stores`; with `has_payment_provider`, a payment provider that charges.
fn app_with(stores: Stores, is_billing_enabled: bool, has_payment_provider: bool) -> App {
    let resolver = Arc::new(InMemoryAuthResolver::new(["jwt", "test", "key"].join("-")));
    for project in [PROJECT, OTHER_PROJECT] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let cache = Arc::new(LocalCacheBackend::new(100));
    let guard =
        RechargeGuard::new(cache.clone(), cache).with_acquire_timeout(Duration::from_millis(100));
    let charger = Arc::new(Charger::default());
    let usage = AiUsage::new(
        stores.projects.clone(),
        stores.providers.clone(),
        stores.logs.clone(),
        AiDailyUsageCounter::without_valkey(),
        is_billing_enabled,
    );
    let payment_provider: Option<Arc<dyn AiCreditCharger>> = match has_payment_provider {
        true => Some(charger.clone()),
        false => None,
    };
    let billing = AiBilling::new(
        stores.projects.clone(),
        guard.clone(),
        is_billing_enabled,
        payment_provider,
    );
    let state = Arc::new(AiApiState::new(
        resolver.clone(),
        stores.projects.clone(),
        stores.providers.clone(),
        usage,
        billing,
    ));
    assert!(format!("{state:?}").contains("AiApiState"));
    App {
        router: ou_ai::build_router(state),
        resolver,
        stores,
        charger,
        guard,
    }
}

impl App {
    /// A session of `user`, holding `permissions` in `project`.
    fn member(
        &self,
        user: Uuid,
        project: Uuid,
        permissions: &[&str],
    ) -> Result<String, Box<dyn std::error::Error>> {
        self.resolver.set_user_tenant_permissions(
            user.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|p| UserPermission::allow(*p))
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        self.session(user, false)
    }

    fn session(
        &self,
        user: Uuid,
        is_master_admin: bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        Ok(self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin,
            exp: None,
        })?)
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        tenant: Option<Uuid>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let bearer = token.map(|token| format!("Bearer {token}"));
        let tenant = tenant.map(|tenant| tenant.to_string());
        let headers: Vec<(&str, &str)> = [
            ("authorization", bearer.as_deref()),
            ("tenantid", tenant.as_deref()),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.map(|value| (name, value)))
        .collect();
        let (status, _, value) = self.send_headers(method, path, &headers, body).await?;
        Ok((status, value))
    }

    /// The answer to a request carrying `headers`, with the answer's headers.
    async fn send_headers(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("x-request-id", "0123abcd-test");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body)?))?,
            None => request.body(Body::empty())?,
        };
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, headers, value))
    }
}

fn said(answer: &(StatusCode, Value), field: &str) -> Option<String> {
    answer
        .1
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
}

async fn daily_usage(app: &App, is_billing_enabled: bool) -> TestResult {
    app.stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let owner = app.member(USER, PROJECT, &["ProjectOwner"])?;
    let path = "/ai/daily-usage";

    // A new project: nothing used, no limits - what the AI settings page shows.
    let answer = app
        .send("POST", path, Some(&owner), Some(PROJECT), Some(json!({})))
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(answer.1["usedTokensToday"], json!(0));
    assert_eq!(
        answer.1["spentTodayInUSDCents"],
        if is_billing_enabled {
            json!(0)
        } else {
            Value::Null
        }
    );
    assert_eq!(answer.1["tokenLimit"], Value::Null);
    assert_eq!(answer.1["spendLimitInUSD"], Value::Null);
    assert_eq!(answer.1["reachedLimit"], Value::Null);
    let resets = said(&answer, "resetsAt").ok_or("no reset")?;
    assert!(resets.ends_with("T00:00:00.000Z"), "{resets}");
    assert!(said(&answer, "dayStartedAt").is_some_and(|at| at.ends_with("T00:00:00.000Z")));

    // Who may not ask is told, as Node tells them.
    let answer = app.send("POST", path, None, Some(PROJECT), None).await?;
    assert_eq!(answer.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(AUTHENTICATION_REQUIRED_MESSAGE)
    );
    let answer = app.send("POST", path, Some(&owner), None, None).await?;
    assert_eq!(answer.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(PROJECT_ID_REQUIRED_MESSAGE)
    );
    let stranger = app.session(OTHER_USER, false)?;
    let answer = app
        .send("POST", path, Some(&stranger), Some(PROJECT), None)
        .await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE)
    );
    let monitors_only = app.member(OTHER_USER, PROJECT, &["ReadProjectMonitor"])?;
    let answer = app
        .send("POST", path, Some(&monitors_only), Some(PROJECT), None)
        .await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(AI_USAGE_NOT_PERMITTED_MESSAGE)
    );
    // A refusal of the session itself is the middleware's.
    let answer = app
        .send("POST", path, Some("not-a-token"), Some(PROJECT), None)
        .await?;
    assert_eq!(answer.0, StatusCode::UNAUTHORIZED);
    assert!(said(&answer, "message").is_some(), "{answer:?}");

    // What was used today, against the project's limits.
    let mut log = LlmLogRecord::new(PROJECT, LlmLogStatus::Success);
    log.model_name = Some("acme-model".to_string());
    log.total_tokens = 1500;
    log.cost_in_usd_cents = 150;
    log.was_billed = true;
    app.stores.add_log_at(&log, Utc::now()).await?;
    app.stores
        .add_project(
            OTHER_PROJECT,
            &InMemoryProject {
                ai: ProjectAiRow {
                    ai_daily_token_limit: Some(5000),
                    ai_daily_spend_limit_in_usd: Some(1),
                    ..ProjectAiRow::default()
                },
                ..InMemoryProject::default()
            },
        )
        .await?;
    log.project_id = OTHER_PROJECT;
    app.stores.add_log_at(&log, Utc::now()).await?;
    let other_owner = app.member(USER, OTHER_PROJECT, &["ProjectOwner"])?;
    let answer = app
        .send("POST", path, Some(&other_owner), Some(OTHER_PROJECT), None)
        .await?;
    assert_eq!(answer.1["usedTokensToday"], json!(1500));
    assert_eq!(answer.1["tokenLimit"], json!(5000));
    if is_billing_enabled {
        assert_eq!(answer.1["spentTodayInUSDCents"], json!(150));
        assert_eq!(answer.1["spendLimitInUSD"], json!(1));
        assert_eq!(answer.1["reachedLimit"], json!("Spend"));
    } else {
        assert_eq!(answer.1["spendLimitInUSD"], Value::Null);
        assert_eq!(answer.1["reachedLimit"], Value::Null);
    }

    // A project API key is asked what a member is: LlmLog's read list
    // (assertAuthenticatedProjectPrincipal, then assertCanReadTable).
    let tenant = PROJECT.to_string();
    let key = |id: u128, permission: &str| {
        let key = Uuid::from_u128(id);
        app.resolver.add_project_api_key(
            key,
            PROJECT.to_string(),
            Uuid::from_u128(id + 1).to_string(),
            "Usage",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        key.to_string()
    };
    let reader = key(0x5555_0000_0000_4000_8000_0000_0000_0001, "ReadLlmLog");
    let (status, _, answer) = app
        .send_headers(
            "POST",
            path,
            &[("apikey", &reader), ("tenantid", &tenant)],
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer:?}");
    assert_eq!(answer["usedTokensToday"], json!(1500));
    let monitors = key(
        0x5555_0000_0000_4000_8000_0000_0000_0003,
        "ReadProjectMonitor",
    );
    let (status, _, answer) = app
        .send_headers(
            "POST",
            path,
            &[("apikey", &monitors), ("tenantid", &tenant)],
            None,
        )
        .await?;
    // NotAuthorizedException is Node's 422.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer["error"], json!(AI_USAGE_NOT_PERMITTED_MESSAGE));

    // A team's block without labels takes the read away, in the block's words
    // (TablePermission.checkTableLevelBlockPermissions). A block with labels is
    // a rule on rows, and the day's figures are no rows: they are summed as
    // Node sums them, read by no filter (getProjectUsageByModelSince).
    let blocked_by = |block: UserPermission| {
        app.resolver.set_user_tenant_permissions(
            OTHER_USER.to_string(),
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ProjectMember"),
                    UserPermission {
                        team_name: Some("SRE".to_string()),
                        ..block
                    },
                ],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        app.session(OTHER_USER, false)
    };
    let member = blocked_by(UserPermission::block("ReadLlmLog"))?;
    let answer = app
        .send("POST", path, Some(&member), Some(PROJECT), None)
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(
            "You are not authorized to read LLM Log because Read LLM Log is in the \"SRE\" team's permission block list."
        )
    );
    let member = blocked_by(UserPermission::block("ReadLlmLog").with_labels(["label"]))?;
    let answer = app
        .send("POST", path, Some(&member), Some(PROJECT), None)
        .await?;
    assert_eq!(answer.1["usedTokensToday"], json!(1500), "{answer:?}");

    // A master admin needs no permission to read, but asks about a project
    // they are in.
    app.member(MASTER_ADMIN, PROJECT, &["ReadProjectMonitor"])?;
    let admin = app.session(MASTER_ADMIN, true)?;
    let answer = app
        .send("POST", path, Some(&admin), Some(PROJECT), None)
        .await?;
    assert_eq!(answer.1["usedTokensToday"], json!(1500), "{answer:?}");
    let answer = app
        .send("POST", path, Some(&admin), Some(OTHER_PROJECT), None)
        .await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE)
    );
    Ok(())
}

async fn providers(app: &App) -> TestResult {
    app.stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let owner = app.member(USER, PROJECT, &["ProjectOwner"])?;
    let mut hosted = provider("Hosted", None);
    hosted.is_global_llm = true;
    hosted.cost_per_million_tokens_in_usd_cents = Some(250);
    hosted.description = Some("By OneUptime".to_string());
    let mut own = provider("Own", Some(PROJECT));
    own.description = Some(String::new());
    own.is_default = true;
    app.stores.add_provider(&hosted).await?;
    app.stores.add_provider(&own).await?;

    let answer = app
        .send(
            "POST",
            "/ai-chat/providers",
            Some(&owner),
            Some(PROJECT),
            Some(json!({})),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(
        answer.1,
        json!({
            "isAIEnabledForProject": true,
            "defaultProviderId": own.id.to_string(),
            "providers": [
                {"id": own.id.to_string(), "name": "Own", "description": null, "llmType": "OpenAI", "modelName": "gpt-test", "isDefault": true, "isGlobal": false},
                {"id": hosted.id.to_string(), "name": "Hosted", "description": "By OneUptime", "llmType": "OpenAI", "modelName": "gpt-test", "isDefault": false, "isGlobal": true},
            ],
        })
    );
    // A project that is not there has no AI.
    let other_owner = app.member(USER, OTHER_PROJECT, &["ProjectOwner"])?;
    let answer = app
        .send(
            "POST",
            "/ai-chat/providers",
            Some(&other_owner),
            Some(OTHER_PROJECT),
            None,
        )
        .await?;
    assert_eq!(answer.1["isAIEnabledForProject"], json!(false));
    assert_eq!(answer.1["defaultProviderId"], json!(hosted.id.to_string()));
    let answer = app
        .send("POST", "/ai-chat/providers", None, Some(PROJECT), None)
        .await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(AUTHENTICATION_REQUIRED_MESSAGE)
    );
    let stranger = app.session(OTHER_USER, false)?;
    let answer = app
        .send(
            "POST",
            "/ai-chat/providers",
            Some(&stranger),
            Some(PROJECT),
            None,
        )
        .await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE)
    );
    let monitors_only = app.member(OTHER_USER, PROJECT, &["ReadProjectMonitor"])?;
    let answer = app
        .send(
            "POST",
            "/ai-chat/providers",
            Some(&monitors_only),
            Some(PROJECT),
            None,
        )
        .await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(LLM_PROVIDERS_NOT_PERMITTED_MESSAGE)
    );
    // A master admin in the project reads them whatever the project gave them.
    app.member(MASTER_ADMIN, PROJECT, &["ReadProjectMonitor"])?;
    let admin = app.session(MASTER_ADMIN, true)?;
    let answer = app
        .send(
            "POST",
            "/ai-chat/providers",
            Some(&admin),
            Some(PROJECT),
            None,
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");

    // Every global provider, for the LLM Providers page.
    let answer = app
        .send(
            "POST",
            "/llm-provider/global-llms?skip=0&limit=25",
            Some(&owner),
            Some(PROJECT),
            Some(json!({})),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(
        answer.1,
        json!({
            "data": [{"_id": hosted.id.to_string(), "name": "Hosted", "description": "By OneUptime", "costPerMillionTokensInUSDCents": 250}],
            "count": 1,
            "skip": 0,
            "limit": 25,
        })
    );
    let answer = app
        .send(
            "POST",
            "/llm-provider/global-llms",
            Some(&owner),
            None,
            None,
        )
        .await?;
    assert_eq!(
        (answer.1["skip"].clone(), answer.1["limit"].clone()),
        (json!(0), json!(10))
    );
    let answer = app
        .send("POST", "/llm-provider/global-llms", None, None, None)
        .await?;
    assert_eq!(answer.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        said(&answer, "message").as_deref(),
        Some(AUTHENTICATION_REQUIRED_MESSAGE)
    );
    Ok(())
}

async fn credits(app: &App, is_billing_enabled: bool) -> TestResult {
    app.stores
        .add_project(
            PROJECT,
            &InMemoryProject {
                ai: ProjectAiRow {
                    ai_current_balance_in_usd_cents: 100,
                    enable_auto_recharge_ai_balance: true,
                    ..ProjectAiRow::default()
                },
                billing: ProjectBillingDetails {
                    payment_provider_customer_id: Some("cus_acme".to_string()),
                    ..ProjectBillingDetails::default()
                },
                ..InMemoryProject::default()
            },
        )
        .await?;
    let owner = app.member(USER, PROJECT, &["ProjectOwner"])?;
    let state = "/ai/auto-recharge-state";

    let answer = app
        .send("GET", state, Some(&owner), Some(PROJECT), None)
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(
        answer.1,
        json!({"state": if is_billing_enabled { "Ready" } else { "Off" }})
    );
    let answer = app.send("GET", state, None, Some(PROJECT), None).await?;
    assert_eq!(
        said(&answer, "message").as_deref(),
        Some(AUTHENTICATION_REQUIRED_MESSAGE)
    );
    let answer = app.send("GET", state, Some(&owner), None, None).await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some(PROJECT_ID_REQUIRED_MESSAGE)
    );
    let stranger = app.session(OTHER_USER, false)?;
    let answer = app
        .send("GET", state, Some(&stranger), Some(PROJECT), None)
        .await?;
    assert_eq!(
        said(&answer, "error").as_deref(),
        Some("You do not have access to this project")
    );
    let admin = app.session(MASTER_ADMIN, true)?;
    let answer = app
        .send("GET", state, Some(&admin), Some(OTHER_PROJECT), None)
        .await?;
    if is_billing_enabled {
        assert_eq!(said(&answer, "error").as_deref(), Some("Project not found"));
        app.guard.remember_failure(PROJECT).await;
        let answer = app
            .send("GET", state, Some(&owner), Some(PROJECT), None)
            .await?;
        assert_eq!(answer.1, json!({"state": "Failed"}));
        app.guard.forget_failure(PROJECT).await;
    } else {
        assert_eq!(answer.1, json!({"state": "Off"}));
    }

    let recharge = "/ai/recharge";
    let ask = |token: Option<String>, body: Value| async move {
        app.send(
            "POST",
            recharge,
            token.as_deref(),
            Some(PROJECT),
            Some(body),
        )
        .await
    };
    let answer = ask(
        None,
        json!({"amount": 20, "projectId": PROJECT.to_string()}),
    )
    .await?;
    assert_eq!(
        said(&answer, "message").as_deref(),
        Some(AUTHENTICATION_REQUIRED_MESSAGE)
    );
    let owner_asks = |body: Value| ask(Some(owner.clone()), body);
    if !is_billing_enabled {
        let answer = owner_asks(json!({"amount": 20, "projectId": PROJECT.to_string()})).await?;
        assert_eq!(answer.0, StatusCode::BAD_REQUEST);
        assert_eq!(
            said(&answer, "message").as_deref(),
            Some("Billing is not enabled")
        );
        return Ok(());
    }
    let project_id = PROJECT.to_string();
    for (body, refusal) in [
        (json!({"projectId": project_id}), "Invalid amount"),
        (
            json!({"amount": "abc", "projectId": project_id}),
            "Invalid amount",
        ),
        (
            json!({"amount": 0, "projectId": project_id}),
            "Invalid amount",
        ),
        (
            json!({"amount": true, "projectId": project_id}),
            "Invalid amount",
        ),
        (
            json!({"amount": {"_type": "PositiveNumber"}, "projectId": project_id}),
            "Invalid amount",
        ),
        (
            json!({"amount": {"_type": "PositiveNumber", "value": []}, "projectId": project_id}),
            "Invalid amount",
        ),
        (
            json!({"amount": 1000.5, "projectId": project_id}),
            "Amount cannot be greater than 1000",
        ),
        (
            json!({"amount": "19", "projectId": project_id}),
            "Amount cannot be less than 20",
        ),
        (json!({"amount": 20}), "Invalid projectId"),
        (json!({"amount": 20, "projectId": ""}), "Invalid projectId"),
        (
            json!({"amount": 20, "projectId": false}),
            "Invalid projectId",
        ),
        (
            json!({"amount": 20, "projectId": {"_type": "ObjectID"}}),
            "Invalid projectId",
        ),
        (
            json!({"amount": 20, "projectId": 5}),
            "Permission for this user not found",
        ),
        (
            json!({"amount": 20, "projectId": true}),
            "Permission for this user not found",
        ),
        (
            json!({"amount": 20, "projectId": OTHER_PROJECT.to_string()}),
            "Permission for this user not found",
        ),
    ] {
        let answer = owner_asks(body.clone()).await?;
        assert_eq!(answer.0, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(said(&answer, "message").as_deref(), Some(refusal), "{body}");
    }
    let viewer = app.member(OTHER_USER, PROJECT, &["Viewer"])?;
    let answer = ask(Some(viewer), json!({"amount": 20, "projectId": project_id})).await?;
    assert_eq!(
        said(&answer, "message").as_deref(),
        Some("User does not have permission to recharge. You need any one of these permissions - ProjectOwner, CanManageProjectBilling")
    );

    for (body, balance) in [
        (json!({"amount": 20, "projectId": project_id}), 2100),
        (
            json!({"amount": "30.9", "projectId": {"_type": "ObjectID", "value": project_id}}),
            5100,
        ),
        (
            json!({"amount": {"_type": "PositiveNumber", "value": 25}, "projectId": project_id}),
            7600,
        ),
        (
            json!({"amount": {"_type": "PositiveNumber", "value": "20.5"}, "projectId": project_id}),
            9650,
        ),
    ] {
        let answer = owner_asks(body.clone()).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})), "{body}");
        let row = app
            .stores
            .projects
            .project_ai_row(PROJECT)
            .await?
            .ok_or("no row")?;
        assert_eq!(row.ai_current_balance_in_usd_cents, balance, "{body}");
    }
    let billing_manager = app.member(OTHER_USER, PROJECT, &["ManageProjectBilling"])?;
    *app.charger.refuse.lock() = true;
    let answer = ask(
        Some(billing_manager),
        json!({"amount": 20, "projectId": project_id}),
    )
    .await?;
    assert_eq!(answer.0, StatusCode::BAD_REQUEST);
    assert!(said(&answer, "error")
        .is_some_and(|e| e.starts_with("Your payment could not be completed: Declined.")));
    Ok(())
}

#[tokio::test]
async fn daily_usage_in_memory() -> TestResult {
    daily_usage(&app(Stores::memory(), false), false).await?;
    daily_usage(&app(Stores::memory(), true), true).await
}

#[tokio::test]
async fn daily_usage_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    daily_usage(&app(stores, true), true).await
}

#[tokio::test]
async fn providers_in_memory() -> TestResult {
    providers(&app(Stores::memory(), false)).await
}

#[tokio::test]
async fn providers_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    let app = app(stores, false);
    providers(&app).await?;
    // A database that fails is the server's error, its detail kept in the log.
    app.stores.pool().ok_or("no pool")?.close().await;
    let owner = app.session(USER, false)?;
    let answer = app
        .send(
            "POST",
            "/llm-provider/global-llms",
            Some(&owner),
            None,
            None,
        )
        .await?;
    assert!(answer.0.is_server_error(), "{answer:?}");
    Ok(())
}

#[tokio::test]
async fn refusals_are_answered_by_whoever_refuses_them() -> TestResult {
    let app = app(Stores::memory(), true);
    for (method, path) in [
        ("POST", "/ai/daily-usage"),
        ("POST", "/ai/recharge"),
        ("GET", "/ai/auto-recharge-state"),
        ("POST", "/llm-provider/global-llms"),
        ("POST", "/ai-chat/providers"),
    ] {
        // A session that cannot be read: the middleware refuses it, in `message`.
        let answer = app
            .send(method, path, Some("not-a-token"), Some(PROJECT), None)
            .await?;
        assert_eq!(answer.0, StatusCode::UNAUTHORIZED, "{path}");
        assert!(said(&answer, "message").is_some(), "{path} {answer:?}");
        // A project id that is none, from no one: the error handler, in `error`.
        let (status, _, body) = app
            .send_headers(method, path, &[("tenantid", "not-a-project")], None)
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert!(
            body.get("error").is_some_and(Value::is_string),
            "{path} {body}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_server_without_a_payment_provider_says_so() -> TestResult {
    let app = app_with(Stores::memory(), true, false);
    app.stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let owner = app.member(USER, PROJECT, &["ProjectOwner"])?;
    let bearer = format!("Bearer {owner}");
    let project = PROJECT.to_string();
    let body = json!({"amount": 20, "projectId": project});
    let sent = [
        ("authorization", bearer.as_str()),
        ("tenantid", project.as_str()),
    ];
    let (status, headers, answer) = app
        .send_headers("POST", "/ai/recharge", &sent, Some(body))
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert_eq!(answer["error"], json!(NO_PAYMENT_PROVIDER_MESSAGE));
    assert_eq!(
        headers.get("retry-after").map(|v| v.as_bytes()),
        Some(&b"5"[..])
    );
    Ok(())
}

#[tokio::test]
async fn credits_in_memory() -> TestResult {
    credits(&app(Stores::memory(), false), false).await?;
    credits(&app(Stores::memory(), true), true).await
}

#[tokio::test]
async fn credits_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    credits(&app(stores, true), true).await
}

#[tokio::test]
async fn investigation_rules_old_route_is_gone() -> TestResult {
    assert_eq!(RETIRED_AI_INVESTIGATION_RULE_PATH, "/ai-investigation-rule");
    assert!(!RETIRED_AI_INVESTIGATION_RULE_MESSAGE.is_empty());
    let app = app(Stores::memory(), false);
    // Every method, the route and what is under it, asked by anyone.
    for (method, path) in [
        ("POST", "/ai-investigation-rule"),
        (
            "GET",
            "/ai-investigation-rule/0f6a0c1e-0000-4000-8000-000000000000",
        ),
        ("DELETE", "/ai-investigation-rule/get-list/deeper"),
    ] {
        let answer = app
            .send(
                method,
                path,
                None,
                Some(PROJECT),
                Some(json!({ "data": {} })),
            )
            .await?;
        assert_eq!(answer.0, StatusCode::GONE, "{method} {path}");
        assert_eq!(
            answer.1,
            json!({ "message": RETIRED_AI_INVESTIGATION_RULE_MESSAGE })
        );
    }
    Ok(())
}

/// Regression test for `#16359` (`R2-T5-02`): a read-only credential (`mcp:read` OAuth delegation
/// token with `ProjectOwner` permission) must be rejected with 422 on `POST /ai/recharge`
/// with zero Stripe charges, while read-only AI routes remain accessible.
#[tokio::test]
async fn read_only_credential_cannot_recharge_ai_credits() -> TestResult {
    let app = app(Stores::memory(), true);
    app.stores
        .add_project(
            PROJECT,
            &InMemoryProject {
                billing: ProjectBillingDetails {
                    payment_provider_customer_id: Some("cus_read_only_guard".to_string()),
                    ..ProjectBillingDetails::default()
                },
                ..InMemoryProject::default()
            },
        )
        .await?;
    let _ = app.member(USER, PROJECT, &["ProjectOwner"])?;
    app.resolver.add_mcp_token(
        "ro-recharge-delegation",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-ro".to_string(),
            client_name: "Read-only MCP Client".to_string(),
            user_id: USER.to_string(),
            project_id: PROJECT.to_string(),
            can_write: false,
        },
    );

    let project_str = PROJECT.to_string();
    let ro_headers = [
        ("x-oneuptime-mcp-delegation", "ro-recharge-delegation"),
        ("tenantid", project_str.as_str()),
    ];
    let (status, _, body) = app
        .send_headers(
            "POST",
            "/ai/recharge",
            &ro_headers,
            Some(json!({ "amount": 500, "projectId": project_str })),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["message"], ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE);
    assert_eq!(
        *app.charger.charges.lock(),
        0,
        "read-only credential must never trigger a Stripe charge"
    );

    // Read-only AI billing/provider endpoints stay readable with the same mcp:read token.
    let (state_status, _, _) = app
        .send_headers("GET", "/ai/auto-recharge-state", &ro_headers, None)
        .await?;
    assert_eq!(state_status, StatusCode::OK);
    let (llms_status, _, _) = app
        .send_headers("POST", "/llm-provider/global-llms", &ro_headers, None)
        .await?;
    assert_eq!(llms_status, StatusCode::OK);
    Ok(())
}
