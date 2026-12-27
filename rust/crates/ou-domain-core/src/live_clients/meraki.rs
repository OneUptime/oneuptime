use super::*;
use crate::cloud_savings::cloud::FailureKind;
use crate::network_controller::meraki::{
    encode, query, read_organizations, ListError, ListedOrganization, MerakiBudget, MerakiClient,
    MerakiEndpoint, MerakiFailure, MerakiList, LIST_PAGE_SIZE,
};

/// Pages of a list that a test reads at most (`TEST_MAX_PAGES`): past them it says "or more".
const TEST_PAGES: usize = 3;
/// What a test may ask of Meraki (`TEST_MAX_REQUESTS`), and for how long: a person waits for it,
/// and what stands before OneUptime may wait a minute at most.
const TEST_BUDGET: MerakiBudget = MerakiBudget {
    max_requests: 1 + TEST_PAGES * 2 + 3,
    max_duration: Duration::from_secs(40),
};

/// What to do about a failure (`REMEDIATION_KEY` and its neighbours).
const COPY_THE_KEY_AGAIN: &str = "Copy the key again from the Meraki dashboard (Organization > API & Webhooks > API keys and access), and check the region is the dashboard you sign in to.";
const TURN_ON_API_ACCESS: &str = "Turn on API access for the organization in the Meraki dashboard (Organization > API & Webhooks), or use the key of an administrator of this organization.";
const OPEN_THE_WAY_TO_MERAKI: &str = "Check that this OneUptime can reach the Meraki dashboard API over HTTPS (port 443) - a firewall or proxy may be in the way - and try again.";
const TRY_AGAIN_IN_A_MINUTE: &str =
    "Other applications are using the organization's API budget right now. Try again in a minute.";
const USE_AN_ADMINISTRATOR_S_KEY: &str = "A key reads the organizations of the administrator who made it: use the key of an administrator of the organization you want to read.";

/// Live `ControllerProber` backed by the reads' own Meraki client and `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveControllerProber {
    pub(super) pool: PgPool,
    /// A test's own Meraki, in place of the region's.
    pub(super) meraki: Option<MerakiEndpoint>,
    pub(super) encryption_secret: Option<String>,
    pub(super) previous_encryption_secret: Option<String>,
}

impl LiveControllerProber {
    /// Creates a production `LiveControllerProber` resolving Meraki URLs from `config.region`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            meraki: None,
            encryption_secret: None,
            previous_encryption_secret: None,
        }
    }

    /// Creates a `LiveControllerProber` that asks `origin` (`http://127.0.0.1:PORT`), under
    /// `/api/v1`, in place of Meraki (for testing).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_meraki_at(pool: PgPool, origin: &str) -> Self {
        Self {
            pool,
            meraki: Some(MerakiEndpoint::fixed(origin)),
            encryption_secret: None,
            previous_encryption_secret: None,
        }
    }

    /// Supplies encryption secrets for decrypting stored `NetworkControllerConnection.secrets`.
    #[must_use]
    pub fn with_encryption_secrets(
        mut self,
        primary: impl Into<String>,
        previous: Option<String>,
    ) -> Self {
        self.encryption_secret = Some(primary.into());
        self.previous_encryption_secret = previous;
        self
    }

    pub(super) async fn load_saved_meraki(
        &self,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        primary_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> Result<Option<(String, Map<String, Value>, Map<String, Value>)>, DomainError> {
        let row = if let Some(pid) = project_id {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "NetworkControllerConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "NetworkControllerConnection"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .fetch_optional(&self.pool)
            .await
        }
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "Could not read saved network controller connection: {e}"
            ))
        })?;

        let Some(row) = row else {
            return Ok(None);
        };
        let provider: String = row.try_get("provider").unwrap_or_default();
        let cfg_val: Option<Value> = row.try_get("config").unwrap_or(None);
        let secrets_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
        let cfg = parse_optional_object(cfg_val.as_ref());
        let secrets = match secrets_raw.as_deref() {
            Some(raw) => decrypt_secrets_text(raw, primary_secret, previous_secret)?,
            None => Map::new(),
        };
        Ok(Some((provider, cfg, secrets)))
    }

    async fn resolve_meraki_test_inputs(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Result<(Map<String, Value>, Map<String, Value>), Value>, DomainError> {
        let primary_secret = ctx
            .encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.encryption_secret.as_deref());
        let previous_secret = ctx
            .previous_encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.previous_encryption_secret.as_deref());
        let scoped_project_id = ctx
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| Uuid::parse_str(s).ok());

        let incoming_config = parse_optional_object(payload.get("config"));
        let incoming_secrets = parse_optional_object(payload.get("secrets"));

        let Some(cid_raw) = payload.get("connectionId").and_then(Value::as_str) else {
            return Ok(Ok((incoming_config, incoming_secrets)));
        };

        let cid = Uuid::parse_str(cid_raw.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let Some((_provider, stored_cfg, stored_secrets)) = self
            .load_saved_meraki(cid, scoped_project_id, primary_secret, previous_secret)
            .await?
        else {
            return Err(DomainError::NotFound(
                "Network controller connection not found.".to_string(),
            ));
        };
        // Refuse changing organizationId or region on a saved connection.
        let stored_org = str_field(&stored_cfg, "organizationId");
        let incoming_org = str_field(&incoming_config, "organizationId");
        if !incoming_org.is_empty() && !stored_org.is_empty() && incoming_org != stored_org {
            return Ok(Err(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": MERAKI_SAVED_SCOPE_CHANGED_MESSAGE,
                "organizations": [],
                "durationMs": 0,
            })));
        }
        let stored_region = meraki_region_spec(str_field(&stored_cfg, "region"))
            .map(|r| r.key)
            .unwrap_or("global");
        let incoming_region_raw = str_field(&incoming_config, "region");
        if !incoming_region_raw.is_empty() {
            let Some(incoming_region) = meraki_region_spec(incoming_region_raw) else {
                return Ok(Err(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": format!("Unsupported Meraki dashboard region \"{incoming_region_raw}\"."),
                    "organizations": [],
                    "durationMs": 0,
                })));
            };
            if incoming_region.key != stored_region {
                return Ok(Err(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": MERAKI_SAVED_SCOPE_CHANGED_MESSAGE,
                    "organizations": [],
                    "durationMs": 0,
                })));
            }
        }
        Ok(Ok((
            merge_settings_map(&stored_cfg, &incoming_config),
            merge_secrets_map(&stored_secrets, &incoming_secrets),
        )))
    }
}

/// `remediationFor`.
fn remediation_of(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Authentication => COPY_THE_KEY_AGAIN,
        FailureKind::Permission | FailureKind::Settings => TURN_ON_API_ACCESS,
        FailureKind::RateLimited => TRY_AGAIN_IN_A_MINUTE,
        FailureKind::Unavailable | FailureKind::Other => OPEN_THE_WAY_TO_MERAKI,
    }
}

/// "1 network", "2 networks", "3000 or more networks".
fn counted(list: &MerakiList, one: &str) -> String {
    let count = list.items.len();
    let more = if list.is_truncated { " or more" } else { "" };
    let many = if count == 1 { "" } else { "s" };
    format!("{count}{more} {one}{many}")
}

/// One test of a connection (`MerakiConnector.testConnection`): what its answer has found so
/// far.
struct MerakiTest {
    started: Instant,
    /// The organizations that the key reads.
    organizations: Vec<Value>,
    /// The one whose networks and appliances are read.
    organization_id: Option<String>,
}

impl MerakiTest {
    /// Asks for the organizations that the key reads, and for the networks and the appliances of
    /// the one picked, or of the only one.
    async fn run(mut self, client: &mut MerakiClient, dashboard_host: &str, picked: &str) -> Value {
        let list = match client
            .get_all("/organizations", "list of organizations", 1)
            .await
        {
            Ok(list) => list,
            Err(ListError::Provider(failure)) if failure.kind == FailureKind::Authentication => {
                let message =
                    format!("The Meraki dashboard ({dashboard_host}) did not accept this API key.");
                return self.failed(failure.kind, &message, COPY_THE_KEY_AGAIN);
            }
            Err(stop) => return self.stopped(stop, client.was_rate_limited()),
        };
        let organizations = read_organizations(&list.items);
        self.organizations = organizations
            .iter()
            .take(MAX_MERAKI_ORGS_LISTED)
            .map(|organization| json!({ "id": organization.id, "name": organization.name }))
            .collect();

        let named = organizations
            .iter()
            .find(|organization| organization.id == picked);
        let organization = match (named, organizations.as_slice()) {
            (Some(organization), _) => organization,
            (None, []) => {
                return self.failed(
                    FailureKind::Permission,
                    "This API key can read no Meraki organization.",
                    USE_AN_ADMINISTRATOR_S_KEY,
                );
            }
            (None, _) if !picked.is_empty() => {
                return self.failed(
                    FailureKind::Permission,
                    &format!("This API key cannot read the organization {picked}."),
                    TURN_ON_API_ACCESS,
                );
            }
            (None, [only]) => only,
            (None, several) => {
                let message = format!(
                    "The key reads {} organizations. Pick the one to read.",
                    several.len()
                );
                return self.answer("pass", &message, []);
            }
        };
        self.organization_id = Some(organization.id.clone());
        if !organization.is_api_on {
            return self.failed(
                FailureKind::Permission,
                &format!("API access is turned off for {}.", organization.name),
                TURN_ON_API_ACCESS,
            );
        }
        match Self::lists_of(client, organization).await {
            Ok((networks, appliances)) => self.read(&organization.name, &networks, &appliances),
            Err(stop) => self.stopped(stop, client.was_rate_limited()),
        }
    }

    /// The organization's networks and its appliances, a few pages of each at most.
    async fn lists_of(
        client: &mut MerakiClient,
        organization: &ListedOrganization,
    ) -> Result<(MerakiList, MerakiList), ListError> {
        let path = format!("/organizations/{}", encode(&organization.id));
        let page_size = LIST_PAGE_SIZE.to_string();
        let networks = query(&[("perPage", &page_size)]);
        let networks = client
            .get_all(
                &format!("{path}/networks{networks}"),
                "list of networks",
                TEST_PAGES,
            )
            .await?;
        let appliances = query(&[("perPage", &page_size), ("productTypes[]", "appliance")]);
        let appliances = client
            .get_all(
                &format!("{path}/devices{appliances}"),
                "list of appliances",
                TEST_PAGES,
            )
            .await?;
        Ok((networks, appliances))
    }

    /// What the key reads in the organization.
    fn read(self, name: &str, networks: &MerakiList, appliances: &MerakiList) -> Value {
        let (status, message) = match (networks.items.len(), appliances.items.len()) {
            (0, _) => (
                "warn",
                format!("{name} has no networks yet: there is no traffic to read."),
            ),
            (_, 0) => (
                "warn",
                format!(
                    "Reads {} in {name}. It has no MX or Z appliance, so there is no uplink usage: only applications and clients are shown.",
                    counted(networks, "network")
                ),
            ),
            _ => (
                "pass",
                format!(
                    "Reads {} and {} in {name}.",
                    counted(networks, "network"),
                    counted(appliances, "appliance")
                ),
            ),
        };
        let counts = [
            ("networkCount", json!(networks.items.len())),
            ("applianceCount", json!(appliances.items.len())),
        ];
        self.answer(status, &message, counts)
    }

    /// Why Meraki did not answer. A test that ran out of requests or time met a busy Meraki, or a
    /// slow one.
    fn stopped(self, stop: ListError, was_rate_limited: bool) -> Value {
        let failure = match stop {
            ListError::Provider(failure) => failure,
            ListError::BudgetSpent if was_rate_limited => MerakiFailure::new(
                FailureKind::RateLimited,
                "Meraki asked OneUptime to slow down: the organization's API budget is in use by other applications too.",
            ),
            ListError::BudgetSpent => MerakiFailure::new(
                FailureKind::Unavailable,
                "Meraki took too long to answer.",
            ),
        };
        self.failed(failure.kind, &failure.message, remediation_of(failure.kind))
    }

    fn failed(self, kind: FailureKind, message: &str, remediation: &str) -> Value {
        let why = [
            ("failureKind", json!(kind.as_str())),
            ("remediation", json!(remediation)),
        ];
        self.answer("fail", message, why)
    }

    /// The answer (`NetworkControllerTestResult`), with `rest` beside what each one has.
    fn answer<const N: usize>(
        self,
        status: &str,
        message: &str,
        rest: [(&str, Value); N],
    ) -> Value {
        let mut answer = Map::new();
        for (name, value) in [
            ("provider", json!("meraki")),
            ("status", json!(status)),
            ("message", json!(message)),
            ("organizations", Value::Array(self.organizations)),
            ("durationMs", json!(elapsed_ms(self.started))),
        ]
        .into_iter()
        .chain(self.organization_id.map(|id| ("organizationId", json!(id))))
        .chain(rest)
        {
            answer.insert(name.to_string(), value);
        }
        Value::Object(answer)
    }
}

#[async_trait]
impl ControllerProber for LiveControllerProber {
    async fn test_connection(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError> {
        let started = Instant::now();
        let (merged_config, merged_secrets) =
            match self.resolve_meraki_test_inputs(ctx, payload).await? {
                Ok(pair) => pair,
                Err(early_response) => return Ok(early_response),
            };

        let raw_provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("meraki");
        if !raw_provider.is_empty() && !raw_provider.eq_ignore_ascii_case("meraki") {
            return Ok(json!({
                "provider": raw_provider.to_ascii_lowercase(),
                "status": "fail",
                "failureKind": "settings",
                "message": "Only Cisco Meraki connections are supported.",
                "organizations": [],
                "durationMs": 0,
            }));
        }

        let region_raw = str_field(&merged_config, "region");
        let Some(region_spec) = meraki_region_spec(region_raw) else {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": format!("Unsupported Meraki dashboard region \"{region_raw}\"."),
                "organizations": [],
                "durationMs": 0,
            }));
        };

        let api_key = str_field(&merged_secrets, "apiKey").to_string();
        let api_key = if api_key.is_empty() {
            payload
                .get("apiKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        } else {
            api_key
        };

        if api_key.is_empty() {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": "Meraki API key is required.",
                "organizations": [],
                "durationMs": 0,
            }));
        }

        let test = MerakiTest {
            started,
            organizations: Vec::new(),
            organization_id: None,
        };
        let endpoint = self
            .meraki
            .clone()
            .unwrap_or_else(|| MerakiEndpoint::of_region(region_spec.key));
        let mut client = match MerakiClient::new(endpoint, &api_key, TEST_BUDGET) {
            Ok(client) => client.with_request_timeout(PROBE_TIMEOUT),
            Err(stop) => return Ok(test.stopped(stop, false)),
        };
        Ok(test
            .run(
                &mut client,
                region_spec.dashboard_host,
                str_field(&merged_config, "organizationId"),
            )
            .await)
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(connection_id.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let enabled: Option<bool> = sqlx::query_scalar(
            r#"SELECT "isEnabled"
               FROM "NetworkControllerConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "Could not read network controller connection: {e}"
            ))
        })?;

        match enabled {
            None => {
                return Err(DomainError::NotFound(
                    "Network controller connection not found.".to_string(),
                ));
            }
            Some(false) => {
                return Err(DomainError::BadData(
                    CONNECTION_DISABLED_MESSAGE.to_string(),
                ));
            }
            Some(true) => {}
        }

        let queue = PgJobQueue::new(self.pool.clone());
        let job = connection_read_job(
            NETWORK_CONTROLLER_READ_QUEUE,
            "networkControllerConnectionId",
            connection_id,
            project_id,
        );
        let job_id = queue.enqueue(&job).await.map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not queue network controller read: {e}"))
        })?;
        Ok(json!({
            "queued": true,
            "connectionId": connection_id,
            "jobId": job_id,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use axum::Router;
    use parking_lot::Mutex;
    use tokio::net::TcpListener;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const ORGANIZATIONS: &str = "/api/v1/organizations";

    /// A Meraki of a test's own, and what it was asked.
    struct FakeMeraki {
        origin: String,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl FakeMeraki {
        /// `answers` is given what is asked, and how often it was asked before.
        async fn answering(
            answers: impl Fn(&str, usize) -> Response + Clone + Send + Sync + 'static,
        ) -> TestResult<Self> {
            let asked: Arc<Mutex<Vec<String>>> = Arc::default();
            let heard = Arc::clone(&asked);
            let app = Router::new().fallback(move |uri: Uri| {
                let path = uri.to_string();
                let mut heard = heard.lock();
                let before = heard.iter().filter(|other| **other == path).count();
                let answer = answers(&path, before);
                heard.push(path);
                async move { answer }
            });
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let origin = format!("http://{}", listener.local_addr()?);
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            Ok(Self { origin, asked })
        }

        /// Tests a new connection to this organization, or to none.
        async fn tested(&self, organization: &str) -> TestResult<Value> {
            test_at(&self.origin, organization).await
        }
    }

    /// No connection is saved, so nothing is read from the database.
    async fn test_at(origin: &str, organization: &str) -> TestResult<Value> {
        let no_database = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/none")?;
        let new_connection = json!({
            "config": { "region": "canada", "organizationId": organization },
            "secrets": { "apiKey": "0123456789abcdef0123456789abcdef01234567" },
        });
        Ok(LiveControllerProber::with_meraki_at(no_database, origin)
            .test_connection(&ConnectionTestContext::default(), &new_connection)
            .await?)
    }

    fn list(items: Value) -> Response {
        items.to_string().into_response()
    }

    fn refused(status: u16, reason: &str) -> Response {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT);
        (status, json!({ "errors": [reason] }).to_string()).into_response()
    }

    fn busy(retry_after: &'static str) -> Response {
        ([("retry-after", retry_after)], refused(429, "Too busy.")).into_response()
    }

    /// The organization 101, Acme, with two networks and one appliance.
    fn acme(path: &str) -> Response {
        list(match path {
            ORGANIZATIONS => json!([{ "id": "101", "name": "Acme", "api": { "enabled": true } }]),
            path if path.contains("/101/networks?") => json!([{ "id": "N_1" }, { "id": "N_2" }]),
            path if path.contains("/101/devices?") => json!([{ "serial": "Q2XX-1" }]),
            _ => json!([]),
        })
    }

    #[tokio::test]
    async fn a_test_waits_for_a_busy_meraki_and_tries_a_server_error_again() -> TestResult {
        let busy_once = FakeMeraki::answering(|path, before| match before {
            0 => busy("0"),
            _ => acme(path),
        })
        .await?;
        let broken_once = FakeMeraki::answering(|path, before| match (path, before) {
            (ORGANIZATIONS, 0) => refused(502, "Bad gateway."),
            _ => acme(path),
        })
        .await?;
        for (meraki, requests) in [(busy_once, 6), (broken_once, 4)] {
            let answer = meraki.tested("").await?;
            assert_eq!(answer["status"], "pass", "{answer}");
            assert_eq!(
                answer["message"],
                "Reads 2 networks and 1 appliance in Acme."
            );
            assert_eq!(answer["organizationId"], "101");
            assert_eq!(answer["networkCount"], 2);
            assert_eq!(answer["applianceCount"], 1);
            assert_eq!(meraki.asked.lock().len(), requests);
        }
        Ok(())
    }

    /// The key is right when Meraki knows it and does not let it in: a new copy does not help.
    #[tokio::test]
    async fn a_key_without_access_is_not_called_a_wrong_key() -> TestResult {
        let closed =
            FakeMeraki::answering(|_, _| refused(403, "This address is not allowed.")).await?;
        let answer = closed.tested("101").await?;
        assert_eq!(answer["status"], "fail");
        assert_eq!(answer["failureKind"], "permission", "{answer}");
        assert_eq!(
            answer["message"],
            "Meraki answered the list of organizations with HTTP 403: This address is not allowed."
        );
        assert_eq!(answer["remediation"], TURN_ON_API_ACCESS);

        let unknown = FakeMeraki::answering(|_, _| refused(401, "Invalid API key")).await?;
        let answer = unknown.tested("101").await?;
        assert_eq!(answer["status"], "fail");
        assert_eq!(answer["failureKind"], "authentication", "{answer}");
        assert_eq!(
            answer["message"],
            "The Meraki dashboard (dashboard.meraki.ca) did not accept this API key."
        );
        assert_eq!(answer["remediation"], COPY_THE_KEY_AGAIN);
        Ok(())
    }

    #[tokio::test]
    async fn each_failure_says_what_meraki_said_and_what_to_do() -> TestResult {
        let cases = [
            (
                ORGANIZATIONS,
                404,
                "settings",
                "list of organizations",
                TURN_ON_API_ACCESS,
            ),
            (
                "networks",
                403,
                "permission",
                "list of networks",
                TURN_ON_API_ACCESS,
            ),
            (
                "networks",
                401,
                "authentication",
                "list of networks",
                COPY_THE_KEY_AGAIN,
            ),
            (
                "devices",
                400,
                "other",
                "list of appliances",
                OPEN_THE_WAY_TO_MERAKI,
            ),
            (
                "devices",
                500,
                "unavailable",
                "list of appliances",
                OPEN_THE_WAY_TO_MERAKI,
            ),
        ];
        for (asked, status, kind, step, remediation) in cases {
            let meraki = FakeMeraki::answering(move |path, _| {
                if path.contains(asked) {
                    refused(status, "Meraki's own reason.")
                } else {
                    acme(path)
                }
            })
            .await?;
            let answer = meraki.tested("101").await?;
            assert_eq!(answer["status"], "fail");
            assert_eq!(answer["failureKind"], kind, "{answer}");
            assert_eq!(
                answer["message"],
                format!("Meraki answered the {step} with HTTP {status}: Meraki's own reason.")
            );
            assert_eq!(answer["remediation"], remediation);
            if asked != ORGANIZATIONS {
                assert_eq!(answer["organizationId"], "101");
                assert_eq!(
                    answer["organizations"],
                    json!([{ "id": "101", "name": "Acme" }])
                );
            }
        }

        // The wait that Meraki asks for is longer than any, or than a test may take.
        for wait in ["3600", "55"] {
            let meraki = FakeMeraki::answering(move |_, _| busy(wait)).await?;
            let answer = meraki.tested("").await?;
            assert_eq!(answer["failureKind"], "rate-limited", "{answer}");
            assert_eq!(answer["remediation"], TRY_AGAIN_IN_A_MINUTE);
            let message = answer["message"].as_str().unwrap_or("");
            assert!(
                message.starts_with("Meraki asked OneUptime to slow down"),
                "{message}"
            );
        }

        // Nobody listens.
        let nobody = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
        let answer = test_at(&format!("http://{nobody}"), "").await?;
        assert_eq!(answer["failureKind"], "unavailable", "{answer}");
        assert_eq!(answer["remediation"], OPEN_THE_WAY_TO_MERAKI);
        Ok(())
    }

    #[tokio::test]
    async fn a_test_says_what_the_key_reads() -> TestResult {
        let meraki = FakeMeraki::answering(|path, _| match path {
            ORGANIZATIONS => list(json!([
                { "id": "101", "name": "Acme" },
                { "id": "102", "name": "No appliance", "api": { "enabled": true } },
                { "id": "103", "name": "Empty" },
                { "id": "104", "name": "Closed", "api": { "enabled": false } },
            ])),
            path if path.contains("/102/networks?") => list(json!([{ "id": "N_1" }])),
            path => acme(path),
        })
        .await?;
        let cases = [
            ("101", "pass", "Reads 2 networks and 1 appliance in Acme."),
            (
                "102",
                "warn",
                "Reads 1 network in No appliance. It has no MX or Z appliance, so there is no uplink usage: only applications and clients are shown.",
            ),
            (
                "103",
                "warn",
                "Empty has no networks yet: there is no traffic to read.",
            ),
            ("104", "fail", "API access is turned off for Closed."),
            ("999", "fail", "This API key cannot read the organization 999."),
            (
                "",
                "pass",
                "The key reads 4 organizations. Pick the one to read.",
            ),
        ];
        for (organization, status, message) in cases {
            let answer = meraki.tested(organization).await?;
            assert_eq!(answer["status"], status, "{answer}");
            assert_eq!(answer["message"], message);
            assert_eq!(answer["organizations"].as_array().map(Vec::len), Some(4));
            if status == "fail" {
                assert_eq!(answer["failureKind"], "permission");
                assert_eq!(answer["remediation"], TURN_ON_API_ACCESS);
            } else {
                assert_eq!(answer.get("failureKind"), None);
            }
        }

        let nothing = FakeMeraki::answering(|_, _| list(json!([]))).await?;
        let answer = nothing.tested("").await?;
        assert_eq!(answer["status"], "fail");
        assert_eq!(answer["failureKind"], "permission");
        assert_eq!(
            answer["message"],
            "This API key can read no Meraki organization."
        );
        assert_eq!(answer["remediation"], USE_AN_ADMINISTRATOR_S_KEY);
        Ok(())
    }

    /// The networks are behind a redirect, and have a next page after each one.
    #[tokio::test]
    async fn a_test_counts_three_pages_of_a_list_and_says_that_there_are_more() -> TestResult {
        let meraki = FakeMeraki::answering(|path, _| {
            if path.contains("/101/networks?") {
                let shard = [("location", "/api/v1/shard?page=1")];
                return (StatusCode::TEMPORARY_REDIRECT, shard).into_response();
            }
            let Some(page) = path
                .strip_prefix("/api/v1/shard?page=")
                .and_then(|page| page.parse::<usize>().ok())
            else {
                return acme(path);
            };
            let next = format!("</api/v1/shard?page={}>; rel=next", page + 1);
            let networks = json!([{ "id": format!("N_{page}") }, { "id": format!("L_{page}") }]);
            ([("link", next)], list(networks)).into_response()
        })
        .await?;
        let answer = meraki.tested("101").await?;
        assert_eq!(answer["status"], "pass", "{answer}");
        assert_eq!(answer["networkCount"], 6);
        assert_eq!(
            answer["message"],
            "Reads 6 or more networks and 1 appliance in Acme."
        );
        assert!(!meraki
            .asked
            .lock()
            .iter()
            .any(|path| path.ends_with("page=4")));
        Ok(())
    }

    #[tokio::test]
    async fn live_clients_meraki_saved_inputs_and_scope_guard_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'MerakiSave', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ms-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkControllerConnection" (
                   "_id", "projectId", "name", "provider", "config", "secrets", "isEnabled",
                   "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, 'Saved Meraki', 'meraki',
                   '{"organizationId":"org-1","region":"global"}'::jsonb,
                   '{"apiKey":"mk-saved"}'::jsonb, TRUE, NOW(), NOW(), 1
               )"#,
        )
        .bind(cid)
        .bind(pid)
        .execute(&pool)
        .await?;

        let client =
            LiveControllerProber::new(pool.clone()).with_encryption_secrets("test-sec", None);

        // 1. load_saved_meraki: with project_id, without project_id, missing
        assert!(client
            .load_saved_meraki(cid, Some(pid), None, None)
            .await?
            .is_some());
        assert!(client
            .load_saved_meraki(cid, None, None, None)
            .await?
            .is_some());
        assert!(client
            .load_saved_meraki(Uuid::new_v4(), Some(pid), None, None)
            .await?
            .is_none());

        let ctx = ConnectionTestContext {
            project_id: Some(pid.to_string()),
            ..ConnectionTestContext::default()
        };

        // 2. Bad UUID & NotFound
        assert!(client
            .resolve_meraki_test_inputs(&ctx, &json!({"connectionId": "bad-uuid"}))
            .await
            .is_err());
        assert!(client
            .resolve_meraki_test_inputs(&ctx, &json!({"connectionId": Uuid::new_v4().to_string()}))
            .await
            .is_err());

        // 3. Changing organizationId, unsupported region, changing region -> Ok(Err(fail json))
        let changed_org = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"organizationId": "org-2"}}),
            )
            .await?;
        assert!(changed_org.is_err());
        let bad_region = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"region": "mars"}}),
            )
            .await?;
        assert!(bad_region.is_err());
        let changed_region = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"region": "china"}}),
            )
            .await?;
        assert!(changed_region.is_err());

        // 4. Same org + same region merges cleanly
        let ok = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"organizationId": "org-1", "region": "global"}}),
            )
            .await?;
        assert!(ok.is_ok());

        // 5. load_saved_meraki without project_id + read_now (bad ids, missing, enabled, disabled)
        assert!(client
            .load_saved_meraki(cid, None, None, None)
            .await?
            .is_some());
        assert!(client.read_now("bad-pid", &cid.to_string()).await.is_err());
        assert!(client.read_now(&pid.to_string(), "bad-cid").await.is_err());
        assert!(client
            .read_now(&pid.to_string(), &Uuid::new_v4().to_string())
            .await
            .is_err());
        let queued = client.read_now(&pid.to_string(), &cid.to_string()).await?;
        assert_eq!(queued["queued"], true);
        sqlx::query(
            r#"UPDATE "NetworkControllerConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#,
        )
        .bind(cid)
        .execute(&pool)
        .await?;
        assert!(client
            .read_now(&pid.to_string(), &cid.to_string())
            .await
            .is_err());

        // 6. Closed pool returns ServiceUnavailable cleanly
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let closed_client = LiveControllerProber::new(closed);
        assert!(closed_client
            .load_saved_meraki(cid, None, None, None)
            .await
            .is_err());
        assert!(closed_client
            .read_now(&pid.to_string(), &cid.to_string())
            .await
            .is_err());
        Ok(())
    }
}
