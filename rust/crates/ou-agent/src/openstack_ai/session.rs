//! The agent's calls to a cloud as one of its credentials sees it: the login to Keystone, the
//! token it keeps for the next commands, where the token's catalog says each service answers, and
//! the version of its API a service is asked for.

use super::answer::read_api_error_message;
use super::connection::{OpenStackConnection, OpenStackCredential, AI_OPENSTACK_CA_FILE_ENV};
use super::executor::text_of;
use super::{
    to_service_base_url, OpenStackApiService, MANILA_MICROVERSION, PLACEMENT_MICROVERSION,
    VOLUME_MICROVERSION, WANTED_COMPUTE_MICROVERSION,
};
use crate::direct_http::{
    direct_transport, encode_params, encode_path, DirectError, DirectRequest, DirectTransport,
    FailureKind, Trust,
};
use crate::resource_ai::ResourceAiConfig;
use crate::xcp_ng_ai::is_loopback_host;
use crate::xcp_ng_ai::json::shorten;
use chrono::{DateTime, TimeDelta, Utc};
use http::Method;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::time::Instant;
use url::Url;

/// How much of an answer is read.
pub(super) const MAX_OPENSTACK_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// How long a login may take.
const LOGIN_LIMIT: Duration = Duration::from_secs(30);

/// How long Nova may take to say which versions it speaks: after that it is asked without one.
const VERSION_LIMIT: Duration = Duration::from_secs(5);

/// How long before its end a kept token is not used any more.
const TOKEN_MARGIN: TimeDelta = TimeDelta::seconds(60);

/// What the agent knows of the clouds it has called, which lasts longer than a command.
#[derive(Default)]
pub(super) struct Kept {
    /// The token of each login, by its Keystone and its credential. A token lasts an hour or so: a
    /// login for every command is load that a Keystone in trouble can least afford.
    tokens: Mutex<HashMap<(String, OpenStackCredential), Arc<KeystoneToken>>>,
    /// Which versions each Nova speaks, by its address.
    compute_versions: Mutex<HashMap<String, ComputeVersion>>,
}

static KEPT: LazyLock<Arc<Kept>> = LazyLock::new(Arc::default);

/// How the agent calls a cloud: tests answer in its place.
pub(super) struct OpenStackRuntime {
    pub(super) transport: DirectTransport,
    pub(super) user_agent: String,
    pub(super) kept: Arc<Kept>,
}

impl OpenStackRuntime {
    pub(super) fn real(config: &ResourceAiConfig) -> Self {
        Self {
            transport: direct_transport(),
            user_agent: config.user_agent(),
            kept: Arc::clone(&KEPT),
        }
    }
}

/// The time a command has, or a part of it.
#[derive(Debug, Clone, Copy)]
pub(super) struct TimeLimit {
    pub(super) ends: Instant,
    /// All of it, as messages name it.
    pub(super) whole: Duration,
}

impl TimeLimit {
    pub(super) fn since(start: Instant, whole: Duration) -> Self {
        Self {
            ends: start + whole,
            whole,
        }
    }

    pub(super) fn left(self) -> Duration {
        self.ends.saturating_duration_since(Instant::now())
    }
}

/// Where the catalog says a service answers.
struct CatalogEndpoint {
    service_type: String,
    interface: String,
    region: Option<String>,
    url: String,
}

/// A token, and what Keystone said with it.
pub(super) struct KeystoneToken {
    id: String,
    /// One that does not say when it ends is kept until a service refuses it.
    expires_at: Option<DateTime<Utc>>,
    catalog: Vec<CatalogEndpoint>,
    pub(super) project_name: Option<String>,
    /// Its application credential may only make some calls.
    pub(super) has_access_rules: bool,
}

fn items_of<'v>(of: &'v Value, key: &str) -> &'v [Value] {
    of.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

impl KeystoneToken {
    /// What Keystone's answer to a login says of the token `id` (`parseKeystoneToken`).
    fn read(id: String, token: &Value) -> Self {
        let mut catalog = Vec::new();
        for service in items_of(token, "catalog") {
            for endpoint in items_of(service, "endpoints") {
                let Some(url) = text_of(endpoint, "url") else {
                    continue;
                };
                catalog.push(CatalogEndpoint {
                    service_type: text_of(service, "type").unwrap_or_default(),
                    interface: text_of(endpoint, "interface").unwrap_or_default(),
                    region: text_of(endpoint, "region_id").or_else(|| text_of(endpoint, "region")),
                    url,
                });
            }
        }
        let expires_at = text_of(token, "expires_at")
            .and_then(|end| DateTime::parse_from_rfc3339(&end).ok())
            .map(|end| end.to_utc());
        let project = token.get("project");
        let application = token.get("application_credential");
        Self {
            id,
            expires_at,
            catalog,
            project_name: project.and_then(|project| text_of(project, "name")),
            has_access_rules: application
                .is_some_and(|application| !items_of(application, "access_rules").is_empty()),
        }
    }

    fn is_good(&self) -> bool {
        self.expires_at
            .is_none_or(|end| end > Utc::now() + TOKEN_MARGIN)
    }

    /// Every region the catalog names.
    pub(super) fn regions(&self) -> BTreeSet<&str> {
        self.catalog
            .iter()
            .filter_map(|endpoint| endpoint.region.as_deref())
            .collect()
    }
}

/// The version of Nova's API to ask for, and the newest it speaks. Neither is known of a Nova
/// that does not say: it is asked for none, which every Nova answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ComputeVersion {
    pub(super) microversion: Option<String>,
    pub(super) newest: Option<String>,
}

/// A version such as `2.90`, to compare it.
fn version_numbers(version: &str) -> Option<(u32, u32)> {
    let (major, minor) = version.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

impl ComputeVersion {
    /// What Nova's own list of versions comes to (`chooseComputeMicroversion`).
    fn of(list: &Value) -> Self {
        let v2_1 = items_of(list, "versions")
            .iter()
            .find(|version| version.get("id").and_then(Value::as_str) == Some("v2.1"));
        let said = |key: &str| {
            let version = text_of(v2_1?, key)?;
            version_numbers(&version).is_some().then_some(version)
        };
        let Some(newest) = said("version") else {
            return Self::default();
        };
        let wanted = version_numbers(WANTED_COMPUTE_MICROVERSION);
        let microversion = if version_numbers(&newest) < wanted {
            newest.clone()
        } else {
            said("min_version")
                .filter(|oldest| version_numbers(oldest) > wanted)
                .unwrap_or_else(|| WANTED_COMPUTE_MICROVERSION.to_string())
        };
        Self {
            microversion: Some(microversion),
            newest: Some(newest),
        }
    }
}

/// The headers that name the version of its API a service is asked for: each in the words that
/// the service reads.
fn version_headers(
    service: OpenStackApiService,
    compute: Option<String>,
) -> Vec<(&'static str, String)> {
    let openstack = |version: String| ("OpenStack-API-Version", version);
    match service {
        OpenStackApiService::Compute => compute.map_or_else(Vec::new, |version| {
            vec![
                openstack(format!("compute {version}")),
                ("X-OpenStack-Nova-API-Version", version),
            ]
        }),
        OpenStackApiService::Volume => vec![openstack(format!("volume {VOLUME_MICROVERSION}"))],
        OpenStackApiService::Placement => {
            vec![openstack(format!("placement {PLACEMENT_MICROVERSION}"))]
        }
        OpenStackApiService::Sharev2 => vec![(
            "X-OpenStack-Manila-API-Version",
            MANILA_MICROVERSION.to_string(),
        )],
        _ => Vec::new(),
    }
}

/// What a login sends (`buildKeystoneAuthBody`): the one place a secret goes to.
pub(super) fn build_keystone_auth_body(credential: &OpenStackCredential) -> Value {
    let named = |id: &Option<String>, name: &Option<String>| match id {
        Some(id) => json!({ "id": id }),
        None => json!({ "name": name.as_deref().unwrap_or("Default") }),
    };
    match credential {
        OpenStackCredential::ApplicationCredential { id, secret } => json!({ "auth": {
            "identity": {
                "methods": ["application_credential"],
                "application_credential": { "id": id, "secret": secret },
            },
        } }),
        OpenStackCredential::Password {
            username,
            password,
            user_domain_name,
            user_domain_id,
            project_name,
            project_id,
            project_domain_name,
            project_domain_id,
        } => {
            let user = json!({
                "name": username,
                "domain": named(user_domain_id, user_domain_name),
                "password": password,
            });
            let mut auth = Map::from_iter([(
                "identity".to_string(),
                json!({ "methods": ["password"], "password": { "user": user } }),
            )]);
            let project = match (project_id, project_name) {
                (Some(id), _) => Some(json!({ "id": id })),
                (None, Some(name)) => Some(json!({
                    "name": name,
                    "domain": named(project_domain_id, project_domain_name),
                })),
                (None, None) => None,
            };
            if let Some(project) = project {
                auth.insert("scope".to_string(), json!({ "project": project }));
            }
            json!({ "auth": auth })
        }
    }
}

/// One call to a service.
pub(super) struct OpenStackServiceCall<'a> {
    pub(super) service: OpenStackApiService,
    pub(super) method: &'a str,
    pub(super) path: &'a str,
    pub(super) query: &'a BTreeMap<String, String>,
    pub(super) extra_headers: &'a BTreeMap<String, String>,
    /// The version of Nova's API that this call needs, where the newest will not do.
    pub(super) microversion: Option<&'a str>,
    pub(super) body: Option<&'a Value>,
}

/// What a service answered, and as whom it was asked.
pub(super) struct ServiceResponse {
    pub(super) status: u16,
    /// What the status line says after the number.
    pub(super) reason: String,
    pub(super) body_text: String,
    /// The answer was longer than the agent reads.
    pub(super) is_cut: bool,
    /// Where the credential comes from, as messages name it.
    pub(super) credential_source: String,
    /// The credential may only make some calls.
    pub(super) has_access_rules: bool,
    /// The region the service answered for, where the cloud names any.
    pub(super) region: Option<String>,
}

impl ServiceResponse {
    /// The answer, where it is whole and JSON.
    pub(super) fn json(&self) -> Option<Value> {
        let body = (!self.is_cut).then_some(&self.body_text)?;
        serde_json::from_str(body).ok()
    }
}

/// Why a call got no answer.
pub(super) struct NoAnswer {
    pub(super) message: String,
    /// Whether the request went out: the cloud may then have done what it asks.
    pub(super) may_have_been_sent: bool,
}

/// What stops a call before anything of it is sent.
impl From<String> for NoAnswer {
    fn from(message: String) -> Self {
        Self {
            message,
            may_have_been_sent: false,
        }
    }
}

/// A cloud, as one credential sees it.
pub(super) struct CloudSession<'a> {
    runtime: &'a OpenStackRuntime,
    connection: &'a OpenStackConnection,
    trust: Trust,
}

impl<'a> CloudSession<'a> {
    /// Nothing is sent yet, but the cloud's certificate authority is read.
    pub(super) fn new(
        runtime: &'a OpenStackRuntime,
        connection: &'a OpenStackConnection,
    ) -> Result<Self, String> {
        Ok(Self {
            runtime,
            connection,
            trust: connection.trust()?,
        })
    }

    /// Makes one call. A 401 to a token that was kept means that it ended, or that its access
    /// rules do not name the path, which reads the same: so one new login and one more try. A 401
    /// also means that nothing happened, so asking again does no harm to a change either.
    pub(super) async fn call(
        &self,
        call: &OpenStackServiceCall<'_>,
        time: TimeLimit,
    ) -> Result<ServiceResponse, NoAnswer> {
        if let Some(token) = self.kept_token() {
            let answer = self.send(&token, call, time).await?;
            if answer.status != 401 {
                return Ok(answer);
            }
            self.forget(&token);
        }
        let token = self.log_in(time).await?;
        self.send(&token, call, time).await
    }

    /// The token this credential has, kept from the last command or new.
    pub(super) async fn token(&self, time: TimeLimit) -> Result<Arc<KeystoneToken>, String> {
        match self.kept_token() {
            Some(token) => Ok(token),
            None => self.log_in(time).await,
        }
    }

    fn login_key(&self) -> (String, OpenStackCredential) {
        let connection = self.connection;
        (connection.auth_url.clone(), connection.credential.clone())
    }

    fn kept_token(&self) -> Option<Arc<KeystoneToken>> {
        let tokens = self.runtime.kept.tokens.lock();
        let token = tokens.get(&self.login_key())?;
        token.is_good().then(|| Arc::clone(token))
    }

    fn forget(&self, refused: &Arc<KeystoneToken>) {
        let mut tokens = self.runtime.kept.tokens.lock();
        tokens.retain(|_, token| !Arc::ptr_eq(token, refused));
    }

    /// A request with what every one carries. `None` for an address that is not http or https.
    fn request(&self, method: Method, address: &str, limit: Duration) -> Option<DirectRequest> {
        let url = Url::parse(address).ok()?;
        let mut request = DirectRequest::to(method, &url, self.trust.clone(), limit)?;
        request.headers = vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("User-Agent".to_string(), self.runtime.user_agent.clone()),
        ];
        request.max_response_bytes = MAX_OPENSTACK_RESPONSE_BYTES;
        Some(request)
    }

    /// Logs in to Keystone, and keeps the token (`login`).
    async fn log_in(&self, time: TimeLimit) -> Result<Arc<KeystoneToken>, String> {
        let connection = self.connection;
        let (keystone, source) = (&connection.auth_url, &connection.credential_source);
        let limit = time.left().min(LOGIN_LIMIT);
        let address = format!("{keystone}/auth/tokens");
        let mut request = self
            .request(Method::POST, &address, limit)
            .ok_or_else(|| format!("{keystone} is not an http or https address."))?;
        request
            .headers
            .push(("Content-Type".to_string(), "application/json".to_string()));
        request.body = Some(build_keystone_auth_body(&connection.credential).to_string());
        let answer = (self.runtime.transport)(request).await.map_err(|error| {
            let what = format!("the login to Keystone at {keystone}");
            self.describe_no_answer(&error, &what, &address, limit)
        })?;
        let body: Option<Value> = serde_json::from_str(&answer.body).ok();
        let said = body.as_ref().and_then(read_api_error_message);
        match answer.status {
            200..=299 => {}
            status @ 300..=399 => return Err(format!("Keystone at {keystone} answered the login with a redirect (HTTP {status}), which the agent never follows. Use the auth_url the cloud's clouds.yaml or openrc says.")),
            401 => return Err(format!("Keystone at {keystone} refused the credential in {source}. It is wrong, it has expired or been deleted, or its account lost its role on the project.")),
            403 => {
                let said = said.map_or_else(String::new, |said| format!(" It said \"{said}\"."));
                return Err(format!("Keystone at {keystone} would not log in the credential in {source}, and would not give it a token.{said}"));
            }
            status => {
                let said = said.map_or_else(String::new, |said| format!(": {said}"));
                return Err(format!("Keystone at {keystone} answered the login with HTTP {status}{said}. The agent reads nothing else of the cloud without a token."));
            }
        }
        let id = answer.header("x-subject-token").filter(|id| !id.is_empty());
        let token = body.as_ref().and_then(|body| body.get("token"));
        let (Some(id), Some(token)) = (id, token.filter(|token| token.is_object())) else {
            return Err(format!("{keystone} is not Keystone: it answered a login without a token. Use the auth_url the cloud's clouds.yaml or openrc says."));
        };
        let token = Arc::new(KeystoneToken::read(id.to_string(), token));
        let mut tokens = self.runtime.kept.tokens.lock();
        tokens.retain(|_, kept| kept.is_good());
        tokens.insert(self.login_key(), Arc::clone(&token));
        Ok(token)
    }

    /// The region a command is for: the one it names or the agent was set up with, else the
    /// catalog's first.
    pub(super) fn region_of<'t>(&'t self, token: &'t KeystoneToken) -> Option<&'t str> {
        let named = self.connection.region_name.as_deref();
        named.or_else(|| token.regions().first().copied())
    }

    /// Where `service` answers, under which its own paths live, or why that is not known. The
    /// interface asked for is the one used: an agent that was told internal is not sent anywhere
    /// else (`locate`).
    pub(super) fn locate(
        &self,
        token: &KeystoneToken,
        service: OpenStackApiService,
    ) -> Result<String, String> {
        let name = service.display_name();
        if token.catalog.is_empty() {
            return Err(format!("This credential's token has an empty catalog, so the agent does not know where {name} answers. A token scoped to a project lists the services: give the credential a project."));
        }
        let region = self.region_of(token);
        let interface = self.connection.endpoint_interface.as_str();
        let endpoint = service.catalog_types().iter().find_map(|service_type| {
            token.catalog.iter().find(|endpoint| {
                endpoint.service_type == *service_type
                    && endpoint.interface == interface
                    && (region.is_none() || endpoint.region.as_deref() == region)
            })
        });
        if let Some(endpoint) = endpoint {
            return Ok(to_service_base_url(service, &endpoint.url));
        }
        let Some(region) = region else {
            return Err(format!(
                "The cloud's catalog has no {interface} endpoint for {name}."
            ));
        };
        let regions: Vec<&str> = token.regions().into_iter().collect();
        let regions = if regions.is_empty() {
            "none".to_string()
        } else {
            regions.join(", ")
        };
        Err(format!("The cloud's catalog has no {interface} endpoint for {name} in region {region}. Regions in the catalog: {regions}. Name another with --os-region-name."))
    }

    /// Which versions the Nova at `base` speaks. It says so to anybody at its root, and is asked
    /// once; one that did not say is asked again by the next call (`readComputeVersion`).
    pub(super) async fn compute_version(&self, base: &str, time: TimeLimit) -> ComputeVersion {
        let versions = &self.runtime.kept.compute_versions;
        if let Some(known) = versions.lock().get(base) {
            return known.clone();
        }
        let root = base.rfind("/v2.1").map_or(base, |at| &base[..at]);
        let address = format!("{}/", root.trim_end_matches('/'));
        let limit = time.left().min(VERSION_LIMIT);
        let Some(request) = self.request(Method::GET, &address, limit) else {
            return ComputeVersion::default();
        };
        let Ok(answer) = (self.runtime.transport)(request).await else {
            return ComputeVersion::default();
        };
        // A list of versions can come with 300 Multiple Choices.
        let is_answer = matches!(answer.status, 200..=300) && !answer.truncated;
        let list = is_answer.then(|| serde_json::from_str::<Value>(&answer.body).ok());
        let Some(list) = list.flatten() else {
            return ComputeVersion::default();
        };
        let version = ComputeVersion::of(&list);
        versions.lock().insert(base.to_string(), version.clone());
        version
    }

    /// Sends one call with `token`.
    async fn send(
        &self,
        token: &KeystoneToken,
        call: &OpenStackServiceCall<'_>,
        time: TimeLimit,
    ) -> Result<ServiceResponse, NoAnswer> {
        let service = call.service.display_name();
        let what = format!("{service}'s {} {}", call.method, call.path);
        let base = self.locate(token, call.service)?;
        let compute = match call.microversion {
            Some(version) => Some(version.to_string()),
            None if call.service == OpenStackApiService::Compute => {
                self.compute_version(&base, time).await.microversion
            }
            None => None,
        };
        let (left, whole) = (time.left(), time.whole.as_millis());
        if left.is_zero() {
            return Err(NoAnswer::from(format!("Killed (timeout {whole}ms): no time was left for {what}, so the agent did not send it.")));
        }
        let method = Method::from_bytes(call.method.as_bytes())
            .map_err(|err| format!("The agent cannot send {what}: {err}."))?;
        let mut request = self.request(method, &base, left).ok_or_else(|| {
            format!("The cloud's catalog names {service} at a URL that is not http or https, so the agent sends it nothing.")
        })?;
        request.path = format!(
            "{}{}",
            request.path.trim_end_matches('/'),
            encode_path(call.path)
        );
        if !call.query.is_empty() {
            request.path = format!("{}?{}", request.path, encode_params(call.query.iter()));
        }
        let mut headers = version_headers(call.service, compute);
        headers.push(("X-Auth-Token", token.id.clone()));
        if let Some(body) = call.body {
            headers.push(("Content-Type", "application/json".to_string()));
            request.body = Some(body.to_string());
        }
        let headers = headers
            .into_iter()
            .map(|(name, value)| (name.to_string(), value));
        let extra = call.extra_headers.iter();
        let extra = extra.map(|(name, value)| (name.clone(), value.clone()));
        request.headers.extend(headers.chain(extra));
        let answer = (self.runtime.transport)(request)
            .await
            .map_err(|error| NoAnswer {
                message: self.describe_no_answer(&error, &what, &base, time.whole),
                may_have_been_sent: error.may_have_been_sent(),
            })?;
        Ok(ServiceResponse {
            status: answer.status,
            reason: answer.reason,
            body_text: answer.body,
            is_cut: answer.truncated,
            credential_source: self.connection.credential_source.clone(),
            has_access_rules: token.has_access_rules,
            region: self.region_of(token).map(str::to_string),
        })
    }

    /// Why `what`, asked at `address`, got no answer (`describeTransportProblem`).
    fn describe_no_answer(
        &self,
        error: &DirectError,
        what: &str,
        address: &str,
        limit: Duration,
    ) -> String {
        let host = Url::parse(address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        let code = error
            .code
            .map_or_else(String::new, |code| format!(" ({code})"));
        let why = shorten(&error.message);
        match error.kind {
            FailureKind::Tls => {
                let advice = self.describe_tls_advice(error, &host);
                format!("The TLS handshake for {what} failed{code}: {why}.{advice}")
            }
            FailureKind::Connect | FailureKind::ConnectTimeout => {
                let detail = match error.code {
                    Some("ECONNREFUSED") => {
                        "nothing is listening there (connection refused)".to_string()
                    }
                    Some("ENOTFOUND" | "EAI_AGAIN") => {
                        format!("the name \"{host}\" does not resolve{code}")
                    }
                    Some("EHOSTUNREACH" | "ENETUNREACH") => {
                        format!("there is no route to it{code}")
                    }
                    _ => format!("{why}{code}"),
                };
                let own_container = if is_loopback_host(&host) {
                    format!(" {host} is, inside the agent's container, the container itself.")
                } else {
                    String::new()
                };
                format!("Could not connect for {what}: {detail}. The agent needs a route to Keystone and to each service's endpoint.{own_container}")
            }
            FailureKind::Timeout => {
                let limit = limit.as_millis();
                format!("Killed (timeout {limit}ms): no answer for {what} in time.")
            }
            FailureKind::Reset => {
                format!("The connection closed before {what} was answered{code}.")
            }
        }
    }

    /// What to do about a TLS handshake with `host` that failed.
    fn describe_tls_advice(&self, error: &DirectError, host: &str) -> String {
        if error.code == Some("ERR_TLS_CERT_ALTNAME_INVALID") {
            return format!(" It is asked as {host}, and clouds.yaml and the cloud's catalog have to name an address that the certificate lists.");
        }
        match &self.connection.ca_file {
            Some(ca_file) => format!(" The certificate does not chain to the CA file {ca_file}."),
            None if self.connection.verify_tls => format!(" A cloud with its own certificate authority needs its CA: cacert in clouds.yaml (install.sh writes it), or {AI_OPENSTACK_CA_FILE_ENV}."),
            None => String::new(),
        }
    }
}

#[cfg(test)]
mod tests;
