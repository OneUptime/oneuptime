//! Checks of the server's own email credentials, which send nothing (#12949; Node's
//! `ServerCredentialsChecks`): each mail service is asked one read-only question, the way its
//! sends reach it - SendGrid its key's scopes, Postmark its server, Resend its domains, Mailgun
//! the sending domain, Amazon SES the account, Microsoft Graph a token, and a mail server EHLO
//! and AUTH - and what it answers says taken, refused in its words, or could not tell.

use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_cache::LocalCacheBackend;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::credentials_checks::{CredentialsCheckOutcome, CredentialsCheckResult};
use ou_notifications::email::{
    GraphOAuth, HttpMailApi, MailTransport, MailgunRegion, MailgunTransport,
    MicrosoftGraphTransport, PostmarkTransport, ResendTransport, SendGridTransport, SmtpAuth,
    SmtpOAuthConfig, SmtpOAuthGrant, SmtpOAuthService, SmtpRetries, SmtpTimeouts, SmtpTlsMode,
    SmtpTransport,
};
use ou_notifications::email_providers::AmazonSesTransport;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a stand-in was asked: the path, and its headers.
type Kept = Arc<Mutex<Vec<(String, HeaderMap)>>>;

/// A mail service that answers every request with `status`, `headers` and `body`.
async fn service(
    status: u16,
    headers: &[(&'static str, &'static str)],
    body: &str,
) -> Result<(String, Kept), Box<dyn std::error::Error>> {
    let asked: Kept = Arc::default();
    let kept = Arc::clone(&asked);
    let body = body.to_owned();
    let headers: Vec<(&'static str, &'static str)> = headers.to_vec();
    let app = Router::new().fallback(move |request: Request| {
        let kept = Arc::clone(&kept);
        let body = body.clone();
        let headers = headers.clone();
        async move {
            kept.lock()
                .push((request.uri().path().to_owned(), request.headers().clone()));
            let mut answer = HeaderMap::new();
            for (name, value) in headers {
                if let Ok(value) = value.parse() {
                    answer.insert(name, value);
                }
            }
            (
                StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
                answer,
                body,
            )
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), asked))
}

fn header(asked: &Kept, name: &str) -> Option<String> {
    asked
        .lock()
        .first()
        .and_then(|(_, headers)| headers.get(name))
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn path(asked: &Kept) -> Option<String> {
    asked.lock().first().map(|(path, _)| path.clone())
}

fn refused(reason: &str) -> CredentialsCheckOutcome {
    CredentialsCheckOutcome::refused(reason)
}

fn unchecked(reason: &str) -> CredentialsCheckOutcome {
    CredentialsCheckOutcome::unchecked(reason)
}

#[tokio::test]
async fn sendgrid_is_asked_for_the_keys_own_scopes() -> TestResult {
    let sendgrid = |url: String| SendGridTransport {
        api_key: " SG.sendgrid-secret ".to_owned(),
        base_url: url,
        is_project_config: false,
        api: HttpMailApi::default(),
    };
    let (url, asked) = service(200, &[], r#"{"scopes":["mail.send"]}"#).await?;
    assert_eq!(
        sendgrid(url).check_credentials().await,
        Some(CredentialsCheckOutcome::accepted())
    );
    assert_eq!(path(&asked).as_deref(), Some("/v3/scopes"));
    assert_eq!(
        header(&asked, "authorization").as_deref(),
        Some("Bearer SG.sendgrid-secret")
    );
    for (status, body, expected) in [
        (
            401,
            r#"{"errors":[{"field":null,"message":"The provided authorization grant is invalid, expired, or revoked"}]}"#,
            refused("SendGrid did not accept the API key (HTTP 401): The provided authorization grant is invalid, expired, or revoked"),
        ),
        (401, "", refused("SendGrid did not accept the API key (HTTP 401).")),
        (
            403,
            r#"{"errors":[{"message":"access forbidden"}]}"#,
            unchecked("SendGrid answered the check with HTTP 403: access forbidden"),
        ),
    ] {
        let (url, _) = service(status, &[], body).await?;
        assert_eq!(sendgrid(url).check_credentials().await, Some(expected));
    }
    Ok(())
}

#[tokio::test]
async fn postmark_is_asked_for_the_server_its_token_belongs_to() -> TestResult {
    let postmark = |url: String| PostmarkTransport {
        server_token: "postmark-secret".to_owned(),
        base_url: url,
        api: HttpMailApi::default(),
    };
    let (url, asked) = service(200, &[], r#"{"ID":1,"Name":"Acme"}"#).await?;
    assert_eq!(
        postmark(url).check_credentials().await,
        Some(CredentialsCheckOutcome::accepted())
    );
    assert_eq!(path(&asked).as_deref(), Some("/server"));
    assert_eq!(
        header(&asked, "x-postmark-server-token").as_deref(),
        Some("postmark-secret")
    );
    for (status, body, expected) in [
        (
            401,
            r#"{"ErrorCode":10,"Message":"Bad or missing Server API token."}"#,
            refused("Postmark did not accept the Server API Token: HTTP 401, Postmark error 10: Bad or missing Server API token."),
        ),
        (
            422,
            r#"{"ErrorCode":10,"Message":"Bad or missing Server API token."}"#,
            refused("Postmark did not accept the Server API Token: HTTP 422, Postmark error 10: Bad or missing Server API token."),
        ),
        (
            500,
            "",
            unchecked("Postmark answered the check with HTTP 500."),
        ),
    ] {
        let (url, _) = service(status, &[], body).await?;
        assert_eq!(postmark(url).check_credentials().await, Some(expected));
    }
    Ok(())
}

#[tokio::test]
async fn resend_is_asked_for_the_accounts_domains() -> TestResult {
    let resend = |url: String| ResendTransport {
        api_key: "re_resend-secret".to_owned(),
        base_url: url,
        api: HttpMailApi::default(),
    };
    let (url, asked) = service(200, &[], r#"{"data":[]}"#).await?;
    assert_eq!(
        resend(url).check_credentials().await,
        Some(CredentialsCheckOutcome::accepted())
    );
    assert_eq!(path(&asked).as_deref(), Some("/domains"));
    assert_eq!(
        header(&asked, "authorization").as_deref(),
        Some("Bearer re_resend-secret")
    );
    assert!(header(&asked, "user-agent").is_some());
    for (status, body, expected) in [
        (
            400,
            r#"{"name":"validation_error","message":"API key is invalid"}"#,
            refused("Resend did not accept the API key (HTTP 400 validation_error): API key is invalid"),
        ),
        (
            401,
            r#"{"name":"restricted_api_key","message":"This API key is restricted to only send emails"}"#,
            unchecked("This Resend API key may only send email, so OneUptime cannot check it without sending (HTTP 401 restricted_api_key)."),
        ),
        (
            503,
            "busy",
            unchecked("Resend answered the check with HTTP 503: busy"),
        ),
    ] {
        let (url, _) = service(status, &[], body).await?;
        assert_eq!(resend(url).check_credentials().await, Some(expected));
    }
    Ok(())
}

#[tokio::test]
async fn mailgun_is_asked_for_the_sending_domain() -> TestResult {
    let mailgun = |url: String| MailgunTransport {
        domain: " MG.Acme.test ".to_owned(),
        api_key: "mailgun-secret".to_owned(),
        region: MailgunRegion::default(),
        base_url: url,
        api: HttpMailApi::default(),
    };
    let (url, asked) = service(200, &[], r#"{"domain":{"state":"active"}}"#).await?;
    assert_eq!(
        mailgun(url).check_credentials().await,
        Some(CredentialsCheckOutcome::accepted())
    );
    assert_eq!(path(&asked).as_deref(), Some("/v3/domains/mg.acme.test"));
    assert_eq!(
        header(&asked, "authorization"),
        Some(format!("Basic {}", STANDARD.encode("api:mailgun-secret")))
    );
    for (status, body, expected) in [
        (
            200,
            r#"{"domain":{"state":"disabled"}}"#,
            refused("Mailgun says the domain mg.acme.test is disabled."),
        ),
        (
            404,
            r#"{"message":"Domain not found"}"#,
            refused("Mailgun does not know the domain mg.acme.test in this account (HTTP 404): Domain not found"),
        ),
        (
            401,
            "Forbidden",
            unchecked("Mailgun did not let this API key read the domain mg.acme.test (HTTP 401): a sending key may only send, so OneUptime cannot check it without sending."),
        ),
    ] {
        let (url, _) = service(status, &[], body).await?;
        assert_eq!(mailgun(url).check_credentials().await, Some(expected));
    }
    Ok(())
}

#[tokio::test]
async fn amazon_ses_is_asked_for_the_account_with_a_signed_request() -> TestResult {
    let ses = |url: String| AmazonSesTransport {
        region: "us-east-1".to_owned(),
        access_key_id: "AKIAEXAMPLE".to_owned(),
        secret_access_key: "ses-secret-access-key".to_owned(),
        session_token: None,
        base_url: Some(url),
        api: HttpMailApi::default(),
    };
    let (url, asked) = service(200, &[], r#"{"SendingEnabled":true}"#).await?;
    assert_eq!(
        ses(url).check_credentials().await,
        Some(CredentialsCheckOutcome::accepted())
    );
    assert_eq!(path(&asked).as_deref(), Some("/v2/email/account"));
    let authorization = header(&asked, "authorization").unwrap_or_default();
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/"),
        "{authorization}"
    );
    assert!(authorization.contains("/us-east-1/ses/aws4_request"));
    for (status, headers, body, expected) in [
        (
            200,
            &[][..],
            r#"{"SendingEnabled":false,"EnforcementStatus":"SHUTDOWN"}"#,
            refused("Amazon SES has paused sending for this account in us-east-1 (enforcement status SHUTDOWN)."),
        ),
        (
            403,
            &[("x-amzn-errortype", "UnrecognizedClientException")][..],
            r#"{"message":"The security token included in the request is invalid."}"#,
            refused("Amazon SES did not accept the credentials (HTTP 403 UnrecognizedClientException): The security token included in the request is invalid."),
        ),
        (
            403,
            &[("x-amzn-errortype", "SignatureDoesNotMatch")][..],
            r#"{"message":"Signature expired: 20261217T000000Z is now earlier than 20261217T001000Z"}"#,
            unchecked("Amazon SES answered the check with HTTP 403 SignatureDoesNotMatch: Signature expired: 20261217T000000Z is now earlier than 20261217T001000Z"),
        ),
        (
            403,
            &[("x-amzn-errortype", "AccessDeniedException")][..],
            r#"{"message":"not authorized to perform: ses:GetAccount"}"#,
            unchecked("This IAM identity may not read the Amazon SES account (HTTP 403 AccessDeniedException), so OneUptime cannot check it without sending."),
        ),
    ] {
        let (url, _) = service(status, headers, body).await?;
        assert_eq!(ses(url).check_credentials().await, Some(expected));
    }
    Ok(())
}

#[tokio::test]
async fn microsoft_graph_is_asked_for_a_token_as_its_emails_are_sent_with() -> TestResult {
    let graph = |token_url: String, secret: &str| MicrosoftGraphTransport {
        access_token: String::new(),
        oauth: Some(GraphOAuth {
            service: SmtpOAuthService::new(Arc::new(LocalCacheBackend::new(10))).with_ssrf_policy(
                SsrfPolicy {
                    allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
                    ..SsrfPolicy::default()
                },
            ),
            config: SmtpOAuthConfig {
                token_url,
                client_id: "client-id".to_owned(),
                scope: "https://graph.microsoft.com/.default".to_owned(),
                grant: SmtpOAuthGrant::ClientCredentials {
                    client_secret: secret.to_owned(),
                },
            },
        }),
        base_url: "http://127.0.0.1:9".to_owned(),
        api: HttpMailApi::default(),
    };
    let (url, _) = service(
        200,
        &[],
        r#"{"access_token":"a-token","token_type":"Bearer","expires_in":3600}"#,
    )
    .await?;
    assert_eq!(
        graph(format!("{url}/token"), "graph-secret")
            .check_credentials()
            .await,
        Some(CredentialsCheckOutcome::accepted())
    );

    let (url, _) = service(
        401,
        &[],
        r#"{"error":"invalid_client","error_description":"Invalid client secret is provided."}"#,
    )
    .await?;
    let outcome = graph(format!("{url}/token"), "graph-secret")
        .check_credentials()
        .await
        .ok_or("an outcome")?;
    assert_eq!(outcome.result, CredentialsCheckResult::Refused);
    let reason = outcome.reason.unwrap_or_default();
    assert!(
        reason.starts_with("The OAuth provider did not accept the credentials: "),
        "{reason}"
    );
    assert!(!reason.contains("graph-secret"), "{reason}");

    // Settings not all set could not be checked.
    assert_eq!(
        graph(format!("{url}/token"), " ").check_credentials().await,
        Some(unchecked(
            "The Microsoft Graph settings are not all set, so they could not be checked."
        ))
    );
    Ok(())
}

/// A mail server that greets, says it takes AUTH, answers AUTH with `auth_reply`, and keeps
/// every command it was sent.
async fn mail_server(
    auth_reply: &'static str,
) -> Result<(u16, Arc<Mutex<Vec<String>>>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = Arc::clone(&said);
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let _ = write.write_all(b"220 mail.acme.test ESMTP\r\n").await;
        while let Ok(Some(line)) = lines.next_line().await {
            let command = line
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_uppercase();
            kept.lock().push(command.clone());
            let reply: &[u8] = match command.as_str() {
                "EHLO" => b"250-mail.acme.test\r\n250 AUTH PLAIN\r\n",
                "AUTH" => auth_reply.as_bytes(),
                "QUIT" => b"221 Bye\r\n",
                _ => b"502 Not here\r\n",
            };
            let _ = write.write_all(reply).await;
            if command == "QUIT" {
                break;
            }
        }
    });
    Ok((port, said))
}

fn smtp(port: u16) -> SmtpTransport {
    SmtpTransport {
        host: "127.0.0.1".to_owned(),
        port,
        pinned_addresses: Vec::new(),
        tls_mode: SmtpTlsMode::None,
        auth: SmtpAuth::Plain {
            username: "alerts@acme.test".to_owned(),
            password: "smtp-secret".to_owned(),
        },
        ehlo_domain: "[127.0.0.1]".to_owned(),
        oauth_service: None,
        timeouts: SmtpTimeouts::default(),
        retries: SmtpRetries {
            attempts: 1,
            base_delay: Duration::ZERO,
        },
    }
}

#[tokio::test]
async fn a_mail_server_is_asked_to_sign_in_and_sent_nothing() -> TestResult {
    let (port, said) = mail_server("235 2.7.0 Accepted\r\n").await?;
    assert_eq!(
        smtp(port).check_credentials().await,
        Some(CredentialsCheckOutcome::accepted())
    );
    // EHLO and AUTH, then QUIT: never MAIL FROM or DATA.
    assert_eq!(said.lock().clone(), ["EHLO", "AUTH", "QUIT"]);

    let (port, _) = mail_server("535 5.7.8 Authentication credentials invalid\r\n").await?;
    let outcome = smtp(port).check_credentials().await.ok_or("an outcome")?;
    assert_eq!(outcome.result, CredentialsCheckResult::Refused);
    let reason = outcome.reason.unwrap_or_default();
    assert!(
        reason.starts_with("The mail server did not accept the credentials: "),
        "{reason}"
    );
    assert!(reason.contains("535"), "{reason}");

    // Not reached: could not tell, and says where to look.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let outcome = smtp(closed).check_credentials().await.ok_or("an outcome")?;
    assert_eq!(outcome.result, CredentialsCheckResult::Unchecked);
    let reason = outcome.reason.unwrap_or_default();
    assert!(
        reason.starts_with("The mail server could not be checked: "),
        "{reason}"
    );
    assert!(
        reason.ends_with(
            "Run the Network check on Admin Health to see whether this server can reach it."
        ),
        "{reason}"
    );
    Ok(())
}
