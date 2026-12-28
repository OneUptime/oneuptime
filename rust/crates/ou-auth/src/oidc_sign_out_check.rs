//! An OpenID Connect provider set to sign people out of itself too must be able to (Node's
//! `IdentityProviderSignOutCheck`, for a project's and the server's providers).
//!
//! "Sign out of the identity provider too" sends a person who signs out of OneUptime on to the
//! provider's `end_session_endpoint`. A provider whose discovery document names none could never
//! do that, so the switch is refused for it when it is saved - turned on, or the discovery URL
//! changed while it is on - rather than leaving people signed in to their provider at a sign-out
//! that said otherwise. The discovery document is read as a sign-in reads it, through the same
//! SSRF-guarded fetcher, and waited for at most ten seconds: a save is a person waiting.

use crate::identity_provider_sign_out::is_usable_end_session_endpoint;
use crate::oidc::{OidcHttpFetcher, SsrfGuardedOidcHttpFetcher};
use async_trait::async_trait;
use http::{header, HeaderMap, HeaderValue, Method};
use ou_config::EnvSource;
use ou_db_pg::typed_values::stored_url;
use ou_db_pg::{
    DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, PgHookRegistry, UpdateBy,
};
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// How long the discovery document is waited for (`DISCOVERY_READ_TIMEOUT_IN_MS`).
pub const DISCOVERY_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Why the switch is refused for a provider whose discovery document names no end session
/// endpoint (`NO_END_SESSION_ENDPOINT_MESSAGE`).
pub const NO_END_SESSION_ENDPOINT_MESSAGE: &str = "This identity provider cannot sign people out: its discovery document names no end_session_endpoint, where an OpenID Connect provider ends its sessions. Leave Sign out of the identity provider too off for this provider, or check its discovery URL.";

/// Why it is refused when the discovery document cannot be read (`DISCOVERY_UNREADABLE_MESSAGE`).
pub const DISCOVERY_UNREADABLE_MESSAGE: &str = "OneUptime could not read this identity provider's discovery document, so it cannot tell whether the provider can sign people out. Check the discovery URL and try again, or leave Sign out of the identity provider too off.";

/// The tables whose providers are checked: a project's and the server's.
pub const OIDC_SIGN_OUT_CHECKED_TABLES: [&str; 2] = ["ProjectOIDC", "GlobalOIDC"];

/// The hooks that check a provider can sign people out before the switch is saved on.
pub struct OidcSignOutCheckHooks {
    fetcher: Arc<dyn OidcHttpFetcher>,
}

impl std::fmt::Debug for OidcSignOutCheckHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OidcSignOutCheckHooks")
    }
}

/// A URL column as text (`toText`): nothing for none, else what it holds, trimmed.
fn text_of(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => return String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(map)) => match map.get("value") {
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        },
        Some(other) => other.to_string(),
    };
    crate::account_links::js_trim(&text).to_string()
}

impl OidcSignOutCheckHooks {
    /// The hooks, reading discovery documents through `fetcher`.
    pub fn new(fetcher: Arc<dyn OidcHttpFetcher>) -> Self {
        Self { fetcher }
    }

    /// The `end_session_endpoint` the discovery document at `url` names, when a browser may be
    /// sent to it (`readEndSessionEndpoint`); why the document could not be read otherwise.
    async fn read_end_session_endpoint(&self, url: &str) -> Result<Option<String>, String> {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        let fetched = self.fetcher.fetch(Method::GET, url, headers, None);
        let response = tokio::time::timeout(DISCOVERY_READ_TIMEOUT, fetched)
            .await
            .map_err(|_| "the discovery document was not read in time".to_string())?
            .map_err(|err| err.to_string())?;
        if !(200..300).contains(&response.status) {
            return Err(format!("the discovery URL answered {}", response.status));
        }
        let document: Value =
            serde_json::from_slice(&response.body).map_err(|err| err.to_string())?;
        let Value::Object(document) = document else {
            return Err("The discovery document is not a JSON object.".to_string());
        };
        Ok(document
            .get("end_session_endpoint")
            .and_then(Value::as_str)
            .filter(|endpoint| is_usable_end_session_endpoint(endpoint))
            .map(str::to_string))
    }

    /// Refuses the switch for a provider whose discovery document names no end session endpoint,
    /// or cannot be read (`assertProviderSignsOut`).
    async fn assert_provider_signs_out(&self, discovery_url: &str) -> Result<(), DbError> {
        let unreadable = || DbError::BadData(DISCOVERY_UNREADABLE_MESSAGE.to_string());
        if discovery_url.is_empty() {
            return Err(unreadable());
        }
        match self.read_end_session_endpoint(discovery_url).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(DbError::BadData(
                NO_END_SESSION_ENDPOINT_MESSAGE.to_string(),
            )),
            Err(error) => {
                tracing::warn!(%error, "Could not read an OIDC discovery document to check that the provider can sign people out.");
                Err(unreadable())
            }
        }
    }
}

#[async_trait]
impl ModelHooks for OidcSignOutCheckHooks {
    /// A provider made with the switch on has its discovery URL asked (`beforeCreate`).
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &on_create.create_by.data;
        if data.get("signOutOfIdentityProvider") != Some(&Value::Bool(true)) {
            return Ok(());
        }
        self.assert_provider_signs_out(&stored_url(&text_of(data.get("discoveryURL"))))
            .await
    }

    /// A write that turns the switch on, or moves the discovery URL of a provider that has it on,
    /// has the URL it leaves asked - unless the switch was on already with that very URL
    /// (`beforeUpdate`). One that turns it off is never asked.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let switch = update_by.data.get("signOutOfIdentityProvider");
        let turns_on = switch == Some(&Value::Bool(true));
        let turns_off = switch == Some(&Value::Bool(false));
        let moves_discovery = update_by.data.contains_key("discoveryURL");
        if (!turns_on && !moves_discovery) || turns_off {
            return Ok(());
        }
        let written = stored_url(&text_of(update_by.data.get("discoveryURL")));
        let select = Map::from_iter(
            ["_id", "discoveryURL", "signOutOfIdentityProvider"]
                .into_iter()
                .map(|column| (column.to_string(), Value::Bool(true))),
        );
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        for row in rows {
            let was_on = row.get("signOutOfIdentityProvider") == Some(&Value::Bool(true));
            if !turns_on && !was_on {
                continue;
            }
            let stored = stored_url(&text_of(row.get("discoveryURL")));
            let discovery_url = if moves_discovery { &written } else { &stored };
            if was_on && *discovery_url == stored {
                continue;
            }
            self.assert_provider_signs_out(discovery_url).await?;
        }
        Ok(())
    }
}

/// Registers the check on a project's and the server's OpenID Connect providers, reading
/// discovery documents through `fetcher`.
pub fn register_oidc_sign_out_checks_with(
    registry: &mut PgHookRegistry,
    fetcher: Arc<dyn OidcHttpFetcher>,
) -> Result<(), HookRegistryError> {
    let hooks = Arc::new(OidcSignOutCheckHooks::new(fetcher));
    for table in OIDC_SIGN_OUT_CHECKED_TABLES {
        registry.register_additional(table, hooks.clone())?;
    }
    Ok(())
}

/// Registers the check, reading discovery documents as the server's OIDC sign-ins read them
/// ([`SsrfGuardedOidcHttpFetcher::from_env`] over the process environment).
pub fn register_oidc_sign_out_checks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    let env = EnvSource::from_process_env().unwrap_or_default();
    let fetcher: Arc<dyn OidcHttpFetcher> = Arc::new(SsrfGuardedOidcHttpFetcher::from_env(&env));
    register_oidc_sign_out_checks_with(registry, fetcher)
}
