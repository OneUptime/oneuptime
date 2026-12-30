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
    PlanSubscription, ProductType, SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec,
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

#[tokio::test]
async fn change_plan_and_delete_project_require_a_session() -> Result<(), Box<dyn std::error::Error>>
{
    let store = Arc::new(InMemoryCoreStore::new());
    let pid = Uuid::new_v4().to_string();
    store.insert_project(ProjectRecord::new(&pid, "BillingProj"));
    let resolver = Arc::new(InMemoryAuthResolver::new("bp-signedout-jwt"));
    resolver.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let auth: Arc<dyn AuthResolver> = resolver;

    for billing_enabled in [false, true] {
        let state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                billing_enabled,
                ..CoreDomainConfig::default()
            },
            Arc::clone(&auth),
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        let app = build_router(Arc::new(state));
        for (method, path) in [
            (Method::PUT, format!("/api/project/{pid}/change-plan")),
            (Method::POST, format!("/api/project/{pid}/delete-project")),
        ] {
            for tenant in [Some(pid.as_str()), None] {
                let mut builder = Request::builder()
                    .method(method.clone())
                    .uri(&path)
                    .header("content-type", "application/json");
                if let Some(tid) = tenant {
                    builder = builder.header("tenantid", tid);
                }
                let req = builder.body(Body::from("{}"))?;
                let resp = app.clone().oneshot(req).await?;
                assert_eq!(
                    resp.status(),
                    StatusCode::UNAUTHORIZED,
                    "billing_enabled={billing_enabled} {method} {path} tenant={tenant:?}"
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn static_metered_plan_reports_price_and_is_noop() -> Result<(), Box<dyn std::error::Error>> {
    let price = MeteredPlanPrice {
        product_type: ProductType::ActiveMonitoring,
        price_id: Some("price_metered_1".to_string()),
    };
    let plan = StaticMeteredPlan { price };
    assert_eq!(plan.price().price_id(), "price_metered_1");
    assert_eq!(plan.price().product_type, ProductType::ActiveMonitoring);
    plan.report_quantity_to_billing_provider(
        "proj-1",
        MeteredPlanReportOptions {
            metered_plan_subscription_id: Some("sub_metered_1"),
            before_usage_write: None,
            authorization: None,
        },
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn void_open_invoices_records_failure_when_local_status_update_fails(
) -> Result<(), Box<dyn std::error::Error>> {
    let closed_pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
    closed_pool.close().await;
    let store: Arc<dyn CoreStore> = Arc::new(crate::PgCoreStore::new(closed_pool));
    let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::new("void-fail-secret"));
    let state = CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store);

    let outcome = plan_and_trial::void_open_invoices_for_trial_extension(
        &state,
        &TestBillingProvider,
        &Uuid::new_v4().to_string(),
        Some("cus_test_1"),
    )
    .await;

    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    assert!(
        outcome.voided_invoice_ids.is_empty(),
        "local DB failure must not count as voided: {:?}",
        outcome.voided_invoice_ids
    );
    assert_eq!(
        outcome.failed_to_void.len(),
        2,
        "{:?}",
        outcome.failed_to_void
    );
    let local_err = outcome
        .failed_to_void
        .iter()
        .find(|v| v["invoiceId"] == "in_open_ok")
        .ok_or("missing in_open_ok failure entry")?;
    assert_eq!(local_err["invoiceNumber"], "INV-001");
    assert!(
        local_err["error"].as_str().is_some_and(
            |m| m.contains("Invoice was voided at Stripe, but updating local status failed")
        ),
        "{local_err}"
    );
    Ok(())
}

#[tokio::test]
async fn delete_project_in_memory_notifies_slack_and_tolerates_cancel_subscription_error(
) -> Result<(), Box<dyn std::error::Error>> {
    #[derive(Debug)]
    struct FailingCancelProvider;
    #[async_trait]
    impl BillingProvider for FailingCancelProvider {
        async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
            TestBillingProvider
                .create_customer(NewCustomer {
                    name: "",
                    id: "",
                    email: "",
                })
                .await
        }
        async fn subscribe_to_plan(
            &self,
            req: SubscribeToPlan<'_>,
        ) -> Result<PlanSubscription, BillingError> {
            TestBillingProvider.subscribe_to_plan(req).await
        }
        async fn subscribe_to_metered_plan(
            &self,
            req: SubscribeToMeteredPlan<'_>,
        ) -> Result<MeteredSubscription, BillingError> {
            TestBillingProvider.subscribe_to_metered_plan(req).await
        }
        async fn is_promo_code_valid(&self, c: &str) -> Result<bool, BillingError> {
            TestBillingProvider.is_promo_code_valid(c).await
        }
        async fn change_plan(
            &self,
            a: &str,
            b: &[SubscriptionItemSpec],
            c: &str,
        ) -> Result<BillingSubscription, BillingError> {
            TestBillingProvider.change_plan(a, b, c).await
        }
        async fn change_quantity(&self, a: &str, b: u64, c: &str) -> Result<(), BillingError> {
            TestBillingProvider.change_quantity(a, b, c).await
        }
        async fn add_or_update_metered_pricing(
            &self,
            a: &str,
            b: &MeteredPlanPrice,
            c: u64,
            d: MeteredUsageWriteOptions<'_>,
        ) -> Result<(), BillingError> {
            TestBillingProvider
                .add_or_update_metered_pricing(a, b, c, d)
                .await
        }
        async fn pay_invoice(&self, id: &str) -> Result<InvoicePaymentResult, BillingError> {
            TestBillingProvider.pay_invoice(id).await
        }
        async fn extend_trial(&self, a: &str, b: u32, c: i64) -> Result<i64, BillingError> {
            TestBillingProvider.extend_trial(a, b, c).await
        }
        async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
            Err(BillingError::ServiceUnavailable("stripe timeout".into()))
        }
        async fn get_customer_balance(&self, id: &str) -> Result<i64, BillingError> {
            TestBillingProvider.get_customer_balance(id).await
        }
        async fn get_subscription_items(
            &self,
            id: &str,
        ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
            TestBillingProvider.get_subscription_items(id).await
        }
        async fn get_subscription(&self, id: &str) -> Result<BillingSubscription, BillingError> {
            TestBillingProvider.get_subscription(id).await
        }
        async fn get_subscription_status(
            &self,
            id: &str,
        ) -> Result<SubscriptionStatus, BillingError> {
            TestBillingProvider.get_subscription_status(id).await
        }
        async fn list_subscription_statuses(
            &self,
            a: Option<&str>,
            b: u32,
        ) -> Result<SubscriptionStatusPage, BillingError> {
            TestBillingProvider.list_subscription_statuses(a, b).await
        }
        async fn get_payment_methods(&self, id: &str) -> Result<Vec<PaymentMethod>, BillingError> {
            TestBillingProvider.get_payment_methods(id).await
        }
        async fn has_payment_methods(&self, id: &str) -> Result<bool, BillingError> {
            TestBillingProvider.has_payment_methods(id).await
        }
        async fn set_default_payment_method(&self, a: &str, b: &str) -> Result<(), BillingError> {
            TestBillingProvider.set_default_payment_method(a, b).await
        }
        async fn make_payment_method_default(&self, a: &str, b: &str) -> Result<(), BillingError> {
            TestBillingProvider.make_payment_method_default(a, b).await
        }
        async fn sync_subscription_payment_methods_with_customer_default(
            &self,
            id: &str,
        ) -> Result<Vec<String>, BillingError> {
            TestBillingProvider
                .sync_subscription_payment_methods_with_customer_default(id)
                .await
        }
        async fn delete_payment_method(&self, a: &str, b: &str) -> Result<(), BillingError> {
            TestBillingProvider.delete_payment_method(a, b).await
        }
        async fn get_setup_intent_secret(&self, id: &str) -> Result<String, BillingError> {
            TestBillingProvider.get_setup_intent_secret(id).await
        }
        async fn get_invoices(&self, id: &str) -> Result<Vec<Invoice>, BillingError> {
            TestBillingProvider.get_invoices(id).await
        }
        async fn get_invoice(&self, a: &str, b: &str) -> Result<Invoice, BillingError> {
            TestBillingProvider.get_invoice(a, b).await
        }
        async fn void_invoice(&self, id: &str) -> Result<(), BillingError> {
            TestBillingProvider.void_invoice(id).await
        }
        async fn generate_invoice_and_charge_customer(
            &self,
            req: InvoiceCharge<'_>,
        ) -> Result<(), BillingError> {
            TestBillingProvider
                .generate_invoice_and_charge_customer(req)
                .await
        }
    }

    let store = Arc::new(InMemoryCoreStore::new());
    let auth = Arc::new(InMemoryAuthResolver::new("delete-slack-secret"));
    let pid = Uuid::new_v4().to_string();
    let uid = Uuid::new_v4().to_string();
    let mut proj = ProjectRecord::new(&pid, "Closing Shop");
    proj.payment_provider_subscription_id = Some("sub_main_1".into());
    proj.payment_provider_metered_subscription_id = Some("sub_metered_1".into());
    store.insert_project(proj);
    store.insert_user(UserRecord::new(&uid, "owner@acme.test", "Owner"));
    auth.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        &uid,
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    auth.set_user_tenant_permissions(
        &uid,
        &pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: uid,
        session_id: Some("sess-del".into()),
        is_master_admin: false,
        exp: None,
    })?;
    let mut cfg = CoreDomainConfig {
        billing_enabled: true,
        ..CoreDomainConfig::default()
    };
    cfg.operator_slack.on_deleted_project = Some("http://127.0.0.1:1/slack-deleted".into());
    let mut state = CoreDomainState::with_in_memory_providers(
        cfg,
        auth as Arc<dyn AuthResolver>,
        Arc::clone(&store) as Arc<dyn CoreStore>,
    );
    state.billing_provider = Some(Arc::new(FailingCancelProvider));
    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));
    let (st, body) = call_json(
        &app,
        Method::POST,
        &format!("/api/project/{pid}/delete-project"),
        &token,
        Some(&pid),
        Some(json!({ "deletionReason": "Moving on" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(
        state
            .store
            .get_project(&pid)
            .await?
            .is_none_or(|p| p.is_deleted),
        "project must be marked deleted even if cancel_subscription fails"
    );
    Ok(())
}

#[tokio::test]
async fn non_master_admin_cannot_self_upgrade_to_custom_pricing_plan_via_yearly_id(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_billing::SubscriptionPlans;

    let auth = Arc::new(InMemoryAuthResolver::new("bp-plan-test-jwt"));
    let store = Arc::new(InMemoryCoreStore::new());
    let uid = Uuid::new_v4().to_string();
    let marketplace_pid = Uuid::new_v4().to_string();
    let card_pid = Uuid::new_v4().to_string();

    for (pid, marketplace, customer_id) in [
        (&marketplace_pid, Some("AWS".to_string()), None),
        (&card_pid, None, Some("cus_test123".to_string())),
    ] {
        let mut proj = ProjectRecord::new(pid, "Tenant");
        proj.plan = PlanType::Growth;
        proj.payment_provider_plan_id = Some("price_growth_monthly".into());
        proj.payment_provider_subscription_id = Some("sub_123".into());
        proj.payment_provider_customer_id = customer_id;
        proj.payment_provider_subscription_seats = Some(1);
        proj.billing_marketplace = marketplace;
        store.insert_project(proj);
        auth.add_project(ProjectAuthState {
            project_id: pid.clone(),
            is_blocked: false,
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_tenant_permissions(
            &uid,
            pid,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    auth.set_user_global_permissions(
        &uid,
        UserGlobalAccessPermission {
            project_ids: vec![marketplace_pid.clone(), card_pid.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: uid,
        session_id: Some("sess-plan".into()),
        is_master_admin: false,
        exp: None,
    })?;

    let cfg = CoreDomainConfig {
        billing_enabled: true,
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(
        cfg,
        auth as Arc<dyn AuthResolver>,
        Arc::clone(&store) as Arc<dyn CoreStore>,
    );
    state.billing_provider = Some(Arc::new(TestBillingProvider));
    state.subscription_plans = SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_monthly,price_growth_yearly,22,20,1,14",
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE",
            "Enterprise,price_ent_monthly,price_ent_yearly,-1,-1,2,14",
        ),
    ]);
    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));

    for (pid, plan_id) in [
        (&marketplace_pid, "price_ent_monthly"),
        (&marketplace_pid, "price_ent_yearly"),
        (&card_pid, "price_ent_monthly"),
        (&card_pid, "price_ent_yearly"),
    ] {
        let (st, body) = call_json(
            &app,
            Method::PUT,
            &format!("/api/project/{pid}/change-plan"),
            &token,
            Some(pid),
            Some(json!({ "paymentProviderPlanId": plan_id })),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "project {pid} plan {plan_id} must be rejected: {body}"
        );
        assert_eq!(
            state.store.get_project(pid).await?.map(|p| p.plan),
            Some(PlanType::Growth),
            "project {pid} plan must remain unchanged"
        );
    }
    Ok(())
}
