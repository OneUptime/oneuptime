//! Operator Slack incoming webhook notices (#14691) over real PostgreSQL and a local mock Slack
//! webhook server:
//! - `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER` on `User` creation (`AccountEmailHooks` &
//!   `ou-auth` signup `UserCreatedObserver`)
//! - `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT` on `Project` creation (`ProjectHooks`)
//! - `NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT` on `Project` deletion (`ProjectHooks`),
//!   reading live subscription status BEFORE cancelling the subscription and quoting deletion
//!   feedback with `<!channel>` escaped.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::Uri;
use axum::response::IntoResponse;
use axum::Router;
use ou_auth::oidc::SsrfGuardedOidcHttpFetcher;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::router::{CreatedUserEvent, IdentityAppState, UserCreatedObserver};
use ou_auth::store::InMemoryIdentityStore;
use ou_auth::AuthConfig;
use ou_billing::{
    BillingError, BillingProvider, BillingSettings, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    AccessChangeRelay, CreateBy, DeleteBy, InteractionProps, PermissionRefreshRelay,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::hooks::{register_model_hooks_with_billing, ProjectBillingConfig};
use ou_notifications::operator_slack::{
    post_operator_slack, user_created_text, OperatorSlackWebhooks, UserCreatedNotice,
};
use ou_notifications::slack::SlackClient;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone)]
pub(super) struct RecordedPost {
    pub(super) path: String,
    pub(super) body: Value,
}

pub(super) type SharedPosts = Arc<Mutex<Vec<RecordedPost>>>;

async fn capture_slack_post(
    State(posts): State<SharedPosts>,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    posts.lock().push(RecordedPost {
        path: uri.path().to_owned(),
        body: parsed,
    });
    "ok"
}

pub(super) async fn start_fake_slack() -> TestResult<(String, SharedPosts)> {
    let posts = SharedPosts::default();
    let app = Router::new()
        .fallback(capture_slack_post)
        .with_state(Arc::clone(&posts));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, posts))
}

pub(super) async fn wait_for_posts(posts: &SharedPosts, expected: usize) -> Vec<RecordedPost> {
    for _ in 0..80 {
        let current = posts.lock().clone();
        if current.len() >= expected {
            return current;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    posts.lock().clone()
}

/// Billing provider stub that records `get_subscription_status` vs `cancel_subscription` order so
/// we prove status is read strictly BEFORE cancellation (#14691).
#[derive(Debug, Default)]
struct OrderingBillingProvider {
    events: Mutex<Vec<String>>,
}

#[async_trait]
impl BillingProvider for OrderingBillingProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_plan(
        &self,
        _: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn cancel_subscription(&self, id: &str) -> Result<(), BillingError> {
        self.events.lock().push(format!("cancel:{id}"));
        Ok(())
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(0)
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_status(&self, id: &str) -> Result<SubscriptionStatus, BillingError> {
        self.events.lock().push(format!("status:{id}"));
        Ok(SubscriptionStatus::Active)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
}

#[tokio::test]
async fn user_and_project_lifecycle_hooks_post_to_operator_slack_webhooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (base, posts) = start_fake_slack().await?;

    let webhooks = OperatorSlackWebhooks {
        on_created_user: Some(format!("{base}/services/user")),
        on_created_project: Some(format!("{base}/services/project-created")),
        on_deleted_project: Some(format!("{base}/services/project-deleted")),
        on_ai_feedback: None,
        slack_client: Some(SlackClient::new(&base, false)),
    };

    let billing = Arc::new(OrderingBillingProvider::default());
    let billing_config = ProjectBillingConfig {
        billing_enabled: true,
        billing_settings: BillingSettings::new(true, "sk_test_operator_slack", ""),
        subscription_plans: SubscriptionPlans::default(),
        billing_provider: Some(Arc::clone(&billing) as Arc<dyn BillingProvider>),
        cache: Some(Arc::new(LocalCacheBackend::new(64))),
        operator_slack: webhooks,
        ..ProjectBillingConfig::default()
    };

    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_billing(
        &mut hooks,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        billing_config,
    )?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "operator-slack-test-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));

    // 1. Creating a User triggers NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER.
    let user_table = find_table("User").ok_or("no User table")?;
    let user_created = service
        .create_with(
            user_table,
            CreateBy::new(
                json!({
                    "email": "ada@acme.test",
                    "name": "Ada <!channel>",
                    "companyName": "Acme Corp",
                    "companyPhoneNumber": "+14155550199",
                    "utmSource": "google",
                    "utmMedium": "cpc",
                    "utmCampaign": "launch"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    let user_id = user_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no user id")?
        .to_owned();

    let got = wait_for_posts(&posts, 1).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].path, "/services/user");
    let user_payload = got[0].body.to_string();
    assert!(
        user_payload.contains("New OneUptime User:"),
        "{user_payload}"
    );
    assert!(user_payload.contains("ada@acme.test"), "{user_payload}");
    assert!(user_payload.contains("Acme Corp"), "{user_payload}");
    assert!(user_payload.contains("+14155550199"), "{user_payload}");
    assert!(
        user_payload.contains("google / cpc / launch"),
        "{user_payload}"
    );
    assert!(
        !user_payload.contains("<!channel>"),
        "<!channel> must be escaped: {user_payload}"
    );

    // 2. Creating a Project triggers NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT.
    let project_table = find_table("Project").ok_or("no Project table")?;
    let mut create_props = InteractionProps::root();
    create_props.user_id = Some(user_id.clone());
    let project_created = service
        .create_with(
            project_table,
            CreateBy::new(
                json!({
                    "name": "Payments <!here>",
                    "planName": "Growth",
                    "paymentProviderSubscriptionId": "sub_flat_123",
                    "paymentProviderSubscriptionStatus": "trialing",
                    "createdByUserId": user_id,
                    "createdOwnerName": "Ada",
                    "createdOwnerEmail": "ada@acme.test"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                create_props,
            ),
        )
        .await?;
    let project_id = project_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no project id")?
        .to_owned();

    let got = wait_for_posts(&posts, 2).await;
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[1].path, "/services/project-created");
    let created_payload = got[1].body.to_string();
    assert!(
        created_payload.contains("Project Created:"),
        "{created_payload}"
    );
    assert!(created_payload.contains(&project_id), "{created_payload}");
    assert!(
        created_payload.contains("Ada (ada@acme.test)"),
        "{created_payload}"
    );
    assert!(created_payload.contains("Growth"), "{created_payload}");
    assert!(created_payload.contains("trialing"), "{created_payload}");
    assert!(
        !created_payload.contains("<!here>"),
        "<!here> must be escaped: {created_payload}"
    );

    // 3. Deleting the Project triggers NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT with live
    //    subscription status read BEFORE cancellation, and quotes the deletion reason.
    let mut delete_by = DeleteBy::by_id(Uuid::parse_str(&project_id)?, InteractionProps::root());
    delete_by.misc_data_props.insert(
        "deletionReason".to_owned(),
        Value::String("Moving to enterprise <!channel>".to_owned()),
    );
    let deleted = service.delete_by(project_table, delete_by).await?;
    assert_eq!(deleted, 1);

    let got = wait_for_posts(&posts, 3).await;
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[2].path, "/services/project-deleted");
    let deleted_payload = got[2].body.to_string();
    assert!(
        deleted_payload.contains("Project Deleted:"),
        "{deleted_payload}"
    );
    assert!(deleted_payload.contains(&project_id), "{deleted_payload}");
    assert!(deleted_payload.contains("GMT"), "{deleted_payload}");
    assert!(
        deleted_payload.contains("Project Subscription Status:* active"),
        "live status before cancellation should appear: {deleted_payload}"
    );
    assert!(
        deleted_payload.contains("> Moving to enterprise"),
        "{deleted_payload}"
    );
    assert!(
        !deleted_payload.contains("<!channel>"),
        "<!channel> must be escaped: {deleted_payload}"
    );

    // Verify get_subscription_status ran strictly BEFORE cancel_subscription.
    let events = billing.events.lock().clone();
    assert_eq!(
        events,
        vec![
            "status:sub_flat_123".to_owned(),
            "cancel:sub_flat_123".to_owned()
        ]
    );
    Ok(())
}

#[derive(Debug)]
struct TestSlackUserObserver {
    webhooks: OperatorSlackWebhooks,
}

#[async_trait]
impl UserCreatedObserver for TestSlackUserObserver {
    async fn on_user_created(&self, event: CreatedUserEvent) {
        let Some(url) = self.webhooks.on_created_user.as_deref() else {
            return;
        };
        let text = user_created_text(&UserCreatedNotice {
            email: Some(event.email),
            name: (!event.name.is_empty()).then_some(event.name),
            company_phone_number: event.company_phone_number,
            company_name: event.company_name,
            ..UserCreatedNotice::default()
        });
        let client = self.webhooks.client();
        post_operator_slack(
            &client,
            url,
            &text,
            "user creation",
            None,
            Some(&event.user_id),
        )
        .await;
    }
}

/// Signing up through `ou-auth` invokes `UserCreatedObserver` in the background (`AfterAnswer`)
/// and posts the user's email, name, phone, and company to `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`.
#[tokio::test]
async fn auth_signup_notifies_operator_slack_user_created_observer() -> TestResult {
    let (base, posts) = start_fake_slack().await?;
    let webhooks = OperatorSlackWebhooks {
        on_created_user: Some(format!("{base}/services/auth-signup")),
        slack_client: Some(SlackClient::new(&base, false)),
        ..OperatorSlackWebhooks::default()
    };

    let state = Arc::new(
        IdentityAppState::new(
            AuthConfig::new("ou.test", ou_auth::HttpProtocol::Https, "test-auth-secret"),
            Arc::new(InMemoryIdentityStore::default()),
            Arc::new(InMemoryChallengeStore::default()),
            Arc::new(SsrfGuardedOidcHttpFetcher::default()),
        )?
        .with_user_created_observer(Arc::new(TestSlackUserObserver { webhooks })),
    );
    let router = ou_auth::router::build_identity_router(Arc::clone(&state));
    let response = tower::ServiceExt::oneshot(
        router,
        axum::http::Request::builder()
            .method("POST")
            .uri("/api/identity/signup")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                json!({
                    "data": {
                        "email": "signup@acme.test",
                        "password": "StrongPassword!123",
                        "name": "Grace Hopper",
                        "companyName": "Navy Lab",
                        "companyPhoneNumber": "+12025550101"
                    }
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    state.after_answer.wait().await;

    let got = wait_for_posts(&posts, 1).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].path, "/services/auth-signup");
    let body = got[0].body.to_string();
    assert!(body.contains("New OneUptime User:"), "{body}");
    assert!(body.contains("signup@acme.test"), "{body}");
    assert!(body.contains("Grace Hopper"), "{body}");
    assert!(body.contains("Navy Lab"), "{body}");
    assert!(body.contains("+12025550101"), "{body}");
    Ok(())
}
