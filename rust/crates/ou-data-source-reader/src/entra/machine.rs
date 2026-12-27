//! The identity that a machine has in Microsoft Entra ID without a credential of its data source:
//! the app that its environment names, the app of a workload in a cluster, or the managed identity
//! that Azure gives the machine.

use super::{read_token, EntraClient, EntraCredential, EntraToken};
use crate::http::{as_sentence, message_of, EngineError, MAX_PROVIDER_MESSAGE_LENGTH};
use http::Method;
use ou_config::{js, EnvSource};
use ou_security_connectors::transport::HttpRequest;
use std::time::Duration;
use url::Url;

/// Why OneUptime's own servers do not sign in as the machine they are.
pub const AS_THE_MACHINE: &str = "Active Directory Integrated and managed identity sign in as the machine that connects, so OneUptime's servers cannot use them. Use a user and password, a service principal's secret or an access token, or connect it through a probe.";

/// Where Azure gives a virtual machine the tokens of its managed identity.
const VIRTUAL_MACHINE_ENDPOINT: &str = "http://169.254.169.254/metadata/identity/oauth2/token";
/// Where it gives them to a container and to an app of App Service, as their environment says.
const ENDPOINT_OF_AN_APP: &str = "IDENTITY_ENDPOINT";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The hosts at which a machine whose environment is `env` asks who it is. They are its own, so
/// that the check of where a data source may be does not let them through.
pub fn hosts_of_the_machine(env: &EnvSource) -> Vec<String> {
    let of_an_app = env.get_non_empty(ENDPOINT_OF_AN_APP);
    [Some(VIRTUAL_MACHINE_ENDPOINT.to_string()), of_an_app]
        .into_iter()
        .flatten()
        .filter_map(|endpoint| Some(Url::parse(&endpoint).ok()?.host_str()?.to_string()))
        .collect()
}

impl EntraClient {
    /// A token of the machine for `scope`: as the app `client_id`, or as its own.
    pub(crate) async fn token_of_the_machine(
        &self,
        client_id: Option<&str>,
        authority: &str,
        scope: &str,
    ) -> Result<EntraToken, EngineError> {
        let Some(env) = &self.machine else {
            return Err(EngineError::plain(AS_THE_MACHINE));
        };
        let tenant = env.get_non_empty("AZURE_TENANT_ID");
        let own = env.get_non_empty("AZURE_CLIENT_ID");
        let secret = env.get_non_empty("AZURE_CLIENT_SECRET");
        if let (Some(tenant), Some(own), Some(secret)) = (&tenant, &own, secret) {
            let app = EntraCredential::app(tenant, own, &secret);
            return self.token(&app, authority, scope).await;
        }
        let app = client_id.map(str::to_string).or(own);
        let workload = env.get_non_empty("AZURE_FEDERATED_TOKEN_FILE");
        if let (Some(tenant), Some(app), Some(file)) = (&tenant, &app, workload) {
            let assertion = tokio::fs::read_to_string(&file).await.map_err(|error| {
                EngineError::plain(format!(
                    "The file of AZURE_FEDERATED_TOKEN_FILE could not be read: {error}"
                ))
            })?;
            let app = EntraCredential::workload(tenant, app, assertion.trim());
            return self.token(&app, authority, scope).await;
        }
        self.managed_identity(env, app, scope.trim_end_matches("/.default"))
            .await
    }

    /// A token of the managed identity that Azure gives this machine.
    async fn managed_identity(
        &self,
        env: &EnvSource,
        client_id: Option<String>,
        resource: &str,
    ) -> Result<EntraToken, EngineError> {
        // A container or an app of App Service is told where to ask, and with which header.
        let told = env
            .get_non_empty(ENDPOINT_OF_AN_APP)
            .zip(env.get_non_empty("IDENTITY_HEADER"));
        let (endpoint, version, header, value) = match told {
            Some((endpoint, value)) => (endpoint, "2019-08-01", "X-IDENTITY-HEADER", value),
            None => (
                VIRTUAL_MACHINE_ENDPOINT.to_string(),
                "2018-02-01",
                "Metadata",
                "true".to_string(),
            ),
        };
        let mut url = Url::parse(&endpoint)
            .map_err(|_| EngineError::plain(format!("{ENDPOINT_OF_AN_APP} is not a URL.")))?;
        url.query_pairs_mut()
            .append_pair("api-version", version)
            .append_pair("resource", resource)
            .extend_pairs(client_id.map(|client_id| ("client_id", client_id)));
        let request = HttpRequest::new(Method::GET, url, REQUEST_TIMEOUT).header(header, value);
        let answer = self.transport.send(request).await.map_err(|error| {
            EngineError::plain(format!(
                "This machine has no managed identity of Azure to sign in with: {error}"
            ))
        })?;
        read_token(&answer).ok_or_else(|| {
            let said = js::substring(&message_of(&answer), MAX_PROVIDER_MESSAGE_LENGTH);
            EngineError::plain(format!(
                "This machine's managed identity gave no token ({}): {}",
                answer.status,
                as_sentence(&said)
            ))
        })
    }
}
