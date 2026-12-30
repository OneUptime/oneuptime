//! A Microsoft Entra ID app registration signing in as itself (Node's `EntraTokenClient`): the
//! OAuth 2.0 client credentials grant the Microsoft connections read with. Azure OpenAI and
//! Microsoft Foundry read Azure Resource Manager with it.
//!
//! `POST https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token` with `grant_type`
//! `client_credentials`, the client's id and secret, and `scope` `<resource>/.default`. Azure
//! Government signs in at `login.microsoftonline.us`, with Resource Manager at
//! `management.usgovcloudapi.net`.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};

use super::error::{FailureKind, LlmProviderError};
use super::http::{encode_uri_component, post_form_json, Step};
use super::usage::{read_count, read_text};
use super::ConnectorTransport;

/// Where a Microsoft cloud signs in and is read (`MicrosoftCloudEndpoints`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudEndpoints {
    /// Microsoft Entra ID.
    pub login_base_url: &'static str,
    /// Azure Resource Manager.
    pub management_base_url: &'static str,
    /// Microsoft Graph.
    pub graph_base_url: &'static str,
}

/// A Microsoft cloud (`MicrosoftCloud`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicrosoftCloud {
    /// Azure.
    Public,
    /// Azure Government.
    UsGov,
}

impl MicrosoftCloud {
    /// The cloud a setting names, `public` when it names none (`resolveCloud`).
    ///
    /// # Errors
    ///
    /// Any other value, said for the form.
    pub fn resolve(value: &str) -> Result<Self, String> {
        let normalized = if value.trim().is_empty() {
            "public".to_string()
        } else {
            value.trim().to_lowercase()
        };
        match normalized.as_str() {
            "public" => Ok(Self::Public),
            "usgov" => Ok(Self::UsGov),
            other => Err(format!(
                "Cloud must be \"public\" or \"usgov\"; received \"{other}\"."
            )),
        }
    }

    /// Its endpoints (`MICROSOFT_CLOUD_ENDPOINTS`).
    pub const fn endpoints(self) -> CloudEndpoints {
        match self {
            Self::Public => CloudEndpoints {
                login_base_url: "https://login.microsoftonline.com",
                management_base_url: "https://management.azure.com",
                graph_base_url: "https://graph.microsoft.com",
            },
            Self::UsGov => CloudEndpoints {
                login_base_url: "https://login.microsoftonline.us",
                management_base_url: "https://management.usgovcloudapi.net",
                graph_base_url: "https://graph.microsoft.us",
            },
        }
    }
}

/// Whether `value` is a GUID such as `00000000-0000-0000-0000-000000000000` (`GUID_REGEX`).
pub fn is_guid(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    parts.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(length, part)| {
            part.len() == *length && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// Whether `value` is a verified domain such as `contoso.onmicrosoft.com`
/// (`TENANT_DOMAIN_REGEX`): two to eleven labels of letters, digits and inner hyphens, at most
/// 63 characters each.
fn is_tenant_domain(value: &str) -> bool {
    let labels: Vec<&str> = value.split('.').collect();
    let is_label = |label: &&str| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
    };
    (2..=11).contains(&labels.len()) && labels.iter().all(is_label)
}

/// `validateGuid`: `value` is a GUID, or the form is told what `label` must be.
///
/// # Errors
///
/// What the setting must be.
pub fn validate_guid(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty() || !is_guid(value.trim()) {
        return Err(format!(
            "{label} must be a GUID such as 00000000-0000-0000-0000-000000000000."
        ));
    }
    Ok(())
}

/// `validateTenantId`: the tenant's GUID or one of its verified domains.
///
/// # Errors
///
/// What the setting must be.
pub fn validate_tenant_id(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || (!is_guid(trimmed) && !is_tenant_domain(trimmed))
    {
        return Err("Directory (tenant) ID must be the tenant GUID or a verified domain such as contoso.onmicrosoft.com.".to_string());
    }
    Ok(())
}

/// A token is asked for again this long before Entra says it expires.
const TOKEN_EXPIRY_SKEW: chrono::Duration = chrono::Duration::seconds(60);

/// How long a token Entra gives no lifetime for is kept.
const DEFAULT_TOKEN_LIFETIME_SECONDS: f64 = 5.0 * 60.0;

/// An app registration's sign-in, with a token per resource kept until it expires.
pub struct EntraTokenClient<'a> {
    transport: &'a dyn ConnectorTransport,
    tenant_id: String,
    client_id: String,
    client_secret: String,
    cloud: MicrosoftCloud,
    provider_title: &'static str,
    timeout: Option<Duration>,
    tokens: HashMap<String, (String, DateTime<Utc>)>,
    /// The sign-ins made so far.
    pub requests: usize,
}

/// A client holds a secret and tokens: only where it signs in is printed.
impl std::fmt::Debug for EntraTokenClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntraTokenClient")
            .field("cloud", &self.cloud)
            .field("requests", &self.requests)
            .finish_non_exhaustive()
    }
}

impl<'a> EntraTokenClient<'a> {
    /// A client of the app registration `client_id` in `tenant_id`.
    ///
    /// # Errors
    ///
    /// A tenant, a client id or a secret that cannot sign in, said for the form.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        tenant_id: &str,
        client_id: &str,
        client_secret: &str,
        cloud: MicrosoftCloud,
        provider_title: &'static str,
        timeout: Option<Duration>,
    ) -> Result<Self, String> {
        validate_tenant_id(tenant_id)?;
        validate_guid(client_id, "Application (client) ID")?;
        if client_secret.is_empty() {
            return Err("Client secret is required.".to_string());
        }
        Ok(Self {
            transport,
            tenant_id: tenant_id.to_string(),
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
            cloud,
            provider_title,
            timeout,
            tokens: HashMap::new(),
            requests: 0,
        })
    }

    /// Where it signs in (`getTokenUrl`).
    pub fn token_url(&self) -> String {
        format!(
            "{}/{}/oauth2/v2.0/token",
            self.cloud.endpoints().login_base_url,
            encode_uri_component(self.tenant_id.trim())
        )
    }

    /// A token for one resource (`https://management.azure.com`), kept until it expires
    /// (`getAccessToken`).
    ///
    /// # Errors
    ///
    /// The sign-in's failure: a refused credential (Entra's 400 and 401) as an authentication
    /// failure.
    pub async fn access_token(&mut self, resource: &str) -> Result<String, LlmProviderError> {
        let now = Utc::now();
        if let Some((token, expires_at)) = self.tokens.get(resource) {
            if *expires_at - TOKEN_EXPIRY_SKEW > now {
                return Ok(token.clone());
            }
        }
        self.requests += 1;
        let secrets = [self.client_secret.clone()];
        let scope = format!("{resource}/.default");
        let client_id = self.client_id.trim().to_string();
        let body = post_form_json(
            self.transport,
            &self.token_url(),
            &[("Accept", "application/json".to_string())],
            &[
                ("grant_type", "client_credentials"),
                ("client_id", &client_id),
                ("client_secret", &self.client_secret),
                ("scope", &scope),
            ],
            self.timeout,
            Step {
                step: "sign-in",
                provider_title: self.provider_title,
                secret_values: &secrets,
            },
        )
        .await
        .map_err(|mut failure| {
            // Entra answers a wrong secret, an unknown client or a disabled app with 400 or
            // 401 and an AADSTS code: all of them are the credential.
            if matches!(failure.status_code, Some(400 | 401)) {
                failure.kind = FailureKind::Authentication;
            }
            failure
        })?;
        let token = read_text(body.get("access_token"));
        if token.is_empty() {
            return Err(LlmProviderError::new(
                &format!("{} sign-in returned no access token.", self.provider_title),
                FailureKind::Authentication,
                &secrets,
            ));
        }
        let lifetime = match read_count(body.get("expires_in")) {
            seconds if seconds > 0.0 => seconds,
            _ => DEFAULT_TOKEN_LIFETIME_SECONDS,
        };
        let expires_at = now + chrono::Duration::milliseconds((lifetime * 1000.0) as i64);
        self.tokens
            .insert(resource.to_string(), (token.clone(), expires_at));
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tenant_is_its_guid_or_a_verified_domain() {
        for tenant in [
            "72f988bf-86f1-41af-91ab-2d7cd011db47",
            " contoso.onmicrosoft.com ",
            "a.b",
        ] {
            assert_eq!(validate_tenant_id(tenant), Ok(()), "{tenant}");
        }
        for tenant in [
            "",
            "contoso",
            "-contoso.com",
            "contoso-.com",
            "con_toso.com",
            "a.b.c.d.e.f.g.h.i.j.k.l",
            &format!("{}.com", "a".repeat(64)),
        ] {
            assert_eq!(
                validate_tenant_id(tenant),
                Err("Directory (tenant) ID must be the tenant GUID or a verified domain such as contoso.onmicrosoft.com.".to_string()),
                "{tenant}"
            );
        }
        assert_eq!(
            validate_guid(" 00000000-0000-0000-0000-00000000000A ", "Subscription ID"),
            Ok(())
        );
        assert_eq!(
            validate_guid("00000000-0000-0000-0000-0000000000", "Subscription ID"),
            Err(
                "Subscription ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
                    .to_string()
            )
        );
    }

    #[test]
    fn the_cloud_is_public_unless_it_says_usgov() {
        assert_eq!(MicrosoftCloud::resolve(""), Ok(MicrosoftCloud::Public));
        assert_eq!(
            MicrosoftCloud::resolve(" USGov "),
            Ok(MicrosoftCloud::UsGov)
        );
        assert_eq!(
            MicrosoftCloud::resolve("China"),
            Err("Cloud must be \"public\" or \"usgov\"; received \"china\".".to_string())
        );
        assert_eq!(
            MicrosoftCloud::UsGov.endpoints().management_base_url,
            "https://management.usgovcloudapi.net"
        );
    }
}
