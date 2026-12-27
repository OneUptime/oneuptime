//! The check of a connection's AWS role, as a test of the connection and the reads of it make
//! it: each has clouds of its own, on servers of their own, and all go by the same check.

use super::cloud::test_cloud_connection;
use super::*;
use crate::cloud_savings::aws::{self as savings_aws, role_without_external_id_message, AwsKeys};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_cache::{CacheBackend, LocalCacheBackend};
use parking_lot::Mutex;
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ROLE: &str = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";

/// Whom the role's trust policy lets in.
#[derive(Clone, Copy, Debug)]
enum Trust {
    /// The project, by its external id.
    Project,
    /// Whoever signs in, with any external id.
    Anybody,
    Nobody,
    /// AWS asks to slow down.
    Throttled,
    /// A check is answered with this status and body. The project would be let in.
    Says(u16, &'static str),
}

/// AWS's sign-in service, for one role of one project, and the VM its account has.
struct FakeSts {
    external_id: String,
    trust: Mutex<Trust>,
    /// The sign-ins it was asked for: the checks, and the ones with the project's external id.
    asked: Mutex<(usize, usize)>,
}

impl FakeSts {
    /// How many checks and sign-ins were asked for since this was last read.
    fn take_asked(&self) -> (usize, usize) {
        std::mem::take(&mut *self.asked.lock())
    }

    fn answer(&self, body: &str) -> (StatusCode, String) {
        if body.contains("Action=GetCallerIdentity") {
            let who = "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:sts::123456789012:assumed-role/OneUptimeReadOnly/OneUptime</Arn><UserId>AROAEXAMPLE</UserId><Account>123456789012</Account></GetCallerIdentityResult></GetCallerIdentityResponse>";
            return (StatusCode::OK, who.to_string());
        }
        if body.contains("\"Namespace\"") {
            let vm = r#"{"Metrics":[{"Namespace":"AWS/EC2","MetricName":"CPUUtilization","Dimensions":[{"Name":"InstanceId","Value":"i-0a1"}]}]}"#;
            let listed = if body.contains("AWS/EC2") { vm } else { "{}" };
            return (StatusCode::OK, listed.to_string());
        }
        let is_the_projects = body.contains(&format!("ExternalId={}", self.external_id));
        {
            let mut asked = self.asked.lock();
            if is_the_projects {
                asked.1 += 1;
            } else {
                asked.0 += 1;
            }
        }
        let lets_in = match *self.trust.lock() {
            Trust::Project => is_the_projects,
            Trust::Anybody => true,
            Trust::Nobody => false,
            Trust::Throttled => {
                let slow = "<ErrorResponse><Error><Code>Throttling</Code><Message>Rate exceeded</Message></Error></ErrorResponse>";
                return (StatusCode::BAD_REQUEST, slow.to_string());
            }
            Trust::Says(status, said) if !is_the_projects => {
                let status = StatusCode::from_u16(status).unwrap_or_default();
                return (status, said.to_string());
            }
            Trust::Says(..) => true,
        };
        if !lets_in {
            let denied = "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized to perform sts:AssumeRole</Message></Error></ErrorResponse>";
            return (StatusCode::FORBIDDEN, denied.to_string());
        }
        let session = "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAEXAMPLE</AccessKeyId><SecretAccessKey>a made-up secret</SecretAccessKey><SessionToken>a made-up token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>";
        (StatusCode::OK, session.to_string())
    }
}

/// One connection of a project to its AWS account, and the servers that read it.
struct Connection {
    sts: Arc<FakeSts>,
    base: String,
    cache: Arc<LocalCacheBackend>,
    settings: ConnectionSettings,
}

impl Connection {
    async fn new(trust: Trust) -> TestResult<Self> {
        let project_id = Uuid::new_v4();
        let sts = Arc::new(FakeSts {
            external_id: savings_aws::external_id_for_project(&project_id.to_string()),
            trust: Mutex::new(trust),
            asked: Mutex::default(),
        });
        let app = Router::new()
            .fallback(post(
                |State(sts): State<Arc<FakeSts>>, body: String| async move { sts.answer(&body) },
            ))
            .with_state(Arc::clone(&sts));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            sts,
            base,
            cache: Arc::new(LocalCacheBackend::new(100)),
            settings: ConnectionSettings {
                project_id,
                connection_id: Uuid::new_v4(),
                provider: "aws".to_string(),
                config: Map::from_iter([
                    ("authMethod".to_string(), json!("aws-role")),
                    ("roleArn".to_string(), json!(ROLE)),
                    ("regions".to_string(), json!("us-east-1")),
                ]),
                secrets: Map::new(),
            },
        })
    }

    /// One more server, which has signed in to nothing yet.
    fn a_server(&self) -> Result<Clouds, String> {
        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".to_string(),
            secret_access_key: "a made-up secret".to_string(),
            session_token: None,
        };
        let cache = Arc::clone(&self.cache) as Arc<dyn CacheBackend>;
        Ok(Clouds::local(&self.base, keys)?.with_cache(cache))
    }

    /// "Test connection", pressed on the connection as it is saved, or on settings that are not.
    async fn test(&self, server: &Clouds, is_saved: bool) -> Value {
        // Which of two checks is the later one is told by their milliseconds.
        tokio::time::sleep(Duration::from_millis(2)).await;
        let mut settings = self.settings.clone();
        if !is_saved {
            settings.connection_id = Uuid::nil();
        }
        test_cloud_connection(server, &settings, is_saved, Instant::now()).await
    }

    /// A read of the connection signs in: nothing, or why it could not.
    async fn read(&self, server: &Clouds) -> Result<(), String> {
        savings_aws::sign_in(server, &self.settings, "us-east-1", "")
            .await
            .map(drop)
            .map_err(|error| error.message)
    }

    /// What a read says of a role that lets anybody in.
    fn refusal(&self) -> Result<(), String> {
        let project_id = self.settings.project_id.to_string();
        Err(role_without_external_id_message(&project_id))
    }

    fn check_key(&self, connection_id: Uuid) -> String {
        let project_id = self.settings.project_id;
        format!("cloud-aws-role-check-{project_id}|{connection_id}|{ROLE}")
    }
}

#[tokio::test]
async fn a_test_of_a_connection_decides_for_every_read_at_once() -> TestResult {
    let connection = Connection::new(Trust::Anybody).await?;
    let (api, reads, savings) = (
        connection.a_server()?,
        connection.a_server()?,
        connection.a_server()?,
    );

    // A role that lets anybody in is refused, and is asked for once for all servers.
    assert_eq!(connection.read(&reads).await, connection.refusal());
    assert_eq!(connection.sts.take_asked(), (1, 0));
    assert_eq!(connection.read(&savings).await, connection.refusal());
    assert_eq!(connection.sts.take_asked(), (0, 0));

    // Its trust policy is repaired. A test passes, and the reads use the role at once.
    *connection.sts.trust.lock() = Trust::Project;
    let answer = connection.test(&api, true).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    assert_eq!(connection.sts.take_asked(), (1, 1));
    for server in [&reads, &savings] {
        assert_eq!(connection.read(server).await, Ok(()));
    }
    assert_eq!(connection.sts.take_asked(), (0, 2));

    // The trust policy loses its condition. The test that finds it stops the reads at once,
    // with the sessions they have.
    *connection.sts.trust.lock() = Trust::Anybody;
    assert_eq!(connection.read(&reads).await, Ok(()));
    assert_eq!(connection.sts.take_asked(), (0, 0));
    let answer = connection.test(&api, true).await;
    assert_eq!(answer["status"], "fail", "{answer}");
    assert_eq!(answer["failureKind"], "settings", "{answer}");
    assert_eq!(connection.sts.take_asked(), (1, 0));
    for server in [&reads, &savings, &connection.a_server()?] {
        assert_eq!(connection.read(server).await, connection.refusal());
    }
    assert_eq!(connection.sts.take_asked(), (0, 0));
    Ok(())
}

#[tokio::test]
async fn a_role_is_checked_once_a_day_for_every_server() -> TestResult {
    let connection = Connection::new(Trust::Project).await?;
    let (first, second) = (connection.a_server()?, connection.a_server()?);
    for server in [&first, &second, &first, &second] {
        assert_eq!(connection.read(server).await, Ok(()));
    }
    // One check, which AWS refused as it should, and one session for each server.
    assert_eq!(connection.sts.take_asked(), (1, 2));

    // A day later it is checked again, once, before a session that still lasts is used.
    let key = connection.check_key(connection.settings.connection_id);
    let a_day_ago = Utc::now().timestamp_millis() - 24 * 60 * 60 * 1000;
    let kept = json!({ "verdict": "requires-external-id", "checkedAtMs": a_day_ago });
    let hour = Duration::from_secs(3600);
    connection.cache.set(&key, kept.to_string(), hour).await?;
    for server in [&second, &first] {
        assert_eq!(connection.read(server).await, Ok(()));
    }
    assert_eq!(connection.sts.take_asked(), (1, 1));
    Ok(())
}

#[tokio::test]
async fn a_test_that_does_not_pass_lets_no_read_in() -> TestResult {
    let connection = Connection::new(Trust::Anybody).await?;
    let (api, reads) = (connection.a_server()?, connection.a_server()?);

    // A test of settings that were never saved keeps nothing.
    let answer = connection.test(&api, false).await;
    assert_eq!(answer["failureKind"], "settings", "{answer}");
    let key = connection.check_key(Uuid::nil());
    assert_eq!(connection.cache.get(&key).await?, None);
    assert_eq!(connection.sts.take_asked(), (1, 0));

    // The reads found the role open to anybody. A test that AWS slowed down says nothing of the
    // role, and one whose check passes is no pass before its sign-in worked.
    assert_eq!(connection.read(&reads).await, connection.refusal());
    for (trust, kind) in [
        (Trust::Throttled, "rate-limited"),
        (Trust::Nobody, "permission"),
    ] {
        *connection.sts.trust.lock() = trust;
        let answer = connection.test(&api, true).await;
        assert_eq!(answer["status"], "fail", "{answer}");
        assert_eq!(answer["failureKind"], kind, "{answer}");
        assert_eq!(connection.read(&reads).await, connection.refusal());
    }
    Ok(())
}

/// Only AWS's refusal of another external id is a pass. An answer that says nothing of the role
/// signs nobody in and is kept for no server: the next read asks again.
#[tokio::test]
async fn a_check_that_says_nothing_of_the_role_signs_nobody_in() -> TestResult {
    let slow = "AWS asked OneUptime to slow down while it checked that the role";
    let unanswered = "AWS did not answer while OneUptime checked that the role";
    let unknown = "OneUptime could not check that the role";
    for (trust, said) in [
        (Trust::Throttled, slow),
        (Trust::Says(429, ""), slow),
        (Trust::Says(500, ""), unanswered),
        (Trust::Says(503, "<html>"), unanswered),
        (Trust::Says(200, ""), unanswered),
        (Trust::Says(200, "<html>"), unanswered),
        (
            Trust::Says(200, "<AssumeRoleResponse><Credentials><Acc"),
            unanswered,
        ),
        (Trust::Says(403, "<html>"), unknown),
        (
            Trust::Says(400, "<Error><Code>ValidationError</Code></Error>"),
            unknown,
        ),
        (
            Trust::Says(403, "<Error><Code>InvalidClientTokenId</Code></Error>"),
            "AWS did not take the credentials this OneUptime signs in to roles with",
        ),
    ] {
        let connection = Connection::new(trust).await?;
        let server = connection.a_server()?;
        let refused = connection.read(&server).await.err().unwrap_or_default();
        assert!(refused.starts_with(said), "{trust:?}: {refused}");
        let (_, sign_ins) = connection.sts.take_asked();
        assert_eq!(sign_ins, 0, "{trust:?}");
        let key = connection.check_key(connection.settings.connection_id);
        assert_eq!(connection.cache.get(&key).await?, None, "{trust:?}");

        *connection.sts.trust.lock() = Trust::Project;
        assert_eq!(connection.read(&server).await, Ok(()), "{trust:?}");
        assert_eq!(connection.sts.take_asked(), (1, 1), "{trust:?}");
    }

    // Nobody is there to ask.
    let mut connection = Connection::new(Trust::Project).await?;
    let nobody = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let base = std::mem::replace(&mut connection.base, format!("http://{nobody}"));
    let server = connection.a_server()?;
    let refused = connection.read(&server).await.err().unwrap_or_default();
    assert!(refused.starts_with(unanswered), "{refused}");
    connection.base = base;
    assert_eq!(connection.read(&connection.a_server()?).await, Ok(()));
    Ok(())
}
