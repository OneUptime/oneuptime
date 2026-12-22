use super::*;

#[test]
fn deterministic_uuid_matches_node_v8_rfc9562_layout() {
    let id = ProductAnalyticsClient::deterministic_uuid("first_payment:proj-1");
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "8");
    assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
    assert_eq!(
        id,
        ProductAnalyticsClient::deterministic_uuid("first_payment:proj-1")
    );
    assert_ne!(
        id,
        ProductAnalyticsClient::deterministic_uuid("first_payment:proj-2")
    );
}

#[test]
fn google_analytics_client_id_and_campaign_details_match_node() {
    let cid = GoogleAnalyticsMpClient::client_id("user-123");
    let parts: Vec<&str> = cid.split('.').collect();
    assert_eq!(parts.len(), 2);
    assert!(parts[0].parse::<u32>().is_ok());
    assert!(parts[1].parse::<u32>().is_ok());
    assert_eq!(cid, GoogleAnalyticsMpClient::client_id("user-123"));

    // Empty attribution carries no consent signal and no campaign details.
    let empty = AttributionRow::default();
    assert!(!GoogleAnalyticsMpClient::has_attribution(&empty));
    assert!(GoogleAnalyticsMpClient::campaign_details(&empty).is_none());

    // Google Ads click with no UTMs synthesizes google / cpc + gadCampaignId.
    let mut gads = AttributionRow::default();
    gads.click_ids
        .insert("gclid".to_string(), Value::String("abc".to_string()));
    gads.gad_campaign_id = Some("9999".to_string());
    assert!(GoogleAnalyticsMpClient::has_attribution(&gads));
    let details = GoogleAnalyticsMpClient::campaign_details(&gads);
    assert_eq!(
        details,
        Some(Map::from_iter([
            ("source".to_string(), json!("google")),
            ("medium".to_string(), json!("cpc")),
            ("campaign_id".to_string(), json!("9999")),
        ]))
    );

    // Explicit UTMs are capped to 100 chars and preserve utmId over gadCampaignId.
    let long_source = "s".repeat(150);
    let utm = AttributionRow {
        utm_source: Some(long_source),
        utm_medium: Some("email".to_string()),
        utm_id: Some("explicit-id".to_string()),
        gad_campaign_id: Some("ignored-gad".to_string()),
        ..AttributionRow::default()
    };
    let details = GoogleAnalyticsMpClient::campaign_details(&utm);
    assert_eq!(
        details
            .as_ref()
            .and_then(|d| d.get("source"))
            .and_then(Value::as_str)
            .map(str::len),
        Some(100)
    );
    assert_eq!(
        details
            .as_ref()
            .and_then(|d| d.get("campaign_id"))
            .and_then(Value::as_str),
        Some("explicit-id")
    );
}

#[test]
fn google_analytics_purchase_body_includes_consent_and_capped_timestamp() {
    let now = Utc::now();
    let future = now + chrono::Duration::hours(2);
    let purchase = GoogleAnalyticsPurchase {
        user_id: "user-42".to_string(),
        transaction_id: "first_payment:proj-42".to_string(),
        value: 99.0,
        currency: "USD".to_string(),
        plan: "Growth".to_string(),
        occurred_at: future,
        attribution: AttributionRow {
            utm_source: Some("google".to_string()),
            utm_medium: Some("cpc".to_string()),
            utm_campaign: Some("brand".to_string()),
            ..AttributionRow::default()
        },
    };
    let body = GoogleAnalyticsMpClient::build_purchase_body(&purchase, now);
    assert_eq!(body["user_id"], "user-42");
    assert_eq!(
        body["timestamp_micros"],
        json!(now.timestamp_millis() * 1000)
    );
    assert_eq!(body["consent"]["ad_user_data"], "GRANTED");
    assert_eq!(body["consent"]["ad_personalization"], "GRANTED");
    assert_eq!(body["events"][0]["name"], "campaign_details");
    assert_eq!(body["events"][0]["params"]["campaign"], "brand");
    assert_eq!(body["events"][1]["name"], "purchase");
    assert_eq!(
        body["events"][1]["params"]["transaction_id"],
        "first_payment:proj-42"
    );
    assert_eq!(body["events"][1]["params"]["value"], json!(99.0));
    assert_eq!(
        body["events"][1]["params"]["items"][0]["item_name"],
        "Growth"
    );
}

#[test]
fn marketing_event_hashes_lowercased_email_and_builds_v1_envelope() {
    let attr = AttributionRow {
        utm_source: Some("newsletter".to_string()),
        utm_url: Some("https://oneuptime.com/?utm_source=newsletter".to_string()),
        ..AttributionRow::default()
    };
    let ev = build_marketing_event(
        MarketingEventType::SignUp,
        "sign_up:u1",
        Utc::now(),
        Some("  Alice@Example.COM "),
        Some(&attr),
        Map::from_iter([("userId".to_string(), json!("u1"))]),
    );
    assert_eq!(ev["schemaVersion"], json!(1));
    assert_eq!(ev["eventId"], "sign_up:u1");
    assert_eq!(ev["eventType"], "sign_up");
    assert_eq!(ev["email"], "Alice@Example.COM");
    assert_eq!(
        ev["emailHash"],
        json!(hex::encode(Sha256::digest(b"alice@example.com")))
    );
    assert_eq!(ev["attribution"]["utmSource"], "newsletter");
    assert_eq!(
        ev["attribution"]["utmUrl"],
        "https://oneuptime.com/?utm_source=newsletter"
    );
    assert_eq!(ev["data"]["userId"], "u1");
}
