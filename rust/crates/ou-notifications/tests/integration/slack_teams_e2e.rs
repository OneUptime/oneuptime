use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_markdown::{
    parse_inline_image_data_uri, MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES,
    SLACK_HEADER_TEXT_MAX_LENGTH, SLACK_MAX_BLOCKS_PER_MESSAGE, SLACK_MAX_BLOCKS_PER_MODAL,
};
use ou_notifications::slack::{
    build_slack_blocks, is_valid_slack_incoming_webhook_url, is_valid_slack_upload_url,
    slack_image_block, SlackBlockInput, SlackButton, SlackClient,
};
use ou_notifications::teams::{
    build_adaptive_card_v15, build_incoming_webhook_message_card,
    is_valid_teams_incoming_webhook_url, validate_graph_next_link, BotFrameworkTokenVerifier,
    MicrosoftTeamsClient, MicrosoftTeamsCloud, MicrosoftTeamsServiceUrl, TeamsCardButton,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

/// Extract big-endian `(n, e)` bytes from a DER RSA SPKI (`SEQUENCE { alg, BIT STRING { SEQUENCE { INT n, INT e } } }`).
fn extract_rsa_n_e(spki_der: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    fn read_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let tag = *data.first()?;
        let b = *data.get(1)?;
        let (len, hdr) = if b < 0x80 {
            (b as usize, 2)
        } else {
            let n = (b & 0x7F) as usize;
            let mut l = 0usize;
            for &x in data.get(2..2 + n)? {
                l = (l << 8) | (x as usize);
            }
            (l, 2 + n)
        };
        let body = data.get(hdr..hdr + len)?;
        let rest = data.get(hdr + len..)?;
        Some((tag, body, rest))
    }
    let (_, seq, _) = read_tlv(spki_der)?;
    let (_, _, rest) = read_tlv(seq)?;
    let (bit_tag, bit_body, _) = read_tlv(rest)?;
    if bit_tag != 0x03 || bit_body.len() < 2 {
        return None;
    }
    let (_, rsa_seq, _) = read_tlv(&bit_body[1..])?;
    let (_, n_raw, rest2) = read_tlv(rsa_seq)?;
    let (_, e_raw, _) = read_tlv(rest2)?;
    let n = n_raw.strip_prefix(&[0]).unwrap_or(n_raw).to_vec();
    let e = e_raw.strip_prefix(&[0]).unwrap_or(e_raw).to_vec();
    Some((n, e))
}

fn sign_rs256_jwt(
    kp: &RsaKeyPair,
    header: &Value,
    claims: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let h = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
    let p = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{h}.{p}");
    let mut sig = vec![0u8; kp.public_modulus_len()];
    kp.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut sig,
    )?;
    Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
}

#[tokio::test]
async fn slack_blocks_upload_cache_and_fallback_post() -> TestResult {
    // Host pins
    assert!(is_valid_slack_incoming_webhook_url(
        "https://hooks.slack.com/services/T000/B000/XXXX"
    ));
    assert!(!is_valid_slack_incoming_webhook_url(
        "http://hooks.slack.com/services/T000/B000/XXXX"
    ));
    assert!(!is_valid_slack_incoming_webhook_url(
        "https://evil.slack.com/services/T000/B000/XXXX"
    ));
    assert!(is_valid_slack_upload_url(
        "https://files.slack.com/upload/v1/abc"
    ));
    assert!(!is_valid_slack_upload_url(
        "https://evil.example.com/upload/v1/abc"
    ));

    // Block Kit builder: Header truncation, tables -> bold pairs, >5 buttons -> overflow menu, images, caps
    let buttons: Vec<SlackButton> = (0..7)
        .map(|i| SlackButton {
            title: format!("Btn {i}"),
            action_id: format!("act_{i}"),
            value: Some(format!("v{i}")),
            url: if i == 0 {
                Some("https://oneuptime.local/inc/1".to_owned())
            } else {
                None
            },
            style: if i == 1 {
                Some("primary".to_owned())
            } else {
                None
            },
        })
        .collect();
    let img_block = slack_image_block("F123", "diagram");
    assert_eq!(img_block["type"], "image");

    let img_uri = format!("data:image/png;base64,{TINY_PNG_B64}");
    let uploaded = HashMap::from([(TINY_PNG_B64.to_owned(), "F_UPLOADED_1".to_owned())]);
    let inputs = vec![
        SlackBlockInput::Header("H".repeat(200)),
        SlackBlockInput::Markdown(format!(
            "| Service | Status |\n| --- | --- |\n| API | Down |\n\n![shot]({img_uri})"
        )),
        SlackBlockInput::Context(vec!["Updated just now".to_owned()]),
        SlackBlockInput::Buttons(buttons),
        SlackBlockInput::Divider,
    ];
    let built = build_slack_blocks(&inputs, &uploaded, false);
    assert!(built.blocks.len() <= SLACK_MAX_BLOCKS_PER_MESSAGE);
    assert!(
        built.blocks[0]["text"]["text"]
            .as_str()
            .unwrap_or("")
            .chars()
            .count()
            <= SLACK_HEADER_TEXT_MAX_LENGTH
    );
    assert_ne!(built.blocks, built.blocks_without_images);
    // Overflow menu present when >5 buttons
    let actions = built
        .blocks
        .iter()
        .find(|b| b["type"] == "actions")
        .ok_or("missing actions block")?;
    let elems = actions["elements"].as_array().ok_or("missing elements")?;
    assert_eq!(
        elems.last().and_then(|e| e["type"].as_str()),
        Some("overflow")
    );

    // Modal cap allows >50 up to 100 blocks
    let many: Vec<SlackBlockInput> = (0..65).map(|_| SlackBlockInput::Divider).collect();
    let modal_built = build_slack_blocks(&many, &HashMap::new(), true);
    assert_eq!(modal_built.blocks.len(), 65);
    assert!(modal_built.blocks.len() <= SLACK_MAX_BLOCKS_PER_MODAL);

    // Local mock Slack Web API + upload + incoming webhook server
    let upload_calls = Arc::new(AtomicUsize::new(0));
    let post_calls = Arc::new(AtomicUsize::new(0));
    let uc = Arc::clone(&upload_calls);
    let pc = Arc::clone(&post_calls);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let upload_target = format!("{base}/upload-bin");

    let app = Router::new()
        .route(
            "/files.getUploadURLExternal",
            post({
                let ut = upload_target.clone();
                let u = Arc::clone(&uc);
                move || {
                    let ut2 = ut.clone();
                    let u2 = Arc::clone(&u);
                    async move {
                        u2.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "ok": true, "upload_url": ut2, "file_id": "F999" }))
                    }
                }
            }),
        )
        .route("/upload-bin", post(|_body: Bytes| async { StatusCode::OK }))
        .route(
            "/files.completeUploadExternal",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route(
            "/chat.postMessage",
            post(move |Json(body): Json<Value>| {
                let p = Arc::clone(&pc);
                async move {
                    let n = p.fetch_add(1, Ordering::SeqCst);
                    if n == 0 && body.get("thread_ts").is_some() {
                        return Json(json!({ "ok": false, "error": "thread_not_found" }));
                    }
                    if n == 1
                        && body
                            .get("blocks")
                            .and_then(Value::as_array)
                            .is_some_and(|a| a.iter().any(|b| b["type"] == "image"))
                    {
                        return Json(json!({ "ok": false, "error": "invalid_blocks" }));
                    }
                    Json(json!({ "ok": true, "ts": "1700000000.000100", "channel": "C1" }))
                }
            }),
        )
        .route(
            "/chat.update",
            post(|| async { Json(json!({ "ok": true, "ts": "1700000000.000100" })) }),
        )
        .route(
            "/chat.delete",
            post(|| async { Json(json!({ "ok": true })) }),
        )
        .route("/incoming", post(|| async { (StatusCode::OK, "ok") }));

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let slack = SlackClient::new(&base, false);
    let png_img = parse_inline_image_data_uri(&img_uri).ok_or("png parse failed")?;
    let webp_img = parse_inline_image_data_uri(
        "data:image/webp;base64,UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=",
    )
    .ok_or("webp parse failed")?;
    let images = vec![(&png_img, "shot"), (&webp_img, "webp")];
    let up1 = slack.upload_inline_images("xoxb-tok", &images).await;
    assert_eq!(up1.get(TINY_PNG_B64).map(String::as_str), Some("F999"));
    assert_eq!(up1.len(), 1);
    assert_eq!(upload_calls.load(Ordering::SeqCst), 1);

    // 1h cache hit -> no second API call!
    let up2 = slack.upload_inline_images("xoxb-tok", &images[..1]).await;
    assert_eq!(up2.get(TINY_PNG_B64).map(String::as_str), Some("F999"));
    assert_eq!(upload_calls.load(Ordering::SeqCst), 1);

    // chat.postMessage falls back from thread_not_found AND invalid_blocks -> succeeds!
    let posted = slack
        .chat_post_message("xoxb-tok", "C1", "fallback", &built, Some("111.222"))
        .await?;
    assert_eq!(posted.ts, "1700000000.000100");
    assert!(posted.retried_without_thread);
    assert!(posted.retried_without_images);

    let upd = slack
        .chat_update("xoxb-tok", "C1", &posted.ts, "updated", &[])
        .await?;
    assert_eq!(upd["ok"], true);

    let del = slack.chat_delete("xoxb-tok", "C1", &posted.ts).await?;
    assert_eq!(del["ok"], true);

    slack
        .send_incoming_webhook(&format!("{base}/incoming"), "hello", Some(&[]))
        .await?;

    // Enforced host guard rejects non-hooks.slack.com URL
    let strict_slack = SlackClient::new(&base, true);
    assert!(strict_slack
        .send_incoming_webhook(&format!("{base}/incoming"), "hello", None)
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn teams_four_cloud_table_ssrf_jwks_rs256_and_card_retry_ladder() -> TestResult {
    // 1. Exact 4-cloud table — invalid cloud MUST error, never fall back to commercial!
    assert_eq!(
        MicrosoftTeamsCloud::parse(None)?,
        MicrosoftTeamsCloud::Commercial
    );
    assert_eq!(
        MicrosoftTeamsCloud::parse(Some("commercial"))?,
        MicrosoftTeamsCloud::Commercial
    );
    assert_eq!(
        MicrosoftTeamsCloud::parse(Some("gcc"))?,
        MicrosoftTeamsCloud::Gcc
    );
    assert_eq!(
        MicrosoftTeamsCloud::parse(Some("gcc-high"))?,
        MicrosoftTeamsCloud::GccHigh
    );
    assert_eq!(
        MicrosoftTeamsCloud::parse(Some("dod"))?,
        MicrosoftTeamsCloud::DoD
    );
    assert!(MicrosoftTeamsCloud::parse(Some("china")).is_err());
    assert!(MicrosoftTeamsCloud::parse(Some("unknown")).is_err());

    assert_eq!(
        MicrosoftTeamsCloud::GccHigh.hosts().graph_origin,
        "https://graph.microsoft.us"
    );
    assert_eq!(
        MicrosoftTeamsCloud::DoD.hosts().graph_origin,
        "https://dod-graph.microsoft.us"
    );
    assert!(MicrosoftTeamsCloud::is_graph_host("graph.microsoft.com"));
    assert!(MicrosoftTeamsCloud::is_graph_host("graph.microsoft.us"));
    assert!(MicrosoftTeamsCloud::is_graph_host("dod-graph.microsoft.us"));
    assert!(!MicrosoftTeamsCloud::is_graph_host("graph.evil.com"));

    // 2. ServiceUrl SSRF boundary
    assert!(MicrosoftTeamsServiceUrl::is_trusted(
        "https://smba.trafficmanager.net/amer/"
    ));
    assert!(MicrosoftTeamsServiceUrl::is_trusted(
        "https://smba.infra.gcc.teams.microsoft.com/amer/"
    ));
    assert!(MicrosoftTeamsServiceUrl::is_trusted(
        "https://smba.infra.gov.teams.microsoft.us/us/"
    ));
    assert!(MicrosoftTeamsServiceUrl::is_trusted(
        "https://westus.botapi.skype.com/"
    ));
    // Reject HTTP, ports, userinfo, and untrusted hosts
    assert!(!MicrosoftTeamsServiceUrl::is_trusted(
        "http://smba.trafficmanager.net/amer/"
    ));
    assert!(!MicrosoftTeamsServiceUrl::is_trusted(
        "https://smba.trafficmanager.net:8443/amer/"
    ));
    assert!(!MicrosoftTeamsServiceUrl::is_trusted(
        "https://user:pass@smba.trafficmanager.net/amer/"
    ));
    assert!(!MicrosoftTeamsServiceUrl::is_trusted(
        "https://evil-smba.trafficmanager.net/"
    ));
    assert!(!MicrosoftTeamsServiceUrl::is_trusted(
        "https://169.254.169.254/latest/meta-data/"
    ));
    assert!(MicrosoftTeamsServiceUrl::resolve(
        Some("https://evil.example.com/"),
        MicrosoftTeamsCloud::Commercial
    )
    .is_err());
    assert_eq!(
        MicrosoftTeamsServiceUrl::resolve(None, MicrosoftTeamsCloud::GccHigh)?,
        MicrosoftTeamsCloud::GccHigh.hosts().default_service_url
    );

    // @odata.nextLink and Incoming Webhook allowlists
    assert!(validate_graph_next_link(
        "https://graph.microsoft.com/v1.0/teams?$skiptoken=1",
        MicrosoftTeamsCloud::Commercial
    )
    .is_ok());
    assert!(validate_graph_next_link(
        "https://evil.com/v1.0/teams",
        MicrosoftTeamsCloud::Commercial
    )
    .is_err());
    assert!(is_valid_teams_incoming_webhook_url(
        "https://contoso.webhook.office.com/webhookb2/abc"
    ));
    assert!(is_valid_teams_incoming_webhook_url(
        "https://prod-01.westus.logic.azure.com/workflows/abc"
    ));
    assert!(is_valid_teams_incoming_webhook_url(
        "https://default123.environment.api.powerplatform.com/powerautomate/triggers"
    ));
    assert!(!is_valid_teams_incoming_webhook_url(
        "https://evil.example.com/webhook"
    ));

    // 3. Adaptive Card v1.5 & Incoming Webhook MessageCard builders
    let img_md = format!("**Incident** ![chart](data:image/png;base64,{TINY_PNG_B64})");
    let card = build_adaptive_card_v15(
        "DB Down",
        &img_md,
        &[TeamsCardButton {
            title: "Acknowledge".to_owned(),
            url: Some("https://oneuptime.local/ack".to_owned()),
            data: None,
        }],
        MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[0],
        true,
    );
    assert_eq!(card["version"], "1.5");
    let webhook_card = build_incoming_webhook_message_card("DB Down", &"Z".repeat(30_000));
    assert_eq!(webhook_card["@type"], "MessageCard");
    assert!(webhook_card.to_string().len() <= 24 * 1024 + 512);

    // 4. BotFrameworkTokenVerifier with local OpenID + JWKS server + real RSA-2048 RS256 JWTs
    let rsa_priv = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let rsa_kp = RsaKeyPair::from_pkcs8(rsa_priv.as_der()?.as_ref())?;
    let rsa_spki = rsa_priv.public_key().as_der()?;
    let (n_bytes, e_bytes) = extract_rsa_n_e(rsa_spki.as_ref()).ok_or("RSA SPKI parse failed")?;
    let n_b64 = URL_SAFE_NO_PAD.encode(&n_bytes);
    let e_b64 = URL_SAFE_NO_PAD.encode(&e_bytes);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let jwks_url = format!("{base}/jwks");
    let activity_hits = Arc::new(AtomicUsize::new(0));
    let ah = Arc::clone(&activity_hits);

    let app = Router::new()
        .route(
            "/openid",
            get({
                let ju = jwks_url.clone();
                move || {
                    let ju2 = ju.clone();
                    async move { Json(json!({ "jwks_uri": ju2 })) }
                }
            }),
        )
        .route(
            "/jwks",
            get(move || {
                let n = n_b64.clone();
                let e = e_b64.clone();
                async move {
                    Json(json!({
                        "keys": [
                            {
                                "kid": "kid-valid",
                                "kty": "RSA",
                                "n": n,
                                "e": e,
                                "endorsements": ["msteams"]
                            },
                            {
                                "kid": "kid-skype-only",
                                "kty": "RSA",
                                "n": n,
                                "e": e,
                                "endorsements": ["skype"]
                            }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|| async {
                Json(json!({ "access_token": "ms-access-tok", "expires_in": 3600 }))
            }),
        )
        .route(
            "/v3/conversations/{conv}/activities",
            post(move |Json(body): Json<Value>| {
                let h = Arc::clone(&ah);
                async move {
                    let n = h.fetch_add(1, Ordering::SeqCst);
                    let card_body = &body["attachments"][0]["content"]["body"];
                    let has_img = card_body
                        .as_array()
                        .is_some_and(|a| a.iter().any(|x| x["type"] == "Image"));
                    if n == 0 && has_img {
                        // First attempt refused for image -> should retry at same 40KiB budget without images
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": { "code": "BadSyntax", "message": "image rejected" } })),
                        );
                    }
                    if n == 1 {
                        // Second attempt refused as 413 MessageSizeTooBig -> steps down to 20 KiB rung!
                        return (
                            StatusCode::PAYLOAD_TOO_LARGE,
                            Json(json!({ "error": { "code": "MessageSizeTooBig", "message": "too big" } })),
                        );
                    }
                    (StatusCode::CREATED, Json(json!({ "id": "act-999" })))
                }
            }),
        )
        .route("/teams-webhook", post(|| async { (StatusCode::OK, "1") }));

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        "bot-app-id-1",
        Some(format!("{base}/openid")),
    );

    let now = 1_700_000_000i64;
    let valid_claims = json!({
        "iss": "https://api.botframework.com",
        "aud": "bot-app-id-1",
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": "https://smba.trafficmanager.net/amer/"
    });
    let valid_jwt = sign_rs256_jwt(
        &rsa_kp,
        &json!({ "alg": "RS256", "kid": "kid-valid" }),
        &valid_claims,
    )?;
    let verified = verifier
        .verify_request(&format!("Bearer {valid_jwt}"), "msteams", now)
        .await?;
    assert_eq!(verified.audience, "bot-app-id-1");
    assert_eq!(
        verified.service_url.as_deref(),
        Some("https://smba.trafficmanager.net/amer/")
    );

    // Reject non-msteams channelId
    assert!(verifier
        .verify_request(&format!("Bearer {valid_jwt}"), "directline", now)
        .await
        .is_err());

    // Reject algorithm substitution (HS256)
    let hs256_jwt = sign_rs256_jwt(
        &rsa_kp,
        &json!({ "alg": "HS256", "kid": "kid-valid" }),
        &valid_claims,
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {hs256_jwt}"), "msteams", now)
        .await
        .is_err());

    // Reject missing msteams endorsement
    let wrong_endorsement = sign_rs256_jwt(
        &rsa_kp,
        &json!({ "alg": "RS256", "kid": "kid-skype-only" }),
        &valid_claims,
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {wrong_endorsement}"), "msteams", now)
        .await
        .is_err());

    // Reject expired token (beyond 300s skew)
    let expired_jwt = sign_rs256_jwt(
        &rsa_kp,
        &json!({ "alg": "RS256", "kid": "kid-valid" }),
        &json!({
            "iss": "https://api.botframework.com",
            "aud": "bot-app-id-1",
            "exp": now - 400,
            "serviceurl": "https://smba.trafficmanager.net/amer/"
        }),
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {expired_jwt}"), "msteams", now)
        .await
        .is_err());

    // Reject untrusted serviceurl in JWT
    let bad_svc_jwt = sign_rs256_jwt(
        &rsa_kp,
        &json!({ "alg": "RS256", "kid": "kid-valid" }),
        &json!({
            "iss": "https://api.botframework.com",
            "aud": "bot-app-id-1",
            "exp": now + 600,
            "serviceurl": "https://evil.example.com/"
        }),
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {bad_svc_jwt}"), "msteams", now)
        .await
        .is_err());

    // Unknown kid triggers refresh once, then cooldown blocks immediate repeat refresh
    let unknown_kid_jwt = sign_rs256_jwt(
        &rsa_kp,
        &json!({ "alg": "RS256", "kid": "kid-unknown" }),
        &valid_claims,
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {unknown_kid_jwt}"), "msteams", now)
        .await
        .is_err());
    assert!(verifier
        .verify_request(&format!("Bearer {unknown_kid_jwt}"), "msteams", now)
        .await
        .is_err());

    // 5. MicrosoftTeamsClient token caching + proactive card image-strip & 413 ladder + webhook
    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = Some(base.clone());
    let bot_tok = teams
        .get_bot_access_token("tenant-1", "app-1", "sec-1")
        .await?;
    let bot_tok2 = teams
        .get_bot_access_token("tenant-1", "app-1", "sec-1")
        .await?;
    assert_eq!(bot_tok, "ms-access-tok");
    assert_eq!(bot_tok2, "ms-access-tok");
    let graph_tok = teams
        .get_graph_access_token("tenant-1", "app-1", "sec-1")
        .await?;
    assert_eq!(graph_tok, "ms-access-tok");

    // Long enough that the 20 KiB rung's card is cut shorter than the refused
    // 40 KiB one: a rung whose card is the one just refused is skipped.
    let ladder_md = format!("{img_md}\n\n{}", "word ".repeat(3_000));
    let sent = teams
        .send_proactive_card(Some(&base), "conv-1", &bot_tok, "DB Alert", &ladder_md, &[])
        .await?;
    assert_eq!(sent.activity_id, "act-999");
    assert!(sent.stripped_images);
    assert_eq!(
        sent.budget_used,
        MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[1]
    );

    teams
        .send_incoming_webhook(&format!("{base}/teams-webhook"), "Alert", "Body")
        .await?;
    Ok(())
}
