//! External provider traits and in-memory reference implementations.

use super::*;

// ============================================================================
// External Provider Traits & Reference In-Memory Implementations
// ============================================================================

/// Outcome of a DNS TXT verification check.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsVerificationOutcome {
    /// Whether the expected DNS record was found.
    pub verified: bool,
    /// Observed DNS values.
    pub observed_records: Vec<String>,
    /// Human-readable message describing the check.
    pub message: String,
}

/// Pluggable DNS TXT verification service.
#[async_trait]
pub trait DomainVerifier: Send + Sync + std::fmt::Debug {
    /// Verifies that `domain` publishes TXT `token`.
    async fn verify_txt(
        &self,
        domain: &str,
        token: &str,
    ) -> Result<DnsVerificationOutcome, DomainError>;
}

/// In-memory `DomainVerifier` for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryDomainVerifier {
    /// Domains explicitly configured as failing verification.
    pub failing_domains: RwLock<HashSet<String>>,
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl DomainVerifier for InMemoryDomainVerifier {
    async fn verify_txt(
        &self,
        domain: &str,
        token: &str,
    ) -> Result<DnsVerificationOutcome, DomainError> {
        if self.failing_domains.read().contains(domain) {
            return Ok(DnsVerificationOutcome {
                verified: false,
                observed_records: Vec::new(),
                message: format!("TXT record for {domain} did not match."),
            });
        }
        Ok(DnsVerificationOutcome {
            verified: true,
            observed_records: vec![token.to_string()],
            message: format!("TXT record for {domain} verified."),
        })
    }
}

/// OneUptime AI's conversion of one query of an import to PromQL (Node's
/// `ImportQueryConversion`), for `MonitorAPI`'s `/import/convert-query-with-ai`.
#[async_trait]
pub trait AiQueryConverter: Send + Sync + std::fmt::Debug {
    /// Converts the query the import's preview sent in `body` (its `language`, `query` and
    /// `variableNames`) for `project_id`, asked by `user_id`; `is_for_monitor` for an alert
    /// rule's query. Answers `{ promQL, explanation }`.
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
        is_for_monitor: bool,
    ) -> Result<Value, DomainError>;
}

/// An in-memory `AiQueryConverter` for tests: it answers with the query it was sent, as it
/// was sent.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryAiQueryConverter;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl AiQueryConverter for InMemoryAiQueryConverter {
    async fn convert_query(
        &self,
        _project_id: &str,
        _user_id: Option<&str>,
        body: &Value,
        _is_for_monitor: bool,
    ) -> Result<Value, DomainError> {
        Ok(json!({
            "promQL": body.get("query").cloned().unwrap_or(Value::Null),
            "explanation": "The query as it was sent.",
        }))
    }
}

/// Pluggable probe notification dispatcher (monitor refreshes). A capture
/// asked to stop is not told: its probe reads `stopRequestedAt` when it next
/// asks, as Node's probes do.
#[async_trait]
pub trait ProbeNotifier: Send + Sync + std::fmt::Debug {
    /// Triggers an immediate monitor check refresh.
    async fn trigger_monitor_refresh(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Value, DomainError>;
}

/// In-memory `ProbeNotifier` for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryProbeNotifier;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ProbeNotifier for InMemoryProbeNotifier {
    async fn trigger_monitor_refresh(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Value, DomainError> {
        Ok(json!({
            "projectId": project_id,
            "monitorId": monitor_id,
            "refreshed": true,
        }))
    }
}

/// One GitHub App installation administered by an OAuth-authenticated GitHub user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubUserInstallation {
    pub installation_id: String,
    pub account_login: String,
    pub account_type: String,
}

/// One repository exposed by a GitHub App installation or webhook payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubInstallationRepository {
    pub organization_name: String,
    pub repository_name: String,
    pub full_name: String,
    /// What GitHub says it is, where somebody wrote that down.
    pub description: Option<String>,
    pub default_branch: String,
    pub html_url: String,
}

impl GitHubInstallationRepository {
    /// Its name in a project whose repositories have the names in `taken`, in lower case: its
    /// own, or with its organization's where that is taken, or numbered where both are (Node's
    /// `CodeRepositoryService.importRepositoriesFromInstallation`).
    pub(crate) fn name_beside(&self, taken: &HashSet<String>) -> String {
        let is_free = |name: &String| !taken.contains(&name.to_lowercase());
        [self.repository_name.clone(), self.full_name.clone()]
            .into_iter()
            .chain((2u32..).map(|number| format!("{} ({number})", self.full_name)))
            .find(is_free)
            .unwrap_or_else(|| self.full_name.clone())
    }
}

/// Connected `CodeRepository` row a GitHub deployment or release is recorded for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubCodeRepositoryRecord {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub organization_name: String,
    pub repository_name: String,
    pub main_branch_name: String,
    pub git_hub_app_installation_id: Option<String>,
}

/// Pluggable GitHub App installation client.
#[async_trait]
pub trait GitHubClient: Send + Sync + std::fmt::Debug {
    /// Lists GitHub installations available to `user_id` (legacy helper).
    async fn list_installation_choices(&self, user_id: &str) -> Result<Vec<Value>, DomainError>;

    /// Exchanges `oauth_code` for a user OAuth token and lists installations the user administers.
    async fn list_installations_for_oauth_code(
        &self,
        _oauth_code: &str,
    ) -> Result<Vec<GitHubUserInstallation>, DomainError> {
        Err(DomainError::ServiceUnavailable(
            "GitHub OAuth installation lookup is not wired on this server.".to_string(),
        ))
    }

    /// Exchanges `oauth_code` and verifies the user administers `installation_id`.
    async fn verify_user_controls_installation(
        &self,
        _oauth_code: &str,
        _installation_id: &str,
    ) -> Result<bool, DomainError> {
        Err(DomainError::ServiceUnavailable(
            "GitHub installation ownership verification is not wired on this server.".to_string(),
        ))
    }

    /// Lists every repository accessible to `installation_id`. A server with no GitHub App
    /// refuses: an empty list would read as "the installation reaches no repository".
    async fn list_installation_repositories(
        &self,
        _installation_id: &str,
    ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
        Err(DomainError::ServiceUnavailable(
            "Listing a GitHub installation's repositories is not wired on this server.".to_string(),
        ))
    }
}

/// A GitHub connection someone started (Node's `WorkspaceOAuthStateRecord`
/// for the GitHub flows): the project and the person, which the callback
/// reads back from here, never from the redirect, until it expires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubConnectStateRecord {
    pub project_id: String,
    pub user_id: String,
    pub expires_at_ms: i64,
}

/// In-memory `GitHubClient` for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryGitHubClient;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl GitHubClient for InMemoryGitHubClient {
    async fn list_installation_choices(&self, user_id: &str) -> Result<Vec<Value>, DomainError> {
        Ok(vec![json!({
            "installationId": "10042",
            "accountLogin": "acme-org",
            "requestedBy": user_id,
        })])
    }

    async fn list_installations_for_oauth_code(
        &self,
        oauth_code: &str,
    ) -> Result<Vec<GitHubUserInstallation>, DomainError> {
        match oauth_code {
            "fail-oauth" => Err(DomainError::Internal(
                "Simulated GitHub OAuth failure.".to_string(),
            )),
            "no-install" => Ok(Vec::new()),
            "multi-install" => Ok(vec![
                GitHubUserInstallation {
                    installation_id: "10042".to_string(),
                    account_login: "acme-org".to_string(),
                    account_type: "Organization".to_string(),
                },
                GitHubUserInstallation {
                    installation_id: "10043".to_string(),
                    account_login: "beta-org".to_string(),
                    account_type: "Organization".to_string(),
                },
            ]),
            _ => Ok(vec![GitHubUserInstallation {
                installation_id: "10042".to_string(),
                account_login: "acme-org".to_string(),
                account_type: "Organization".to_string(),
            }]),
        }
    }

    async fn verify_user_controls_installation(
        &self,
        oauth_code: &str,
        installation_id: &str,
    ) -> Result<bool, DomainError> {
        if oauth_code == "fail-oauth" {
            return Err(DomainError::Internal(
                "Simulated GitHub verification error.".to_string(),
            ));
        }
        Ok(oauth_code != "unverified-code" && installation_id != "99999")
    }

    async fn list_installation_repositories(
        &self,
        _installation_id: &str,
    ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
        Ok(vec![GitHubInstallationRepository {
            organization_name: "acme-org".to_string(),
            repository_name: "web-app".to_string(),
            full_name: "acme-org/web-app".to_string(),
            description: None,
            default_branch: "main".to_string(),
            html_url: "https://github.com/acme-org/web-app".to_string(),
        }])
    }
}

/// Server-side authorization and decryption context for connection-test handlers
/// (`#16139`): passed alongside user request JSON rather than smuggled through `_` keys.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ConnectionTestContext {
    /// Authenticated tenant project UUID.
    pub project_id: Option<String>,
    /// Primary installation encryption secret used to decrypt saved connection secrets.
    pub encryption_secret: Option<String>,
    /// Optional previous encryption secret during key rotation.
    pub previous_encryption_secret: Option<String>,
}

impl std::fmt::Debug for ConnectionTestContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionTestContext")
            .field("project_id", &self.project_id)
            .field(
                "encryption_secret",
                &self.encryption_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "previous_encryption_secret",
                &self
                    .previous_encryption_secret
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Pluggable network controller prober (Meraki / UniFi / Cisco Catalyst).
#[async_trait]
pub trait ControllerProber: Send + Sync + std::fmt::Debug {
    /// Tests credentials against a network controller using server-provided `ctx`.
    async fn test_connection(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError>;
    /// Reads current inventory from a network controller connection.
    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError>;
}

/// In-memory `ControllerProber` for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryControllerProber;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ControllerProber for InMemoryControllerProber {
    async fn test_connection(
        &self,
        _ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError> {
        let controller_type = payload
            .get("controllerType")
            .and_then(Value::as_str)
            .unwrap_or("meraki");
        Ok(json!({
            "ok": true,
            "controllerType": controller_type,
            "reachable": true,
        }))
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        Ok(json!({
            "projectId": project_id,
            "connectionId": connection_id,
            "devicesDiscovered": 4,
            "status": "ok",
        }))
    }
}

/// Pluggable cloud connection and Resource AI Agent client.
#[async_trait]
pub trait CloudConnectionClient: Send + Sync + std::fmt::Debug {
    /// Tests cloud account credentials using server-provided `ctx`.
    async fn test_connection(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError>;
    /// Triggers immediate sync for a cloud connection.
    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError>;
    /// Runs read-only diagnostic test commands through the Resource AI Agent
    /// of a resource of `project_id`. The client is told whose project the
    /// request is in, as `read_now` is, so it never tests a resource of
    /// another project for the caller.
    async fn run_ai_access_test(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Vec<Value>, DomainError>;
}

/// In-memory `CloudConnectionClient` for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryCloudConnectionClient;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl CloudConnectionClient for InMemoryCloudConnectionClient {
    async fn test_connection(
        &self,
        _ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError> {
        let provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("aws");
        Ok(json!({
            "ok": true,
            "provider": provider,
            "accountVerified": true,
        }))
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        Ok(json!({
            "projectId": project_id,
            "connectionId": connection_id,
            "resourcesSynced": 12,
        }))
    }

    async fn run_ai_access_test(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        Ok(vec![json!({
            "projectId": project_id,
            "resourceType": resource_type,
            "resourceId": resource_id,
            "command": "status-check",
            "exitCode": 0,
            "output": "ok",
        })])
    }
}
