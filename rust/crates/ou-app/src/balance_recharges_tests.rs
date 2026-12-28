//! A server that bills its projects, on the app's own wiring: who recharges a balance.

use super::*;
use crate::ai_billing::tests::RecordingBillingProvider;
use crate::features::SharedWiring;
use crate::test_server::TestServer;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_billing::MarketplaceBalanceType::{Ai, SmsOrCall};
use ou_db_pg::InteractionProps;
use ou_notifications::project_messaging::{
    check_project_channel_gate_with_notice, ChannelGateOutcome, MessageForProject,
    PaidMessagingChannel,
};
use serde_json::{json, Value};
use tower::ServiceExt;

/// Somebody who recharges the balance by hand, somebody who saves Auto Recharge while the balances
/// are low, and a message that finds the balance low: each is charged once, through the payment
/// provider the Enterprise Edition gave the server, and the balance is there to be used (#17139).
#[tokio::test]
async fn a_balance_is_recharged_for_whoever_asks(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let settings = [
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
    ];
    let Some(server) = TestServer::start(&settings).await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "billingMarketplace",
               "enableSmsNotifications")
           VALUES ($1, 1, 'Acme', 'acme-recharges', 'AWS', TRUE)"#,
    )
    .bind(project)
    .execute(&server.pool)
    .await?;
    let bank = Arc::new(RecordingBillingProvider::default());
    server
        .database
        .set_billing_provider(Arc::clone(&bank) as Arc<dyn BillingProvider>);
    let parts = server.parts();
    let _wiring = SharedWiring::build(parts);

    let auth = Arc::new(InMemoryAuthResolver::new("balance-recharges-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let admin = auth.sign_user_jwt(&UserSessionClaims {
        user_id: Uuid::new_v4().to_string(),
        session_id: Some("session-1".to_string()),
        is_master_admin: true,
        exp: None,
    })?;
    let routes = ou_domain_core::build_router(crate::core_domain::state(
        parts.config,
        parts.env,
        parts.datastores,
        parts.database,
        parts.edition,
        auth,
        parts.datastores.app_cache(),
    ));
    let by_hand = json!({ "projectId": project.to_string(), "amount": 50 });
    let answer = routes
        .oneshot(
            Request::post("/api/notification/recharge")
                .header("authorization", format!("Bearer {admin}"))
                .header("content-type", "application/json")
                .body(Body::from(by_hand.to_string()))?,
        )
        .await?;
    assert_eq!(answer.status(), StatusCode::OK);

    let Value::Object(auto_recharge) = json!({
        "enableAutoRechargeSmsOrCallBalance": true,
        "autoRechargeSmsOrCallByBalanceInUSD": 25,
        "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD": 60,
        "enableAutoRechargeAiBalance": true,
        "autoAiRechargeByBalanceInUSD": 30,
        "autoRechargeAiWhenCurrentBalanceFallsInUSD": 10,
    }) else {
        return Err("no columns".into());
    };
    let table = ou_db_pg::metadata::find_table("Project").ok_or("no Project table")?;
    parts
        .database
        .service()
        .update_one_by_id(
            table,
            project,
            auto_recharge,
            None,
            &InteractionProps::root(),
        )
        .await?;
    let balances = r#"SELECT "smsOrCallCurrentBalanceInUSDCents", "aiCurrentBalanceInUSDCents"
                      FROM "Project" WHERE "_id" = $1"#;
    let held: (i32, i32) = sqlx::query_as(balances)
        .bind(project)
        .fetch_one(&server.pool)
        .await?;
    assert_eq!(held, (7_500, 3_000));

    sqlx::query(r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 0"#)
        .execute(&server.pool)
        .await?;
    let sms = check_project_channel_gate_with_notice(
        &server.pool,
        project,
        &MessageForProject {
            channel: PaidMessagingChannel::Sms,
            cost_cents: 5,
            should_charge: true,
            to: "+14155550100",
            said: None,
        },
        None,
        "https://oneuptime.example.com",
    )
    .await?;
    assert_eq!(sms, ChannelGateOutcome::Allowed);

    let charged = bank
        .marketplace_calls
        .lock()
        .map_err(|error| error.to_string())?
        .clone();
    let project = project.to_string();
    // Only what nobody asked for is an automatic recharge.
    assert_eq!(
        charged,
        [
            (project.clone(), SmsOrCall, 50.0, false),
            (project.clone(), SmsOrCall, 25.0, false),
            (project.clone(), Ai, 30.0, false),
            (project, SmsOrCall, 25.0, true),
        ]
    );
    Ok(())
}
