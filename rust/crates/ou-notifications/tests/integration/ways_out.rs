//! Every way a message leaves OneUptime, held against the table of what is sent again at once when
//! nobody took it (`ou_notifications::tries`): a server that is busy, fails, breaks off or is not
//! reached for a moment is asked again, one that refuses is not, and nothing is sent twice that
//! would do harm (#18130, #17052). Each waits here as long as it does for a page.
use crate::email_support::{accept_all, message, smtp_server};
use crate::support::{hang_up_server, refused_url, Answer, FakeServer, TestResult};
use crate::telephony_support::{loopback_dispatcher, ready_for_message};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::custom_channel::{send_custom_channel, CustomChannelConfig};
use ou_notifications::email::SmtpTimeouts;
use ou_notifications::messaging_push::WEBHOOK_RETRY_DELAYS;
use ou_notifications::smpp_snpp::{send_snpp_page, SnppSendRequest};
use ou_notifications::tries::{Failure, WayOut};
use ou_notifications::voice_sms::{CallAndSmsGatewayClient, CallAndSmsGatewayEvent};
use ou_notifications::workspace_bot_posts::CheckedMattermostServer;
use ou_notifications::{
    build_slack_blocks, send_signed_webhook, ExpoPlatform, ExpoPushClient, ExpoPushTarget,
    HttpMailApi, MailTransport, MicrosoftTeamsClient, MicrosoftTeamsCloud, PostmarkTransport,
    PushDeliveryLevel, SlackBlockInput, SlackClient, SmtpAuth, SmtpRetries, SmtpTlsMode,
    SmtpTransport, TelegramClient,
};
use parking_lot::Mutex;
use reqwest::Method;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use url::Url;

/// What comes of a message: why it was not sent.
type Sent = Result<(), String>;

const TEXT: &str = "API is down";

fn why(error: impl Display) -> String {
    error.to_string()
}

fn here() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

/// An answer that every service takes for its own when it took a message.
fn taken() -> Answer {
    Answer::json(
        200,
        &json!({
            "ok": true,
            "id": "a-post",
            "result": { "message_id": 7 },
            "data": [{ "status": "ok", "id": "a-ticket" }],
            "MessageID": "an-email",
        }),
    )
}

async fn ask_mattermost(base: &str, method: Method, path: &str) -> Sent {
    let server = CheckedMattermostServer {
        url: base.to_owned(),
        token: "bot-token".to_owned(),
        addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    };
    let body = json!({ "message": TEXT });
    let answered = server.call(&here(), method, path, Some(&body)).await;
    answered.map(drop).map_err(|not_sent| not_sent.why)
}

async fn push(base: &str) -> Sent {
    let page = ExpoPushTarget {
        to: "ExponentPushToken[abc]".to_owned(),
        title: "Incident #7".to_owned(),
        body: TEXT.to_owned(),
        url: None,
        level: PushDeliveryLevel::Critical,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: BTreeMap::new(),
    };
    let client = ExpoPushClient::new(base, base, Some("own-token".to_owned()));
    let tickets = client.send_batch(&[page]).await.map_err(why)?;
    match tickets.first() {
        Some(ticket) if ticket.status == "ok" => Ok(()),
        ticket => Err(format!("{ticket:?}")),
    }
}

/// An SMS or a call through a provider that a project names itself.
async fn through_a_provider(base: &str, is_call: bool) -> Sent {
    let settings = json!({ "url": base, "fromNumber": "+15550001111" });
    let provider = ready_for_message("HTTP Template", settings, &json!({}), is_call)?;
    let sent = loopback_dispatcher()
        .dispatch(&provider, "+15552223333", TEXT, is_call)
        .await;
    sent.map(drop).map_err(why)
}

async fn to_a_custom_channel(base: &str) -> Sent {
    let channel = CustomChannelConfig {
        id: None,
        name: "Pager".to_owned(),
        transport: "http".to_owned(),
        webhook_url: Some(base.to_owned()),
        secret: None,
        delivery_health: None,
        mqtt: None,
    };
    let page = json!({ "text": TEXT });
    let outcome = send_custom_channel(&here(), &channel, "page", &page, None).await;
    if outcome.delivered {
        Ok(())
    } else {
        Err(format!("{outcome:?}"))
    }
}

async fn through_the_gateway(base: &str) -> Sent {
    let gateway = CallAndSmsGatewayClient::new(base, "a-secret");
    let page = json!({ "message": TEXT });
    let outcome = gateway.send(CallAndSmsGatewayEvent::Sms, &page).await;
    if outcome.delivered {
        Ok(())
    } else {
        Err(outcome.message)
    }
}

async fn to_a_webhook(base: &str) -> Sent {
    let addresses = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let page = json!({ "text": TEXT });
    let delays = WEBHOOK_RETRY_DELAYS;
    let sent = send_signed_webhook(&here(), base, addresses, None, None, &page, delays).await;
    match sent.map_err(why)? {
        delivery if delivery.delivered => Ok(()),
        delivery => Err(format!("{delivery:?}")),
    }
}

async fn by_smtp(base: &str) -> Sent {
    let address = Url::parse(base).map_err(why)?;
    let transport = SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port: address.port().unwrap_or_default(),
        pinned_addresses: Vec::new(),
        tls_mode: SmtpTlsMode::None,
        auth: SmtpAuth::None,
        ehlo_domain: "oneuptime.example.com".to_owned(),
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries::default(),
    };
    let sent = transport.send_mail(&message("<p>API is down</p>")).await;
    sent.map(drop).map_err(why)
}

async fn to_a_pager(base: &str) -> Sent {
    let address = Url::parse(base).map_err(why)?;
    let page = SnppSendRequest {
        host: "127.0.0.1".to_owned(),
        port: address.port().unwrap_or_default(),
        use_tls: false,
        login_id: None,
        password: None,
        pager_id: "5551234".to_owned(),
        message: TEXT.to_owned(),
        use_multi_line_data: false,
        timeout: Duration::from_secs(10),
        custom_ca_pem: None,
        reject_unauthorized: true,
    };
    let sent = send_snpp_page(&here(), &page).await;
    sent.map(drop).map_err(why)
}

/// Sends a message this way to the server at `base`, or asks it what a message needs first.
async fn send(way: WayOut, base: &str) -> Sent {
    match way {
        WayOut::ChatRequest => {
            let answered = SlackClient::new(base, false).auth_test("xoxb-1").await;
            answered.map(drop).map_err(why)
        }
        WayOut::ChatPost => {
            let slack = SlackClient::new(base, false);
            slack
                .send_incoming_webhook(base, TEXT, None)
                .await
                .map_err(why)
        }
        WayOut::OwnChatRequest => ask_mattermost(base, Method::GET, "/api/v4/users/me").await,
        WayOut::OwnChatPost => ask_mattermost(base, Method::POST, "/api/v4/posts").await,
        WayOut::Message => {
            let telegram = TelegramClient::new(base);
            let sent = telegram.send_message("123:token", "42", TEXT, None).await;
            sent.map(drop).map_err(why)
        }
        WayOut::Push => push(base).await,
        WayOut::Sms => through_a_provider(base, false).await,
        WayOut::Call => through_a_provider(base, true).await,
        WayOut::OwnService => to_a_custom_channel(base).await,
        WayOut::Webhook => to_a_webhook(base).await,
        WayOut::MailApi => {
            let postmark = PostmarkTransport {
                server_token: "pm-token".to_owned(),
                base_url: base.to_owned(),
                api: HttpMailApi::new(Duration::from_secs(30)),
            };
            let sent = postmark.send_mail(&message("<p>API is down</p>")).await;
            sent.map(drop).map_err(why)
        }
        WayOut::Smtp => by_smtp(base).await,
        WayOut::Pager => to_a_pager(base).await,
    }
}

/// Runs `check` for each row of the table whose server speaks HTTP, all at once.
async fn on_every_way<F>(check: impl Fn(WayOut) -> F) -> TestResult
where
    F: Future<Output = Result<(), String>> + Send + 'static,
{
    let mut checks = JoinSet::new();
    for way in WayOut::ALL {
        if !matches!(way, WayOut::Smtp | WayOut::Pager) {
            checks.spawn(check(way));
        }
    }
    while let Some(checked) = checks.join_next().await {
        checked??;
    }
    Ok(())
}

/// Whether a request that goes out this `way` is sent again after `failure`.
fn is_sent_again(way: WayOut, failure: Failure) -> bool {
    failure <= way.tries().again_after
}

#[tokio::test]
async fn what_nobody_took_goes_out_once_more_and_no_more_than_once() -> TestResult {
    on_every_way(|way| async move {
        let mut asked = Vec::new();
        for status in [429, 500, 502, 503, 504] {
            let failure = Failure::of_status(status).ok_or("no failure")?;
            let server = FakeServer::start(vec![Answer::new(status, "not now"), taken()]);
            let server = server.await.map_err(why)?;
            asked.push(async move {
                let sent = send(way, &server.base).await;
                let is_sent = is_sent_again(way, failure);
                assert_eq!(sent.is_ok(), is_sent, "{way:?} after {status}: {sent:?}");
                let requests = server.requests();
                let times = if is_sent { 2 } else { 1 };
                assert_eq!(requests.len(), times, "{way:?} after {status}");
                assert!(
                    requests.iter().all(|it| it.body == requests[0].body),
                    "{way:?} after {status}"
                );
            });
        }
        futures::future::join_all(asked).await;
        Ok(())
    })
    .await
}

/// It may have been taken, and only its answer was lost.
#[tokio::test]
async fn what_may_have_been_taken_is_sent_again_only_where_that_does_no_harm() -> TestResult {
    on_every_way(|way| async move {
        let (base, connections) = hang_up_server().await.map_err(why)?;
        let sent = if way == WayOut::OwnService {
            through_the_gateway(&base).await
        } else {
            send(way, &base).await
        };
        assert!(sent.is_err(), "{way:?}");
        let times = if is_sent_again(way, Failure::Unanswered) {
            way.tries().most
        } else {
            1
        };
        assert_eq!(
            connections.load(Ordering::SeqCst),
            usize::try_from(times).map_err(why)?,
            "{way:?}"
        );
        Ok(())
    })
    .await
}

/// Whoever reads why a message to a chat failed looks whether it is there, before they send it
/// again.
#[tokio::test]
async fn a_message_to_a_chat_that_may_be_there_says_so() -> TestResult {
    let (hangs_up, _) = hang_up_server().await?;
    let refuses = refused_url().await?;
    let text = [SlackBlockInput::Markdown(TEXT.to_owned())];
    let built = build_slack_blocks(&text, &HashMap::new(), false);
    let channel = "19:ops@thread.tacv2";
    let may_be_there = "the connection broke off. The message may have been sent all the same.";
    for (base, ending) in [
        (hangs_up, may_be_there),
        (refuses.to_string(), "the connection was refused."),
    ] {
        let mut slack = SlackClient::new(&base, false);
        slack.retry_max_attempts = 0;
        let sent = slack.chat_post_message("xoxb-1", "C1", TEXT, &built, None);
        let sent = sent.await.map(drop).map_err(why);
        let reason = format!("Slack could not be reached: {ending}");
        assert_eq!(sent, Err(reason));

        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.retry_max_attempts = 0;
        let sent = teams.send_proactive_card(Some(&base), channel, "a-token", "", TEXT, &[]);
        let sent = sent.await.map(drop).map_err(why);
        let reason = format!("Microsoft Teams could not be reached: {ending}");
        assert_eq!(sent, Err(reason));
    }
    Ok(())
}

#[tokio::test]
async fn what_is_not_reached_for_a_moment_is_reached() -> TestResult {
    on_every_way(|way| async move {
        let refused = refused_url().await.map_err(why)?;
        let base = refused.to_string();
        let starts = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            refused.start_server(vec![taken()])
        });
        assert_eq!(send(way, &base).await, Ok(()), "{way:?}");
        let server = starts.await.map_err(why)?.map_err(why)?;
        assert_eq!(server.hits(), 1, "{way:?}");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn what_is_refused_for_good_is_asked_once() -> TestResult {
    on_every_way(|way| async move {
        for status in [400, 401, 403, 404] {
            let server = FakeServer::start(vec![Answer::new(status, "no"), taken()]);
            let server = server.await.map_err(why)?;
            let sent = send(way, &server.base).await;
            assert!(sent.is_err(), "{way:?} after {status}");
            assert_eq!(server.hits(), 1, "{way:?} after {status}");
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_service_is_left_alone_for_as_long_as_it_asks() -> TestResult {
    on_every_way(|way| async move {
        // More than any of them waits of itself before the second time.
        let busy = Answer::new(503, "not now").with_header("retry-after", "3");
        let server = FakeServer::start(vec![busy, taken()]);
        let server = server.await.map_err(why)?;
        let began = Instant::now();
        assert_eq!(send(way, &server.base).await, Ok(()), "{way:?}");
        assert!(began.elapsed() >= Duration::from_secs(3), "{way:?}");
        assert_eq!(server.hits(), 2, "{way:?}");
        Ok(())
    })
    .await
}

#[test]
fn nobody_is_waited_for_longer_than_the_table_says() {
    let an_hour = Some(Duration::from_secs(60 * 60));
    for way in WayOut::ALL {
        let tries = way.tries();
        let began = Instant::now();
        let wait = tries.next_wait(Failure::NotTaken, an_hour, 1, began);
        assert_eq!(wait, Some(tries.longest_wait), "{way:?}");
        // A minute at most, and never a try more than it may have.
        assert!(tries.longest_wait <= Duration::from_secs(60), "{way:?}");
        let last = tries.next_wait(Failure::NotTaken, None, tries.most, began);
        assert_eq!(last, None, "{way:?}");
    }
}

/// Whoever reads their mail twice sees one email: a mail program knows it by its ID.
#[tokio::test]
async fn an_email_that_may_have_arrived_goes_out_again_under_its_id() -> TestResult {
    let takes_and_hangs_up = |line: &str| if line == "." { "" } else { accept_all(line) };
    let (port, lines) = smtp_server("220 mock ESMTP\r\n", takes_and_hangs_up).await?;
    let sent = send(WayOut::Smtp, &format!("http://127.0.0.1:{port}")).await;
    assert!(sent.is_err());
    let lines = lines.lock();
    let mut ids: Vec<&String> = lines
        .iter()
        .filter(|line| line.to_lowercase().starts_with("message-id:"))
        .collect();
    assert_eq!(ids.len(), usize::try_from(WayOut::Smtp.tries().most)?);
    ids.dedup();
    assert_eq!(ids.len(), 1);
    Ok(())
}

/// A paging gateway that takes every page, or hangs up when it is asked to send one: the pages it
/// was asked to send.
async fn paging_gateway(listener: TcpListener, hangs_up: bool, asked: Arc<Mutex<usize>>) {
    while let Ok((stream, _)) = listener.accept().await {
        let (from, mut to) = stream.into_split();
        let mut lines = BufReader::new(from).lines();
        let _ = to.write_all(b"220 ready\r\n").await;
        while let Ok(Some(line)) = lines.next_line().await {
            if line == "SEND" {
                *asked.lock() += 1;
                if hangs_up {
                    break;
                }
            }
            let _ = to.write_all(b"250 ok\r\n").await;
        }
    }
}

#[tokio::test]
async fn a_pager_is_paged_once_when_its_gateway_is_away_for_a_moment() -> TestResult {
    let asked = Arc::new(Mutex::new(0));
    let refused = refused_url().await?;
    let base = refused.to_string();
    let starts = tokio::spawn({
        let asked = Arc::clone(&asked);
        async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if let Ok(listener) = refused.listen() {
                paging_gateway(listener, false, asked).await;
            }
        }
    });
    assert_eq!(send(WayOut::Pager, &base).await, Ok(()));
    assert_eq!(*asked.lock(), 1);
    starts.abort();

    // It may have paged somebody before it hung up.
    let asked = Arc::new(Mutex::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let gateway = tokio::spawn(paging_gateway(listener, true, Arc::clone(&asked)));
    assert!(send(WayOut::Pager, &base).await.is_err());
    assert_eq!(*asked.lock(), 1);
    gateway.abort();
    Ok(())
}

/// #17052: Slack and Microsoft are given longer than a second and a half.
#[tokio::test]
async fn a_message_to_slack_or_teams_arrives_when_they_fail_for_five_seconds() -> TestResult {
    let away = || async {
        let trouble = Answer::new(503, "not now");
        FakeServer::away_for(Duration::from_secs(5), trouble, taken())
            .await
            .map_err(why)
    };
    let to_slack = async {
        let server = away().await?;
        let slack = SlackClient::new(server.base.clone(), false);
        let text = [SlackBlockInput::Markdown(TEXT.to_owned())];
        let blocks = build_slack_blocks(&text, &HashMap::new(), false);
        let sent = slack.chat_post_message("xoxb-1", "C1", TEXT, &blocks, None);
        sent.await.map_err(why)?;
        Ok::<_, String>(("a message in Slack", server))
    };
    let to_slacks_webhook = async {
        let server = away().await?;
        let slack = SlackClient::new(server.base.clone(), false);
        let sent = slack.send_incoming_webhook(&server.base, TEXT, None);
        sent.await.map_err(why)?;
        Ok(("Slack's webhook", server))
    };
    let to_teams = async {
        let server = away().await?;
        let teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        let sent = teams.send_text(&server.base, "19:ops", "bot-token", TEXT);
        sent.await.map_err(why)?;
        Ok(("a message in Teams", server))
    };
    let to_teams_webhook = async {
        let server = away().await?;
        let teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        let sent = teams.send_incoming_webhook(&server.base, "Incident", TEXT);
        sent.await.map_err(why)?;
        Ok(("Teams' webhook", server))
    };
    let (one, two, three, four) =
        tokio::try_join!(to_slack, to_slacks_webhook, to_teams, to_teams_webhook)?;
    for (name, server) in [one, two, three, four] {
        let requests = server.requests();
        let arrived = requests.iter().filter(|it| it.answered.is_success());
        assert_eq!(arrived.count(), 1, "{name}");
        assert!(requests.len() <= 4, "{name}: {}", requests.len());
    }
    Ok(())
}
