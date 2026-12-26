use super::*;
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{Html, Redirect};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::AllowlistEntry;
use std::future::IntoFuture;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpListener;

/// The team wrote the first two mentions, a visitor of a form the third.
#[test]
fn a_mention_the_team_wrote_reaches_slack_and_a_visitors_does_not() {
    let visitors = ou_markdown::neutralize_untrusted_markdown("<!channel> help");
    let blocks = slack_blocks_of(&[
        PostBlock::Markdown(format!(
            "Call <!subteam^S0SRE> and <@U0123ANA>.\n\n{visitors}"
        )),
        PostBlock::Context("Seen by <!here>".to_string()),
    ]);
    assert_eq!(
        blocks[0]["text"]["text"],
        json!("Call <!subteam^S0SRE> and <@U0123ANA>.\n\n&lt;\u{2060}!channel&gt; help")
    );
    assert_eq!(blocks[1]["elements"][0]["text"], json!("Seen by <!here>"));
}

#[test]
fn a_card_draws_titles_and_markdown_and_no_divider() {
    let card = teams_card_of(&[
        PostBlock::Header("Incident Summary".to_string()),
        PostBlock::Markdown("**Total:** 2".to_string()),
        PostBlock::Divider,
        PostBlock::Markdown("_Sent_".to_string()),
    ]);
    assert_eq!(
        card["body"],
        json!([
            { "type": "TextBlock", "text": "Incident Summary", "size": "Large", "weight": "Bolder" },
            { "type": "TextBlock", "text": "**Total:** 2", "wrap": true, "markdown": true },
            { "type": "TextBlock", "text": "_Sent_", "wrap": true, "markdown": true }
        ])
    );
    assert_eq!(card["version"], json!("1.5"));
    assert_eq!(card["actions"], json!([]));
}

#[test]
fn a_button_that_opens_a_page_is_a_cards_action_and_a_link_in_markdown() {
    let button = PostBlock::LinkButton {
        title: "Open Costs".to_string(),
        action_id: "open-cloud-costs".to_string(),
        url: "https://oneuptime.example.com/costs".to_string(),
    };
    let blocks = [PostBlock::Header("Costs".to_string()), button];
    let card = teams_card_of(&blocks);
    assert_eq!(card["body"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        card["actions"],
        json!([{
            "type": "Action.OpenUrl",
            "title": "Open Costs",
            "url": "https://oneuptime.example.com/costs",
            "style": "positive"
        }])
    );
    assert_eq!(
        markdown_of(&blocks),
        "#### Costs\n\n[Open Costs](https://oneuptime.example.com/costs)"
    );
}

/// Somebody presses a button under a message in Mattermost, which calls the address people reach
/// this server at: `https` where `HTTP_PROTOCOL` says exactly that, else `http` (#17390).
#[test]
fn a_press_on_a_mattermost_button_reaches_this_server() {
    let blocks = [PostBlock::Buttons(vec![PostButton {
        title: "Acknowledge".to_string(),
        action_id: "AcknowledgeIncident".to_string(),
        value: "5a000000-0000-4000-8000-000000000001".to_string(),
        url: None,
        is_primary: true,
    }])];
    for (protocol, api) in [
        (None, "http://oneuptime.example.com/api"),
        (Some(""), "http://oneuptime.example.com/api"),
        (Some("http"), "http://oneuptime.example.com/api"),
        (Some("https"), "https://oneuptime.example.com/api"),
        (Some("HTTPS"), "http://oneuptime.example.com/api"),
    ] {
        let mut env = EnvSource::from_pairs([("HOST", "oneuptime.example.com/")]);
        if let Some(protocol) = protocol {
            env.set("HTTP_PROTOCOL", protocol);
        }
        assert_eq!(app_api_url(&env), api, "{protocol:?}");
        let pressed = format!("{}/mattermost/interactive", app_api_url(&env));
        let signing = MattermostSigning {
            team_id: "abcdefghijklmnopqrstuvwxyz",
            channel_id: None,
            interactive_url: &pressed,
            token_signing_key: "signing-key",
        };
        let post = mattermost_post(&blocks, &[], None, Some(&signing));
        let button = &post["props"]["attachments"][0]["actions"][0];
        assert_eq!(button["integration"]["url"], json!(pressed), "{post}");
    }
    assert_eq!(app_api_url(&EnvSource::new()), "http://localhost/api");
}

#[test]
fn a_post_is_one_markdown_text_for_mattermost() {
    assert_eq!(
        markdown_of(&[
            PostBlock::Header("Summary".to_string()),
            PostBlock::Markdown("**Total:** 2".to_string()),
            PostBlock::Divider,
        ]),
        "#### Summary\n\n**Total:** 2\n\n---"
    );
}

#[test]
fn teams_card_with_inline_image_drops_inter_paragraph_blank_lines_before_image() {
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let card = teams_card(
        &[PostBlock::Markdown(format!(
            "Before\n\n![chart]({png})\n\nAfter"
        ))],
        &[],
        true,
    );
    assert_eq!(
        card["body"],
        json!([
            { "type": "TextBlock", "text": "Before", "wrap": true, "markdown": true },
            { "type": "Image", "url": png, "altText": "chart", "msTeams": { "allowExpand": true } },
            { "type": "TextBlock", "text": "After", "wrap": true, "markdown": true }
        ])
    );
}

#[test]
fn a_link_that_names_its_address_is_a_link_in_teams_and_matrix() {
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let markdown =
        format!("See [the runbook][1]\n\n![chart]({png})\n\n[1]: https://example.com/runbook");
    let blocks = [PostBlock::Markdown(markdown.clone())];
    let linked = "See [the runbook](https://example.com/runbook)";
    let with_pictures = teams_card(&blocks, &[], true);
    assert_eq!(with_pictures["body"][0]["text"], json!(linked));
    let text = teams_card_of(&blocks)["body"][0]["text"].clone();
    assert_eq!(text, json!(format!("{linked}\n\nchart")));
    let matrix = matrix_content(&[MatrixPiece::Markdown(&markdown)], &[], None);
    assert_eq!(
        matrix["formatted_body"],
        "<p>See <a href=\"https://example.com/runbook\">the runbook</a></p><p>chart</p>"
    );
}

#[tokio::test]
async fn mattermost_and_matrix_reject_private_metadata_dns_and_empty_ips_before_connecting(
) -> Result<(), Box<dyn std::error::Error>> {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_route = Arc::clone(&hits);
    let app = Router::new()
        .route(
            "/api/v4/posts",
            post(move || {
                let hits = Arc::clone(&hits_for_route);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, Json(json!({ "id": "p1" })))
                }
            }),
        )
        .route(
            "/redirect",
            get(|| async { Redirect::temporary("http://169.254.169.254/latest/meta-data") }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(axum::serve(listener, app).into_future());

    let strict = SsrfPolicy::default();
    let bad_ip_sets: Vec<Vec<IpAddr>> = vec![
        vec![],
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        vec![IpAddr::V6(Ipv6Addr::LOCALHOST)],
        vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
        vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))],
        // Mixed public + private resolution must also be refused.
        vec![
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        ],
    ];
    for workspace in [WorkspaceType::Mattermost, WorkspaceType::Matrix] {
        for ips in &bad_ip_sets {
            let err = call_pinned_server(
                &strict,
                &PinnedServerCall {
                    workspace_type: workspace,
                    method: Method::POST,
                    server_url: &format!("http://chat.public-example.test:{port}"),
                    path: "/api/v4/posts",
                    token: "secret-bot-token",
                    body: Some(&json!({"message": "hi"})),
                    resolved_ips: ips.clone(),
                },
            )
            .await;
            assert!(
                err.is_err(),
                "{workspace:?} with ips {ips:?} must be refused by SSRF policy"
            );
        }
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // Redirects must never be followed even when the initial host is allowlisted.
    let loopback_allowed = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("chat.pinned.test")
            .into_iter()
            .collect(),
        ..SsrfPolicy::default()
    };
    let redirect_err = call_pinned_server(
        &loopback_allowed,
        &PinnedServerCall {
            workspace_type: WorkspaceType::Mattermost,
            method: Method::GET,
            server_url: &format!("http://chat.pinned.test:{port}"),
            path: "/redirect",
            token: "secret-bot-token",
            body: None,
            resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        },
    )
    .await
    .map_err(|not_done| not_done.error);
    assert!(
        matches!(
            redirect_err,
            Err(ServerError {
                status: Some(307),
                ..
            })
        ),
        "expected non-redirected 307 error, got {redirect_err:?}"
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn mattermost_and_matrix_pin_dns_to_validated_ips_and_block_live_localhost_under_default_policy(
) -> Result<(), Box<dyn std::error::Error>> {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_route = Arc::clone(&hits);
    let app = Router::new().route(
        "/api/v4/posts",
        post(move |headers: axum::http::HeaderMap| {
            let hits = Arc::clone(&hits_for_route);
            async move {
                assert_eq!(
                    headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok()),
                    Some("Bearer pinned-token")
                );
                hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, Json(json!({ "id": "post-pinned" })))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(axum::serve(listener, app).into_future());

    // Unresolvable `.test` domain MUST dial the pinned loopback IP.
    let loopback_allowed = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("mattermost.pinned.test")
            .into_iter()
            .collect(),
        ..SsrfPolicy::default()
    };
    let answer = call_pinned_server(
        &loopback_allowed,
        &PinnedServerCall {
            workspace_type: WorkspaceType::Mattermost,
            method: Method::POST,
            server_url: &format!("http://mattermost.pinned.test:{port}"),
            path: "/api/v4/posts",
            token: "pinned-token",
            body: Some(&json!({"message": "hello"})),
            resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        },
    )
    .await
    .map_err(|e| format!("expected pinned call to succeed: {e:?}"))?;
    assert_eq!(answer["id"], "post-pinned");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Default SSRF policy on `WorkspaceBotPosts::call_server` refuses live `localhost`
    // before any TCP connection is attempted.
    let lazy_pool = PgPool::connect_lazy("postgres://postgres:postgres@127.0.0.1:1/postgres")?;
    let svc = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(lazy_pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let posts = WorkspaceBotPosts::new(lazy_pool, svc).with_ssrf_policy(SsrfPolicy::default());
    let refused = posts
        .call_server(
            WorkspaceType::Matrix,
            Method::POST,
            &format!("http://localhost:{port}"),
            "/api/v4/posts",
            "pinned-token",
            Some(&json!({"body": "blocked"})),
        )
        .await;
    assert!(refused.is_err(), "default SSRF policy must block localhost");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "blocked localhost call must never hit server"
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn an_answer_of_a_chat_server_is_read_up_to_a_limit() -> Result<(), TestError> {
    let app = Router::new()
        .route(
            "/{megabytes}",
            get(|Path(megabytes): Path<usize>| async move {
                let text = "x".repeat(megabytes * 1024 * 1024);
                Json(json!({ "id": "post-1", "message": text }))
            }),
        )
        .route(
            "/small-values",
            get(|| async { format!("[{}0]", r#"{"a":1},"#.repeat(400_000)) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let server_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    for (workspace_type, path, expected) in [
        (WorkspaceType::Mattermost, "/7", Ok("post-1")),
        (
            WorkspaceType::Mattermost,
            "/8",
            Err("Mattermost's answer was larger than 8\u{a0}MB, so it was not read."),
        ),
        (
            WorkspaceType::Matrix,
            "/8",
            Err("Matrix's answer was larger than 8\u{a0}MB, so it was not read."),
        ),
        (
            WorkspaceType::Matrix,
            "/small-values",
            Err("The values of Matrix's answer take more than 256\u{a0}MB of memory, so it was not read."),
        ),
    ] {
        let answered = call_pinned_server(
            &policy,
            &PinnedServerCall {
                workspace_type,
                method: Method::GET,
                server_url: &server_url,
                path,
                token: "bot-token",
                body: None,
                resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            },
        )
        .await;
        let read = match &answered {
            Ok(answer) => Ok(answer["id"].as_str().unwrap_or_default()),
            Err(not_done) => Err(not_done.error.message.as_str()),
        };
        assert_eq!(read, expected);
    }
    server.abort();
    Ok(())
}

/// The server moved, and a website stands at the address it had. An answer that holds nothing is
/// the server's own: a status says enough.
#[tokio::test]
async fn a_web_page_at_a_chat_servers_address_is_no_answer_of_the_server() -> Result<(), TestError>
{
    let app = Router::new()
        .route("/page", any(|| async { Html("<h1>Sign in</h1>") }))
        .route("/nothing", any(|| async { StatusCode::NO_CONTENT }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let server_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(axum::serve(listener, app).into_future());
    let policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    for (workspace_type, name) in [
        (WorkspaceType::Mattermost, "Mattermost"),
        (WorkspaceType::Matrix, "Matrix"),
    ] {
        for method in [Method::GET, Method::POST] {
            let call = |path| PinnedServerCall {
                workspace_type,
                method: method.clone(),
                server_url: &server_url,
                path,
                token: "bot-token",
                body: None,
                resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            };
            let page = call_pinned_server(&policy, &call("/page")).await;
            let refusal = page
                .err()
                .map(|not_done| (not_done.failure, not_done.error.message));
            let told = format!("OneUptime could not read what the {name} server answered. Something else may be at its address now, such as a sign-in page. Check the address in Project Settings > Workspace > {name}.");
            assert_eq!(refusal, Some((None, told)), "{method}");
            let nothing = call_pinned_server(&policy, &call("/nothing")).await;
            assert_eq!(nothing.ok(), Some(Value::Null), "{method}");
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_mattermost_message_goes_through_a_proxy_named_by_its_host_name() -> Result<(), TestError>
{
    if is_behind_a_proxy() {
        let answered = call_pinned_server(
            &SsrfPolicy::default(),
            &PinnedServerCall {
                workspace_type: WorkspaceType::Mattermost,
                method: Method::POST,
                server_url: "http://chat.example.com",
                path: "/api/v4/posts",
                token: "bot-token",
                body: Some(&json!({ "message": "Checkout is down" })),
                resolved_ips: vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
            },
        )
        .await;
        assert!(answered.is_ok(), "{answered:?}");
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "workspace_bot_posts::tests::a_mattermost_message_goes_through_a_proxy_named_by_its_host_name",
        "",
    )
    .await?;
    assert_eq!(asked, ["POST http://chat.example.com/api/v4/posts"]);
    Ok(())
}
