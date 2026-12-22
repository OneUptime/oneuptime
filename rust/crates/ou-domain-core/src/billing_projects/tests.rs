use super::*;
use crate::build_router;
use crate::state::{
    CoreDomainConfig, CoreDomainState, CoreStore, InMemoryCoreStore, ProjectRecord, UserRecord,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_billing::{
    BillingProvider, BillingSubscription, Invoice, InvoiceCharge, InvoicePaymentResult,
    MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentMethod,
    PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec,
    SubscriptionStatus, SubscriptionStatusPage,
};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;

#[derive(Debug)]
struct TestBillingProvider;

#[async_trait]
impl BillingProvider for TestBillingProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_1".into())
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
        Ok(true)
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
        Ok(())
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn extend_trial(&self, _: &str, days: u32, now_unix: i64) -> Result<i64, BillingError> {
        Ok(now_unix + i64::from(days) * 86_400)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(0)
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(Vec::new())
    }
    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Ok(SubscriptionStatus::Trialing)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Ok(SubscriptionStatusPage {
            subscriptions: Vec::new(),
            has_more: false,
        })
    }
    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Ok(Vec::new())
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        Ok(true)
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Ok(Vec::new())
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Ok("seti_secret".into())
    }
    async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        Ok(vec![
            Invoice {
                id: "in_open_ok".into(),
                amount: 2500,
                currency_code: "usd".into(),
                subscription_id: Some("sub_test_1".into()),
                status: "open".into(),
                downloadable_link: String::new(),
                customer_id: customer_id.to_string(),
                invoice_number: Some("INV-001".into()),
                invoice_date: Utc::now(),
                payment_intent_id: None,
            },
            Invoice {
                id: "in_open_fail".into(),
                amount: 1000,
                currency_code: "usd".into(),
                subscription_id: Some("sub_test_1".into()),
                status: "open".into(),
                downloadable_link: String::new(),
                customer_id: customer_id.to_string(),
                invoice_number: Some("INV-002".into()),
                invoice_date: Utc::now(),
                payment_intent_id: None,
            },
        ])
    }
    async fn get_invoice(
        &self,
        customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        Ok(Invoice {
            id: invoice_id.to_string(),
            amount: 2500,
            currency_code: "usd".into(),
            subscription_id: Some("sub_test_1".into()),
            status: "open".into(),
            downloadable_link: String::new(),
            customer_id: customer_id.to_string(),
            invoice_number: Some("INV-001".into()),
            invoice_date: Utc::now(),
            payment_intent_id: None,
        })
    }
    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        if invoice_id == "in_open_fail" {
            Err(BillingError::BadData("already finalized".into()))
        } else {
            Ok(())
        }
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
}

async fn call_json(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    pid: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    if let Some(p) = pid {
        b = b.header("tenantid", p);
    }
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))?,
        None => b.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let st = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((st, val))
}

#[tokio::test]
async fn billing_project_admin_routes_cover_extend_trial_adjust_balance_invoices_and_delete(
) -> Result<(), Box<dyn std::error::Error>> {
    let store = Arc::new(InMemoryCoreStore::new());
    let admin_id = Uuid::new_v4().to_string();
    let mut admin = UserRecord::new(&admin_id, "admin@example.com", "Master Admin");
    admin.is_master_admin = true;
    store.insert_user(admin);

    let pid = Uuid::new_v4().to_string();
    let mut proj = ProjectRecord::new(&pid, "BillingProj");
    proj.payment_provider_customer_id = Some("cus_test_1".into());
    proj.payment_provider_subscription_id = Some("sub_test_1".into());
    proj.payment_provider_metered_subscription_id = Some("sub_metered_1".into());
    proj.plan = PlanType::Growth;
    store.insert_project(proj);

    let resolver = Arc::new(InMemoryAuthResolver::new("bp-test-jwt"));
    resolver.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        &admin_id,
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    resolver.set_user_tenant_permissions(
        &admin_id,
        &pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.clone(),
        session_id: Some("sess-bp-admin".into()),
        is_master_admin: true,
        exp: None,
    })?;
    let auth: Arc<dyn AuthResolver> = resolver;

    // 1. Billing disabled -> 400 on extend-trial & adjust-balance
    let off_state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        Arc::clone(&auth),
        Arc::clone(&store) as Arc<dyn CoreStore>,
    );
    let off_app = build_router(Arc::new(off_state));
    let (st, _) = call_json(
        &off_app,
        Method::PUT,
        &format!("/api/project/{pid}/extend-trial"),
        &token,
        None,
        Some(json!({ "trialEndsAt": "2027-01-01T00:00:00Z" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &off_app,
        Method::PUT,
        &format!("/api/project/{pid}/adjust-balance"),
        &token,
        None,
        Some(json!({ "balanceType": "sms", "amountInUsdCents": 500 })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. Billing enabled -> extend-trial (bad date + valid date), adjust-balance (bad type + sms/ai), admin-invoices, delete-project
    let mut on_state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        auth,
        Arc::clone(&store) as Arc<dyn CoreStore>,
    );
    on_state.billing_provider = Some(Arc::new(TestBillingProvider));
    let on_app = build_router(Arc::new(on_state));

    let (st, _) = call_json(
        &on_app,
        Method::PUT,
        &format!("/api/project/{pid}/extend-trial"),
        &token,
        None,
        Some(json!({ "trialEndsAt": "not-a-date" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let future = (Utc::now() + chrono::Duration::days(30)).to_rfc3339();
    let (st, ext_body) = call_json(
        &on_app,
        Method::PUT,
        &format!("/api/project/{pid}/extend-trial"),
        &token,
        None,
        Some(json!({ "trialEndsAt": future, "voidOpenInvoices": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ext_body}");

    for bad_adj in [
        json!({ "balanceType": "unknown", "adjustmentType": "Add", "amountInUSD": 10, "reason": "x" }),
        json!({ "balanceType": "SmsOrCall", "adjustmentType": "Bogus", "amountInUSD": 10, "reason": "x" }),
        json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": "", "reason": "x" }),
        json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": -5, "reason": "x" }),
        json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": 0, "reason": "x" }),
        json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": 999999999, "reason": "x" }),
        json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": 5, "reason": "  " }),
    ] {
        let (st, _) = call_json(
            &on_app,
            Method::PUT,
            &format!("/api/project/{pid}/adjust-balance"),
            &token,
            None,
            Some(bad_adj),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    for (bt, adj, amt) in [
        ("SmsOrCall", "Add", json!(5.0)),
        ("SmsOrCall", "Deduct", json!("2.0")),
        ("AI", "Set", json!(10.0)),
    ] {
        let (st, b) = call_json(
            &on_app,
            Method::PUT,
            &format!("/api/project/{pid}/adjust-balance"),
            &token,
            None,
            Some(json!({
                "balanceType": bt,
                "adjustmentType": adj,
                "amountInUSD": amt,
                "reason": "credit"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{bt}/{adj}: {b}");
    }

    let (st, inv_body) = call_json(
        &on_app,
        Method::GET,
        &format!("/api/project/{pid}/admin-invoices"),
        &token,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{inv_body}");

    let (st, _) = call_json(
        &on_app,
        Method::PUT,
        &format!("/api/project/{pid}/admin-void-invoice"),
        &token,
        None,
        Some(json!({ "paymentProviderInvoiceId": "bad id!" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, void_ok) = call_json(
        &on_app,
        Method::PUT,
        &format!("/api/project/{pid}/admin-void-invoice"),
        &token,
        None,
        Some(json!({ "paymentProviderInvoiceId": "in_open_ok" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{void_ok}");

    let (st, del_body) = call_json(
        &on_app,
        Method::POST,
        &format!("/api/project/{pid}/delete-project"),
        &token,
        Some(&pid),
        Some(json!({ "deletionReason": "Testing cleanup" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{del_body}");
    Ok(())
}
