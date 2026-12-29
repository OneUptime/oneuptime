//! AWS's STS, for tests: roles that trust as their policies say, and what they were asked. It
//! answers at the address of a test's clouds (`Clouds::local_as`).

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::routing::any;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpListener;

/// Whom a role lets in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleTrust {
    /// Who gives this external id.
    ExternalId(String),
    /// Anybody: its trust policy has no `sts:ExternalId` condition.
    AnyExternalId,
}

/// One request STS was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StsAsked {
    /// The Region it was asked in.
    pub region: String,
    /// `AssumeRole` or `GetCallerIdentity`.
    pub action: String,
    /// The key that signed it.
    pub access_key_id: String,
    /// The role asked for.
    pub role_arn: String,
    /// The external id given.
    pub external_id: String,
    /// The name the session is given.
    pub session_name: String,
    /// Whether the session asked for may do nothing: a check of the role.
    pub is_check: bool,
}

#[derive(Debug, Default)]
struct Sts {
    roles: Mutex<HashMap<String, RoleTrust>>,
    refused_keys: Mutex<HashMap<String, String>>,
    asked: Mutex<Vec<StsAsked>>,
    sessions: Mutex<u32>,
    sessions_end: Mutex<Option<DateTime<Utc>>>,
    is_silent: Mutex<bool>,
}

/// The fake STS, answering until it is dropped.
#[derive(Debug)]
pub struct FakeSts {
    base: String,
    sts: Arc<Sts>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeSts {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl FakeSts {
    /// Starts it, on a port of its own, with no role yet.
    ///
    /// # Errors
    ///
    /// When it cannot listen.
    pub async fn start() -> std::io::Result<Self> {
        let sts = Arc::new(Sts::default());
        let app = Router::new().fallback(any(answer)).with_state(sts.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { base, sts, server })
    }

    /// Where a test's clouds are.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Makes the role, or gives it another trust policy.
    pub fn trust(&self, role_arn: &str, trust: RoleTrust) {
        self.sts.roles.lock().insert(role_arn.to_owned(), trust);
    }

    /// Refuses every request signed with the key `access_key_id`, with the error `code`.
    pub fn refuse_key(&self, access_key_id: &str, code: &str) {
        let mut refused = self.sts.refused_keys.lock();
        refused.insert(access_key_id.to_owned(), code.to_owned());
    }

    /// Hands out sessions that end at `until`, rather than in an hour.
    pub fn end_sessions_at(&self, until: DateTime<Utc>) {
        *self.sts.sessions_end.lock() = Some(until);
    }

    /// Answers nothing that STS would say, as a proxy's own page does.
    pub fn fall_silent(&self) {
        *self.sts.is_silent.lock() = true;
    }

    /// What it was asked, in order.
    pub fn asked(&self) -> Vec<StsAsked> {
        self.sts.asked.lock().clone()
    }

    /// How many sessions it handed out.
    pub fn sessions(&self) -> u32 {
        *self.sts.sessions.lock()
    }
}

fn refusal(code: &str, message: &str) -> (StatusCode, String) {
    (
        StatusCode::FORBIDDEN,
        format!("<ErrorResponse><Error><Type>Sender</Type><Code>{code}</Code><Message>{message}</Message></Error></ErrorResponse>"),
    )
}

async fn answer(
    State(sts): State<Arc<Sts>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let fields: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let field = |name: &str| fields.get(name).cloned().unwrap_or_default();
    let access_key_id = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split("Credential=").nth(1))
        .and_then(|value| value.split('/').next())
        .unwrap_or_default()
        .to_owned();
    let asked = StsAsked {
        // `/aws/sts/<region>/`
        region: uri.path().split('/').nth(3).unwrap_or("").to_owned(),
        action: field("Action"),
        access_key_id,
        role_arn: field("RoleArn"),
        external_id: field("ExternalId"),
        session_name: field("RoleSessionName"),
        is_check: fields.contains_key("Policy"),
    };
    sts.asked.lock().push(asked.clone());
    if *sts.is_silent.lock() {
        return (StatusCode::OK, "<html>Sign in to the proxy</html>".into());
    }
    let who = format!("arn:aws:iam::210987654321:user/{}", asked.access_key_id);
    if let Some(code) = sts.refused_keys.lock().get(&asked.access_key_id) {
        return refusal(
            code,
            "The security token included in the request is invalid.",
        );
    }
    if asked.action == "GetCallerIdentity" {
        return (
            StatusCode::OK,
            format!("<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>{who}</Arn><UserId>AIDA</UserId><Account>210987654321</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"),
        );
    }
    let is_let_in = match sts.roles.lock().get(&asked.role_arn) {
        Some(RoleTrust::ExternalId(id)) => *id == asked.external_id,
        Some(RoleTrust::AnyExternalId) => true,
        None => false,
    };
    if !is_let_in {
        let said = format!(
            "User: {who} is not authorized to perform: sts:AssumeRole on resource: {}",
            asked.role_arn
        );
        return refusal("AccessDenied", &said);
    }
    let number = {
        let mut sessions = sts.sessions.lock();
        *sessions += 1;
        *sessions
    };
    let until = (*sts.sessions_end.lock()).unwrap_or_else(|| Utc::now() + Duration::hours(1));
    (
        StatusCode::OK,
        format!(
            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAROLESESSION{number:04}</AccessKeyId><SecretAccessKey>role-session-secret-{number}</SecretAccessKey><SessionToken>role-session-token-{number}</SessionToken><Expiration>{}</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>",
            until.to_rfc3339()
        ),
    )
}
