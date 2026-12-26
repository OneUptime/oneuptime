//! What somebody reads whom a cloud marketplace sent to OneUptime without a purchase it can set
//! up (#17306): a page that says where to find the purchase, never an empty one.

#[path = "support/identity.rs"]
mod identity;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use http_body_util::BodyExt;
use identity::Identities;
use ou_config::EnvSource;
use ou_ee::marketplace::{
    build_pg_cloud_marketplace_api_router, PgCloudMarketplaceState, PgMarketplaceStore,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Sends the form `body` to `/marketplace/<path>` of a server with `env`, or reads the page
/// there when `body` is `None`: its status, and the text of its page.
async fn arrive(
    env: &EnvSource,
    path: &str,
    body: Option<&str>,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    // None of these arrivals reads or writes a record.
    let store = PgMarketplaceStore::new(
        PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new().host("127.0.0.1").port(1)),
    );
    let state = Arc::new(PgCloudMarketplaceState::from_env(store, env));
    let app = build_pg_cloud_marketplace_api_router(state, Identities::new().auth());
    let request = Request::builder()
        .method(if body.is_some() { "POST" } else { "GET" })
        .uri(format!("/marketplace/{path}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.unwrap_or_default().to_owned()))?;
    let answer = app.oneshot(request).await?;
    let status = answer.status();
    assert_eq!(
        answer.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    let page = String::from_utf8(answer.into_body().collect().await?.to_bytes().to_vec())?;
    let (_, body) = page.split_once("<body>").ok_or("a page has a body")?;
    let mut text = String::new();
    let mut in_tag = false;
    for letter in body.chars() {
        match letter {
            '<' => {
                in_tag = true;
                text.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => text.push(letter),
            _ => {}
        }
    }
    Ok((
        status,
        text.split_whitespace().collect::<Vec<_>>().join(" "),
    ))
}

#[tokio::test]
async fn an_arrival_without_a_purchase_says_where_to_find_it() -> TestResult {
    let server = EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
    for (path, body, page) in [
        (
            "aws/register",
            None,
            "Open OneUptime from AWS Marketplace This page is where AWS Marketplace sends you after you subscribe to OneUptime. Open the subscription in AWS Marketplace and choose Set up your account. Go to OneUptime",
        ),
        (
            "aws/register",
            Some("x-amzn-marketplace-token="),
            "Open OneUptime from AWS Marketplace We did not receive your AWS Marketplace subscription. Open the subscription in AWS Marketplace and choose Set up your account. Go to OneUptime",
        ),
        (
            "azure/landing",
            None,
            "Open OneUptime from the Azure portal This page is where Microsoft sends you after you buy OneUptime. Open your SaaS subscription in the Azure portal or in Microsoft 365 admin center and select Configure account. Go to OneUptime",
        ),
        (
            "google-cloud/signup",
            None,
            "Open OneUptime from Google Cloud Marketplace This page is where Google Cloud Marketplace sends you after you buy OneUptime. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime. Go to OneUptime",
        ),
        (
            "google-cloud/signup",
            Some(""),
            "Open OneUptime from Google Cloud Marketplace We did not receive your Google Cloud Marketplace purchase. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime. Go to OneUptime",
        ),
    ] {
        assert_eq!(
            arrive(&server, path, body).await?,
            (StatusCode::BAD_REQUEST, page.to_string()),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_server_says_which_marketplace_it_does_not_sell_through() -> TestResult {
    let sells_nowhere = EnvSource::new();
    let sells_elsewhere = EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
    for (path, body, marketplace) in [
        (
            "aws/register",
            Some("x-amzn-marketplace-token=token"),
            "AWS Marketplace",
        ),
        ("azure/landing?token=token", None, "Microsoft Marketplace"),
        (
            "google-cloud/signup",
            Some("x-gcp-marketplace-token=token"),
            "Google Cloud Marketplace",
        ),
    ] {
        let page = format!(
            "{marketplace} is not available here This OneUptime server does not sell through {marketplace}. Go to OneUptime"
        );
        for env in [&sells_nowhere, &sells_elsewhere] {
            assert_eq!(
                arrive(env, path, body).await?,
                (StatusCode::NOT_FOUND, page.clone()),
                "{path}"
            );
        }
    }
    Ok(())
}

/// Somebody whom Google Cloud sent while Google's keys cannot be read is asked to come again, and
/// not told that their link has expired.
#[tokio::test]
async fn a_google_link_that_cannot_be_checked_is_not_said_to_have_expired() -> TestResult {
    let server = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("HOST", "oneuptime.example.com"),
        (
            "GOOGLE_CLOUD_MARKETPLACE_JWKS_URL",
            "http://127.0.0.1:1/jwks",
        ),
    ]);
    let head = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","kid":"a key"}"#);
    for (token, says) in [
        (
            format!("{head}.e30.c2lnbmVk"),
            "Something went wrong while we were reading your purchase from Google Cloud.",
        ),
        (
            "no-token".to_string(),
            "This link from Google Cloud Marketplace has expired.",
        ),
    ] {
        let sent = format!("x-gcp-marketplace-token={token}");
        let page = format!(
            "We could not set up your Google Cloud Marketplace purchase {says} Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again. Go to OneUptime"
        );
        assert_eq!(
            arrive(&server, "google-cloud/signup", Some(&sent)).await?,
            (StatusCode::BAD_REQUEST, page)
        );
    }
    Ok(())
}
