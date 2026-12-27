//! The mail services an email goes through, built from its mail server as Node's
//! `MailService` and its providers build them: each transport type's own service, the
//! SMTP session's TLS, sign-in and timeouts, its host checked and pinned for a
//! project's server, and the settings each refuses in Node's words.

use async_trait::async_trait;
use axum::routing::post;
use axum::{Json, Router};
use ou_cache::LocalCacheBackend;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::aws_credentials::{
    AwsChainOptions, AwsDefaultCredentialChain, AwsEnvironment, AWS_EC2_METADATA_DISABLED_ENV,
    NO_AWS_CREDENTIALS_MESSAGE,
};
use ou_notifications::aws_sts::AMAZON_SES_ROLE_NO_SERVER_IDENTITY;
use ou_notifications::email::{SmtpAuth, SmtpTlsMode};
use ou_notifications::email_service::{
    EmailSendError, MailTransports, ProviderMailTransports, AMAZON_SES_IAM_ROLE_REGION_MESSAGE,
    AMAZON_SES_PROJECT_IAM_ROLE_MESSAGE, AMAZON_SES_ROLE_CONFIG_INCOMPLETE_MESSAGE,
    PROJECT_SENDGRID_KEY_REQUIRED_MESSAGE, SMTP_HOST_AND_PORT_REQUIRED_MESSAGE,
    SMTP_OAUTH_INCOMPLETE_MESSAGE, SMTP_OAUTH_USERNAME_REQUIRED_MESSAGE,
};
use ou_notifications::email_settings::{
    EmailServer, MailTransportType, SendGridConfig, AMAZON_SES_SERVER_IAM_ROLE, OAUTH_JWT_BEARER,
    SMTP_AUTH_NONE, SMTP_AUTH_OAUTH,
};
use ou_notifications::smtp_egress::{EgressPolicy, HostResolver};
use ou_wire::ExceptionCode;
use serde_json::json;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

use crate::email_support::message;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SMTP_CONFIG: &str = "22222222-2222-4222-8222-222222222222";

/// A secret built at run time, so that no scanner reads it as a real one.
fn made_up_secret(name: &str) -> String {
    format!("{name}-{}", "made-up-for-a-test")
}

/// Host names resolved as a test needs them.
#[derive(Debug)]
struct Resolver;

#[async_trait]
impl HostResolver for Resolver {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(vec!["192.168.1.10".parse().map_err(|_| "unparsed")?])
    }
}

fn transports(block_private: bool) -> ProviderMailTransports {
    let mut transports = ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(100)),
        EgressPolicy::new(block_private),
    );
    transports.resolver = Arc::new(Resolver);
    transports
}

fn server(transport_type: MailTransportType) -> EmailServer {
    EmailServer {
        transport_type,
        from_email: "alerts@acme.test".to_string(),
        from_name: "Acme".to_string(),
        api_key: Some(made_up_secret("api")),
        ..EmailServer::default()
    }
}

fn smtp(host: &str, port: u16, secure: Option<bool>) -> EmailServer {
    EmailServer {
        host: Some(host.to_string()),
        port: Some(port),
        secure,
        username: Some("mailer".to_string()),
        password: Some(made_up_secret("password")),
        ..server(MailTransportType::Smtp)
    }
}

fn refusal<T>(result: Result<T, EmailSendError>) -> Result<String, String> {
    match result {
        Ok(_) => Err("not refused".to_string()),
        Err(error) => Ok(error.to_string()),
    }
}

/// A token server that answers every grant with one token.
async fn token_server() -> Result<String, std::io::Error> {
    let app = Router::new().route(
        "/token",
        post(|| async { Json(json!({ "access_token": "oauth-token-1", "expires_in": 3600 })) }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });
    Ok(format!("http://{address}/token"))
}

#[tokio::test]
async fn each_transport_type_goes_through_its_own_service() -> TestResult {
    let all = transports(true);
    let mut ses = server(MailTransportType::AmazonSes);
    ses.aws_region = Some(" US-East-1 ".to_string());
    ses.aws_access_key_id = Some("access-key".to_string());
    ses.aws_secret_access_key = Some(made_up_secret("aws"));
    let mut graph = server(MailTransportType::MicrosoftGraph);
    graph.username = Some("mailer@acme.test".to_string());
    let cases = [
        (smtp("smtp.acme.test", 587, Some(true)), "SMTP"),
        (graph, "Microsoft Graph"),
        (server(MailTransportType::MicrosoftGraph), "Microsoft Graph"),
        (ses, "Amazon SES"),
        (server(MailTransportType::Mailgun), "Mailgun"),
        (server(MailTransportType::Postmark), "Postmark"),
        (server(MailTransportType::Resend), "Resend"),
        (server(MailTransportType::SendGrid), "SendGrid"),
    ];
    for (mail_server, name) in cases {
        for timeout in [None, Some(Duration::from_secs(5))] {
            let transport = all.transport(&mail_server, timeout).await?;
            assert_eq!(transport.provider_name(), name);
        }
    }
    let mut elsewhere = all.clone();
    elsewhere.mailgun_origin = Some("http://127.0.0.1:9".to_string());
    let mailgun = elsewhere
        .transport(&server(MailTransportType::Mailgun), None)
        .await?;
    assert!(format!("{mailgun:?}").contains("http://127.0.0.1:9"));

    let server_sendgrid = all.server_sendgrid(&SendGridConfig {
        api_key: made_up_secret("sendgrid"),
        from_name: "OneUptime".to_string(),
        from_email: "noreply@oneuptime.test".to_string(),
    });
    assert_eq!(server_sendgrid.provider_name(), "SendGrid");

    // A project's SendGrid without its key is refused before it is reached.
    let mut keyless = server(MailTransportType::SendGrid);
    keyless.api_key = None;
    assert_eq!(
        refusal(all.transport(&keyless, None).await)?,
        PROJECT_SENDGRID_KEY_REQUIRED_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn amazon_ses_signs_in_as_nodes_provider_allows() -> TestResult {
    let mut all = transports(true);
    // A server with no AWS credentials, whatever the machine running the test has.
    all.aws_sts.chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(
            [(
                AWS_EC2_METADATA_DISABLED_ENV.to_string(),
                "true".to_string(),
            )]
            .into(),
        ),
        ..AwsChainOptions::default()
    }));
    let no_server_role = format!(
        "Amazon SES could not sign in with this server's IAM role. {NO_AWS_CREDENTIALS_MESSAGE}"
    );
    let role = |id: Option<&str>, region: Option<&str>| EmailServer {
        id: id.map(str::to_string),
        aws_authentication_type: Some(AMAZON_SES_SERVER_IAM_ROLE.to_string()),
        aws_region: region.map(str::to_string),
        ..server(MailTransportType::AmazonSes)
    };
    let project_role = |project: Option<&str>| EmailServer {
        id: Some(SMTP_CONFIG.to_string()),
        aws_role_arn: Some("arn:aws:iam::123456789012:role/mailer".to_string()),
        aws_role_project_id: project.map(str::to_string),
        aws_region: Some("eu-west-1".to_string()),
        ..server(MailTransportType::AmazonSes)
    };
    let cases = [
        (
            role(Some(SMTP_CONFIG), Some("us-east-1")),
            AMAZON_SES_PROJECT_IAM_ROLE_MESSAGE,
        ),
        (role(None, None), AMAZON_SES_IAM_ROLE_REGION_MESSAGE),
        (role(None, Some("us-east-1")), no_server_role.as_str()),
        (
            project_role(None),
            AMAZON_SES_ROLE_CONFIG_INCOMPLETE_MESSAGE,
        ),
        (
            project_role(Some("project")),
            AMAZON_SES_ROLE_NO_SERVER_IDENTITY,
        ),
    ];
    for (mail_server, words) in cases {
        let refused = match all.transport(&mail_server, None).await {
            Ok(amazon) => {
                let sent = amazon.send_mail(&message("<p>Hi</p>")).await;
                sent.map_err(EmailSendError::Mail)
            }
            Err(refused) => Err(refused),
        };
        let code = refused
            .as_ref()
            .err()
            .and_then(EmailSendError::exception_code);
        assert_eq!(code, Some(ExceptionCode::BadDataException));
        assert_eq!(refusal(refused)?, words);
    }
    Ok(())
}

#[tokio::test]
async fn an_smtp_session_is_secured_and_signed_in_as_nodemailer_is() -> TestResult {
    let all = transports(true);
    let cases = [
        (465, Some(true), SmtpTlsMode::ImplicitTls),
        (465, None, SmtpTlsMode::ImplicitTlsUnverified),
        (587, Some(true), SmtpTlsMode::StartTls),
        (25, Some(false), SmtpTlsMode::None),
    ];
    for (port, secure, mode) in cases {
        let session = all
            .smtp_transport(&smtp("smtp.acme.test", port, secure), None)
            .await?;
        assert_eq!(session.tls_mode, mode);
        assert_eq!(session.port, port);
        assert!(matches!(session.auth, SmtpAuth::Plain { .. }));
        assert!(session.pinned_addresses.is_empty());
        assert_eq!(session.timeouts.connection, Duration::from_secs(60));
        assert_eq!(session.timeouts.greeting, Duration::from_secs(30));
        assert_eq!(session.timeouts.socket, Duration::from_secs(60));
    }
    // A timeout given is waited for each step, the greeting never longer than 30s.
    for (given, greeting) in [(10, 10), (45, 30)] {
        let session = all
            .smtp_transport(
                &smtp("smtp.acme.test", 587, None),
                Some(Duration::from_secs(given)),
            )
            .await?;
        assert_eq!(session.timeouts.connection, Duration::from_secs(given));
        assert_eq!(session.timeouts.greeting, Duration::from_secs(greeting));
        assert_eq!(session.timeouts.socket, Duration::from_secs(given));
    }
    // No password, or no sign-in asked for: none is made.
    let mut nameless = smtp("smtp.acme.test", 587, None);
    nameless.password = None;
    let session = all.smtp_transport(&nameless, None).await?;
    assert!(matches!(session.auth, SmtpAuth::None));
    let mut open = smtp("smtp.acme.test", 587, None);
    open.auth_type = Some(SMTP_AUTH_NONE.to_string());
    let session = all.smtp_transport(&open, None).await?;
    assert!(matches!(session.auth, SmtpAuth::None));
    // Without a host or a port, nothing is reached.
    for (host, port) in [("", 587), ("smtp.acme.test", 0)] {
        assert_eq!(
            refusal(all.smtp_transport(&smtp(host, port, None), None).await)?,
            SMTP_HOST_AND_PORT_REQUIRED_MESSAGE
        );
    }
    let mut portless = smtp("smtp.acme.test", 587, None);
    portless.port = None;
    assert_eq!(
        refusal(all.smtp_transport(&portless, None).await)?,
        SMTP_HOST_AND_PORT_REQUIRED_MESSAGE
    );
    Ok(())
}

#[tokio::test]
async fn an_smtp_session_signs_in_with_oauth_as_nodes_does() -> TestResult {
    let mut all = transports(true);
    let mut loopback_policy = SsrfPolicy::default();
    if let Some(entry) = AllowlistEntry::parse("127.0.0.1") {
        loopback_policy.allowlist.push(entry);
    }
    all.oauth = all.oauth.with_ssrf_policy(loopback_policy);
    let token_url = token_server().await?;
    let oauth = |username: Option<&str>| EmailServer {
        auth_type: Some(SMTP_AUTH_OAUTH.to_string()),
        username: username.map(str::to_string),
        client_id: Some("client".to_string()),
        client_secret: Some(made_up_secret("client")),
        token_url: Some(token_url.clone()),
        scope: Some("https://outlook.office365.com/.default".to_string()),
        ..smtp("smtp.acme.test", 587, Some(true))
    };
    let session = all
        .smtp_transport(&oauth(Some("mailer@acme.test")), None)
        .await?;
    match session.auth {
        SmtpAuth::XOAuth2 {
            username,
            access_token,
            oauth_config,
        } => {
            assert_eq!(username, "mailer@acme.test");
            assert_eq!(access_token.as_deref(), Some("oauth-token-1"));
            assert!(oauth_config.is_some());
        }
        other => return Err(format!("signed in with {other:?}").into()),
    }
    assert_eq!(
        refusal(all.smtp_transport(&oauth(None), None).await)?,
        SMTP_OAUTH_USERNAME_REQUIRED_MESSAGE
    );
    let mut blank = oauth(Some("mailer@acme.test"));
    blank.scope = Some(String::new());
    assert_eq!(
        refusal(all.smtp_transport(&blank, None).await)?,
        SMTP_OAUTH_INCOMPLETE_MESSAGE
    );
    // JWT Bearer signs its assertion with the secret, which must be a private key.
    let mut jwt = oauth(Some("mailer@acme.test"));
    jwt.oauth_provider_type = Some(OAUTH_JWT_BEARER.to_string());
    let refused = all.smtp_transport(&jwt, None).await;
    let code = refused
        .as_ref()
        .err()
        .and_then(EmailSendError::exception_code);
    assert_eq!(code, Some(ExceptionCode::BadDataException));
    // Microsoft Graph signs in with the same settings, as its sender when no user.
    let mut graph = jwt.clone();
    graph.transport_type = MailTransportType::MicrosoftGraph;
    graph.username = None;
    assert_eq!(
        all.transport(&graph, None).await?.provider_name(),
        "Microsoft Graph"
    );
    Ok(())
}

/// `#17279`: a project's token URL is told of as its mail server is: where private addresses are
/// blocked, a name in the server's own network reads as one that does not exist.
#[tokio::test]
async fn a_token_url_is_told_of_only_where_the_network_is_the_projects_own() -> TestResult {
    let refused_at = async |block_private: bool, host: &str| {
        let server = EmailServer {
            auth_type: Some(SMTP_AUTH_OAUTH.to_string()),
            client_id: Some("client".to_string()),
            client_secret: Some(made_up_secret("client")),
            token_url: Some(format!("https://{host}/token")),
            scope: Some("https://mail.example.com/.default".to_string()),
            ..smtp("smtp.acme.test", 587, Some(true))
        };
        let all = transports(block_private);
        refusal(all.smtp_transport(&server, None).await)
    };
    for name in ["localhost", "no-such-host.invalid"] {
        assert_eq!(
            refused_at(true, name).await?,
            format!("OAuth token URL host {name} could not be reached.")
        );
    }
    // An address is refused for what it is.
    assert_eq!(
        refused_at(true, "10.0.3.7").await?,
        "OAuth token URL host 10.0.3.7 is not allowed: private network address."
    );
    // On an install of one's own the reason is said, and never that private networks are off.
    let words = refused_at(false, "localhost").await?;
    assert!(
        words.starts_with("OAuth token URL host localhost resolves to ")
            && words.ends_with(", which is not allowed: loopback address."),
        "{words}"
    );
    let words = refused_at(false, "no-such-host.invalid").await?;
    let not_found = "Could not resolve oauth token url host no-such-host.invalid: ";
    assert!(words.starts_with(not_found), "{words}");
    Ok(())
}

#[tokio::test]
async fn a_projects_smtp_server_is_reached_only_at_the_addresses_it_was_checked_at() -> TestResult {
    let project = |host: &str| EmailServer {
        id: Some(SMTP_CONFIG.to_string()),
        ..smtp(host, 587, None)
    };
    // Its literal address, or what its name resolves to, must be one it may reach.
    let blocking = transports(true);
    assert_eq!(
        refusal(blocking.smtp_transport(&project("127.0.0.1"), None).await)?,
        "SMTP server host 127.0.0.1 is not allowed: loopback address."
    );
    assert_eq!(
        refusal(
            blocking
                .smtp_transport(&project("smtp.acme.test"), None)
                .await
        )?,
        "SMTP server host smtp.acme.test could not be reached."
    );
    // Where private networks may be reached, the session is pinned to the address.
    let open = transports(false);
    let session = open
        .smtp_transport(&project("smtp.acme.test"), None)
        .await?;
    assert_eq!(
        session.pinned_addresses,
        vec!["192.168.1.10".parse::<IpAddr>()?]
    );
    assert_eq!(session.host, "smtp.acme.test");
    // The server's own settings are its admin's: their host is not checked.
    let session = blocking
        .smtp_transport(&smtp("127.0.0.1", 587, None), None)
        .await?;
    assert!(session.pinned_addresses.is_empty());
    Ok(())
}
