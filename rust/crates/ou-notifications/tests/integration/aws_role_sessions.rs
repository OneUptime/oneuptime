//! AWS stops taking the credentials of an IAM role before they expire, once somebody revokes its
//! sessions or makes the role again. What OneUptime sends over AWS then goes out with new ones.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_notifications::aws_credentials::{
    AwsChainOptions, AwsDefaultCredentialChain, AwsEnvironment,
};
use ou_notifications::aws_sts::{
    AwsStsClient, AMAZON_SES_ROLE_CHECK_FAILED, AMAZON_SES_ROLE_CHECK_RATE_LIMITED,
    AMAZON_SES_ROLE_CHECK_UNANSWERED, AMAZON_SES_ROLE_SIGN_IN_NOT_PERMITTED,
};
use ou_notifications::credentials_checks::CredentialsCheckOutcome;
use ou_notifications::email_service::{EmailSendError, MailTransports, ProviderMailTransports};
use ou_notifications::email_settings::{
    EmailServer, MailTransportType, AMAZON_SES_SERVER_IAM_ROLE,
};
use ou_notifications::router::user_routes::aws_ses_external_id_for_project;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::voice_sms::ProviderOwner;
use parking_lot::Mutex;
use serde_json::json;
use tokio::net::TcpListener;

use crate::email_support::message;
use crate::router_support::BoxError;
use crate::support::TestResult;
use crate::telephony_support::{dispatcher_asking, project_config, ready_for_message};

const ROLE: &str = "arn:aws:iam::123456789012:role/oneuptime";
const NOT_AUTHORIZED: &str =
    "<ErrorResponse><Error><Code>AccessDenied</Code><Message>no</Message></Error></ErrorResponse>";

/// AWS: STS, what gives the server its own credentials, and the services that send.
#[derive(Default)]
struct Aws {
    /// The sessions it gave out.
    given: Mutex<Vec<String>>,
    /// Those it takes no more, and the code it says so with.
    ended: Mutex<(Vec<String>, &'static str)>,
    /// It gives out no session of the project's role.
    is_role_gone: Mutex<bool>,
    /// What it answers the check of the project's role, when not that it needs its external id.
    says_of_role: Mutex<Option<(u16, &'static str)>>,
    /// The session that each request to send was signed with.
    asked_with: Mutex<Vec<String>>,
}

impl Aws {
    fn give(&self, whose: &str) -> String {
        let mut given = self.given.lock();
        let before = given.iter().filter(|name| name.starts_with(whose)).count();
        let name = format!("{whose}-{}", before + 1);
        given.push(name.clone());
        name
    }

    /// What it answers a request to `path` that says `asked`, signed with `session`.
    fn answer(&self, path: &str, asked: &str, session: &str) -> (StatusCode, String) {
        if path == "/server-role" {
            let name = self.give("server");
            let credentials = json!({
                "AccessKeyId": name, "SecretAccessKey": "a-secret", "Token": name,
                "Expiration": "2099-01-01T00:00:00Z",
            });
            return (StatusCode::OK, credentials.to_string());
        }
        if asked.contains("Action=GetCallerIdentity") {
            let identity =
                "<Account>111122223333</Account><Arn>arn:aws:iam::111122223333:role/server</Arn>";
            return (StatusCode::OK, identity.to_owned());
        }
        if asked.contains("Action=AssumeRole") {
            let project = project_config("Amazon SNS", json!({}), &json!({})).project_id;
            let external_id = aws_ses_external_id_for_project(&project);
            let is_check = !asked.contains(&external_id);
            if let Some((status, said)) = self.says_of_role.lock().filter(|_| is_check) {
                let status = StatusCode::from_u16(status).unwrap_or_default();
                return (status, said.to_owned());
            }
            if *self.is_role_gone.lock() || is_check {
                return (StatusCode::FORBIDDEN, NOT_AUTHORIZED.to_owned());
            }
            let name = self.give("project");
            let credentials = format!("<AccessKeyId>{name}</AccessKeyId><SecretAccessKey>a-secret</SecretAccessKey><SessionToken>{name}</SessionToken>");
            return (StatusCode::OK, credentials);
        }
        self.asked_with.lock().push(session.to_owned());
        let is_sns = asked.contains("Action=Publish");
        let ended = self.ended.lock();
        let (sessions, code) = &*ended;
        if !sessions.iter().any(|name| name == session) {
            let answer = if is_sns {
                "<MessageId>message-1</MessageId>".to_owned()
            } else {
                json!({ "MessageId": "message-1" }).to_string()
            };
            return (StatusCode::OK, answer);
        }
        let refusal = if is_sns {
            format!("<ErrorResponse><Error><Code>{code}</Code></Error></ErrorResponse>")
        } else {
            json!({ "__type": format!("com.amazon.coral.service#{code}"), "message": "no" })
                .to_string()
        };
        (StatusCode::FORBIDDEN, refusal)
    }

    /// Takes the sessions it has given out no more, and says so with `code`.
    fn end_sessions(&self, code: &'static str) {
        *self.ended.lock() = (self.given.lock().clone(), code);
    }

    /// Takes none of the sessions it will give out, nor a request without one.
    fn refuse_all(&self, code: &'static str) {
        let sessions = (1..=9).flat_map(|n| [format!("server-{n}"), format!("project-{n}")]);
        *self.ended.lock() = (sessions.chain([String::new()]).collect(), code);
    }
}

async fn answer(
    State(aws): State<Arc<Aws>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let session = headers.get("x-amz-security-token");
    let session = session.and_then(|it| it.to_str().ok()).unwrap_or_default();
    aws.answer(uri.path(), &String::from_utf8_lossy(&body), session)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SignIn {
    AccessKey,
    ServersRole,
    ProjectsRole,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Email,
    /// The look at whether Amazon SES takes the credentials.
    Check,
    Sms,
    Call,
    SmsOverSns,
}

/// A OneUptime that sends over [`Aws`].
struct OneUptime {
    aws: Arc<Aws>,
    origin: String,
    sts: AwsStsClient,
}

impl OneUptime {
    async fn new() -> Result<Self, BoxError> {
        let aws = Arc::new(Aws::default());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let app = Router::new().fallback(answer).with_state(Arc::clone(&aws));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        // The server runs as a task of a role.
        let environment = BTreeMap::from([(
            "AWS_CONTAINER_CREDENTIALS_FULL_URI".to_owned(),
            format!("{origin}/server-role"),
        )]);
        let mut sts = AwsStsClient::default();
        sts.sts_origin_override = Some(origin.clone());
        sts.chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(environment),
            ..AwsChainOptions::default()
        }));
        Ok(Self { aws, origin, sts })
    }

    /// The words of a send that failed.
    async fn send(&self, way: Way, sign_in: SignIn) -> Result<(), String> {
        match way {
            Way::Email | Way::Check => self.email(way, sign_in).await,
            Way::Sms => self.page("AWS End User Messaging", sign_in, false).await,
            Way::Call => self.page("AWS End User Messaging", sign_in, true).await,
            Way::SmsOverSns => self.page("Amazon SNS", sign_in, false).await,
        }
    }

    async fn email(&self, way: Way, sign_in: SignIn) -> Result<(), String> {
        let mut transports = ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(false),
        );
        transports.aws_sts = self.sts.clone();
        transports.amazon_ses_origin = Some(self.origin.clone());
        let mut server = EmailServer {
            transport_type: MailTransportType::AmazonSes,
            from_email: "alerts@example.com".to_owned(),
            aws_region: Some("eu-west-1".to_owned()),
            ..EmailServer::default()
        };
        match sign_in {
            SignIn::AccessKey => {
                server.aws_access_key_id = Some("a-key".to_owned());
                server.aws_secret_access_key = Some("a-secret".to_owned());
            }
            SignIn::ServersRole => {
                server.aws_authentication_type = Some(AMAZON_SES_SERVER_IAM_ROLE.to_owned());
            }
            SignIn::ProjectsRole => {
                let config = project_config("Amazon SNS", json!({}), &json!({}));
                server.id = Some(config.id);
                server.aws_role_project_id = Some(config.project_id);
                server.aws_role_arn = Some(ROLE.to_owned());
            }
        }
        let transport = transports.transport(&server, None).await;
        let transport = transport.map_err(|error| error.to_string())?;
        if way == Way::Check {
            let outcome = transport.check_credentials().await;
            return if outcome == Some(CredentialsCheckOutcome::accepted()) {
                Ok(())
            } else {
                Err(format!("{outcome:?}"))
            };
        }
        let sent = transport.send_mail(&message("<p>Disk full</p>")).await;
        sent.map(|_| ())
            .map_err(|error| EmailSendError::Mail(error).to_string())
    }

    async fn page(&self, provider: &str, sign_in: SignIn, is_call: bool) -> Result<(), String> {
        let mut settings = json!({ "region": "eu-west-1", "originationIdentity": "+15550001111" });
        if sign_in == SignIn::AccessKey {
            settings["accessKeyId"] = json!("a-key");
        } else {
            settings["authenticationType"] = json!("IAM Role");
        }
        if sign_in == SignIn::ProjectsRole {
            settings["roleArn"] = json!(ROLE);
        }
        let secrets = json!({ "secretAccessKey": "a-secret" });
        let mut config = ready_for_message(provider, settings, &secrets, is_call)?;
        if sign_in == SignIn::ServersRole {
            config.owner = ProviderOwner::Server;
        }
        let dispatcher = dispatcher_asking(&self.origin).map_err(|error| error.to_string())?;
        let sent = dispatcher
            .with_aws(self.sts.clone())
            .dispatch(&config, "+15552223333", "Disk full", is_call)
            .await;
        sent.map(|_| ()).map_err(|error| error.to_string())
    }
}

#[tokio::test]
async fn what_is_sent_as_a_role_goes_out_when_aws_ended_the_roles_session() -> TestResult {
    let ways = [Way::Email, Way::Check, Way::Sms, Way::Call, Way::SmsOverSns];
    // Its time is over, the role was made again, somebody revoked it.
    let codes = [
        "ExpiredToken",
        "ExpiredTokenException",
        "InvalidClientTokenId",
        "UnrecognizedClientException",
        "AccessDenied",
        "AccessDeniedException",
        "AuthorizationError",
    ];
    for (sign_in, session) in [
        (SignIn::ServersRole, "server"),
        (SignIn::ProjectsRole, "project"),
    ] {
        for way in ways {
            for code in codes {
                let name = format!("{way:?} as {sign_in:?}, {code}");
                let oneuptime = OneUptime::new().await?;
                oneuptime.send(way, sign_in).await?;
                oneuptime.aws.end_sessions(code);
                let sent = oneuptime.send(way, sign_in).await;
                assert_eq!(sent, Ok(()), "{name}");
                // The next message has the new session from the start.
                oneuptime.send(way, sign_in).await?;
                let asked_with = oneuptime.aws.asked_with.lock().clone();
                let expected = [1, 1, 2, 2].map(|n| format!("{session}-{n}"));
                assert_eq!(asked_with, expected, "{name}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_sign_in_to_amazon_ses_says_what_to_change() -> TestResult {
    use SignIn::{AccessKey, ProjectsRole, ServersRole};

    let unknown = "UnrecognizedClientException";
    let expired = "ExpiredTokenException";
    let denied = "AccessDeniedException";
    let unsigned = "SignatureDoesNotMatch";
    for (sign_in, code, times, words) in [
        (AccessKey, unknown, 1, "Amazon SES does not recognize the access key ({status}). Check the Access Key ID, and that the key is active in IAM."),
        (ServersRole, unknown, 2, "Amazon SES does not recognize this server's IAM role credentials ({status}). New ones are fetched for the next email; if this goes on, check the IAM role this server runs as."),
        (ProjectsRole, unknown, 2, "Amazon SES does not recognize the credentials of this config's IAM role ({status}). OneUptime signs in to the role again for the next email."),
        (AccessKey, expired, 1, "The access key has expired ({status}). Use a long-lived IAM access key."),
        (ServersRole, expired, 2, "This server's IAM role credentials expired before Amazon SES read them ({status}). New ones are fetched for the next try."),
        (ProjectsRole, expired, 2, "The session of this config's IAM role expired before Amazon SES read it ({status}). OneUptime signs in to the role again for the next try."),
        (AccessKey, denied, 1, "The access key may not send with Amazon SES ({status}). Allow ses:SendEmail on the sender's identity in the IAM user's or role's policy."),
        (ServersRole, denied, 2, "This server's IAM role may not send with Amazon SES ({status}). Allow ses:SendEmail on the sender's identity in the role's policy."),
        (ProjectsRole, denied, 2, "This config's IAM role may not send with Amazon SES ({status}). Allow ses:SendEmail on the sender's identity in the role's policy."),
        (AccessKey, unsigned, 1, "Amazon SES did not accept the request's signature ({status}). Check that the Secret Access Key belongs to the Access Key ID, and that this server's clock is right."),
        (ServersRole, unsigned, 1, "Amazon SES did not accept the request's signature ({status}). Check that this server's clock is right."),
        (ProjectsRole, unsigned, 1, "Amazon SES did not accept the request's signature ({status}). Check that this server's clock is right."),
    ] {
        let oneuptime = OneUptime::new().await?;
        oneuptime.aws.refuse_all(code);
        let refused = oneuptime.send(Way::Email, sign_in).await;
        let words = words.replace("{status}", &format!("HTTP 403 {code}"));
        let said = format!("{words} Amazon SES said: {code}: no");
        assert_eq!(refused, Err(said));
        let asked = oneuptime.aws.asked_with.lock().len();
        assert_eq!(asked, times, "{sign_in:?}, {code}");
    }
    Ok(())
}

/// Whoever deleted the role is told that, and not that a session has ended.
#[tokio::test]
async fn a_role_that_is_gone_could_not_be_signed_in_to() -> TestResult {
    for way in [Way::Email, Way::Sms, Way::Call, Way::SmsOverSns] {
        let oneuptime = OneUptime::new().await?;
        oneuptime.send(way, SignIn::ProjectsRole).await?;
        oneuptime.aws.end_sessions("InvalidClientTokenId");
        *oneuptime.aws.is_role_gone.lock() = true;
        let refused = oneuptime.send(way, SignIn::ProjectsRole).await;
        let words = refused.err().unwrap_or_default();
        assert!(
            words.ends_with(AMAZON_SES_ROLE_SIGN_IN_NOT_PERMITTED),
            "{way:?}: {words}"
        );
        assert_eq!(oneuptime.aws.asked_with.lock().len(), 2, "{way:?}");
    }
    Ok(())
}

/// Only AWS's refusal of another external id lets a project's role be used. While its answer says
/// nothing of the role, nothing is sent as it, and the next message checks again.
#[tokio::test]
async fn a_check_that_says_nothing_of_a_role_sends_nothing_as_it() -> TestResult {
    let slow_down =
        "<ErrorResponse><Error><Code>Throttling</Code><Message>slow</Message></Error></ErrorResponse>";
    for (status, said, words) in [
        (400, slow_down, AMAZON_SES_ROLE_CHECK_RATE_LIMITED),
        (429, "", AMAZON_SES_ROLE_CHECK_RATE_LIMITED),
        (500, "", AMAZON_SES_ROLE_CHECK_UNANSWERED),
        (503, "<html>", AMAZON_SES_ROLE_CHECK_UNANSWERED),
        (200, "", AMAZON_SES_ROLE_CHECK_UNANSWERED),
        (200, "<html>", AMAZON_SES_ROLE_CHECK_UNANSWERED),
        (403, "<html>", AMAZON_SES_ROLE_CHECK_FAILED),
    ] {
        for way in [Way::Email, Way::Sms, Way::Call, Way::SmsOverSns] {
            let name = format!("{way:?}, HTTP {status} {said}");
            let oneuptime = OneUptime::new().await?;
            *oneuptime.aws.says_of_role.lock() = Some((status, said));
            let refused = oneuptime.send(way, SignIn::ProjectsRole).await;
            let refused = refused.err().unwrap_or_default();
            let expected = if way == Way::Email {
                words.to_owned()
            } else {
                words.replace("email", "message")
            };
            assert!(refused.ends_with(&expected), "{name}: {refused}");
            assert!(oneuptime.aws.asked_with.lock().is_empty(), "{name}");

            *oneuptime.aws.says_of_role.lock() = None;
            let sent = oneuptime.send(way, SignIn::ProjectsRole).await;
            assert_eq!(sent, Ok(()), "{name}");
        }
    }
    Ok(())
}

/// An access key is the only one there is: AWS is not asked again with it.
#[tokio::test]
async fn an_access_key_that_is_refused_is_not_tried_again() -> TestResult {
    for way in [Way::Email, Way::Sms, Way::Call, Way::SmsOverSns] {
        for code in ["InvalidClientTokenId", "AccessDenied"] {
            let oneuptime = OneUptime::new().await?;
            oneuptime.aws.refuse_all(code);
            let refused = oneuptime.send(way, SignIn::AccessKey).await;
            assert!(refused.is_err(), "{way:?}, {code}");
            assert_eq!(oneuptime.aws.asked_with.lock().len(), 1, "{way:?}, {code}");
        }
    }
    Ok(())
}
