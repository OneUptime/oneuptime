//! The file, image and custom-field file routes, the global configuration
//! routes, IP allow-listing, custom field definitions, notification credit,
//! custom domains, domain verification, ACME challenges and GitHub.

use crate::support::*;
use axum::http::StatusCode;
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
