//! The file, image and custom-field file routes, the global configuration
//! routes, IP allow-listing, custom field definitions, notification credit,
//! custom domains, domain verification, ACME challenges and GitHub.

use crate::support::*;
use axum::http::StatusCode;
use ou_domain_core::{CoreDomainConfig, CoreStore, GlobalConfigState};
use serde_json::{json, Value};

const MASTER_ONLY: &str = "Master administrator access is required.";
const SIGN_IN_FIRST: &str = "Authentication required.";

/// The server's products as a fresh installation has them: every one on.
fn every_product_on() -> Value {
    json!({
        "alerts": true,
        "cloud": true,
        "incidents": true,
        "kubernetes": true,
        "monitors": true,
        "network": true,
        "on-call": true,
        "status-pages": true,
    })
}

/// Node opens the server's products to a master admin and to the master API
/// key, which the command line reads them with
/// (`isAuthorizedMasterAdminOrMasterApiKeyMiddleware`), and to nobody else.
#[tokio::test]
async fn the_server_products_are_read_by_a_master_admin_or_the_master_api_key() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/global-config/server-products";
    for call in [fx.get(uri).as_master(), fx.get(uri).as_master_api_key()] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "products": every_product_on() }));
    }

    fx.get(uri)
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, SIGN_IN_FIRST);
    for call in [
        fx.get(uri).as_owner(),
        fx.get(uri).as_member(),
        fx.get(uri).as_outsider(),
        fx.get(uri).as_api_key(),
        fx.get(uri).as_read_only_mcp(),
    ] {
        call.send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    Ok(())
}

/// What `/global-config/vars` holds on a fresh installation: Node's
/// `GlobalConfigAPI.buildVarsResponse`.
fn fresh_vars() -> Value {
    json!({
        "disableUserProjectCreation": false,
        "disablePushNotifications": false,
        "canSendEmail": true,
        "canSendSmsOrCall": true,
        "canProjectsChooseCallVoice": false,
    })
}

/// Anybody reads the vars, signed in or not, so they hold only the switches
/// the pages follow and whether the server can send (Node's
/// `GlobalConfigAPI.buildVarsResponse`): never the version the server runs,
/// which tells anybody which published security issues it still has, and
/// which Node gives master admins alone.
#[tokio::test]
async fn the_vars_anybody_reads_never_tell_the_servers_version() -> TestResult {
    let fx = Fixture::new()?;
    for call in [
        fx.get("/api/global-config/vars"),
        fx.get("/api/global-config/vars").as_member(),
        fx.get("/api/global-config/vars").as_master(),
    ] {
        let reply = call.send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, fresh_vars());
    }
    Ok(())
}

/// Changes the server's global configuration as its settings pages would.
async fn configure(fx: &Fixture, change: impl FnOnce(&mut GlobalConfigState)) -> TestResult {
    let mut cfg = fx.store.get_global_config().await?;
    change(&mut cfg);
    fx.store.set_global_config(cfg).await?;
    Ok(())
}

/// A fixture for a self-hosted server: billing off.
fn self_hosted() -> Res<Fixture> {
    Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )
}

/// The vars follow the master admins' switches, and say no for a channel
/// whose settings are missing.
#[tokio::test]
async fn the_vars_follow_the_servers_switches_and_settings() -> TestResult {
    let fx = Fixture::new()?;
    configure(&fx, |cfg| {
        cfg.disable_user_project_creation = true;
        cfg.disable_push_notifications = true;
        cfg.email_configured = false;
        cfg.twilio_configured = false;
    })
    .await?;
    let reply = fx.get("/api/global-config/vars").send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "disableUserProjectCreation": true,
            "disablePushNotifications": true,
            "canSendEmail": false,
            "canSendSmsOrCall": false,
            "canProjectsChooseCallVoice": false,
        })
    );
    Ok(())
}

/// Projects choose the voice of their calls only on a self-hosted server
/// whose master admin let them (`ProjectCallVoice.areOffered`): never on
/// OneUptime Cloud, where billing is on.
#[tokio::test]
async fn projects_choose_a_call_voice_only_on_a_self_hosted_server_that_lets_them() -> TestResult {
    let cloud = Fixture::new()?;
    configure(&cloud, |cfg| cfg.let_projects_choose_call_voice = true).await?;
    let reply = cloud.get("/api/global-config/vars").send().await?;
    assert_eq!(reply.json["canProjectsChooseCallVoice"], json!(false));

    let fx = self_hosted()?;
    let reply = fx.get("/api/global-config/vars").send().await?;
    assert_eq!(reply.json, fresh_vars());
    configure(&fx, |cfg| cfg.let_projects_choose_call_voice = true).await?;
    let reply = fx.get("/api/global-config/vars").send().await?;
    assert_eq!(reply.json["canProjectsChooseCallVoice"], json!(true));
    Ok(())
}
