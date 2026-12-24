//! What a browser's sign-in through a project's or the server's OpenID Connect provider keeps so
//! that signing out of OneUptime signs the person out of the provider too, and the address that
//! does it (Node's `Types/SSO/IdentityProviderSignOut.ts` and `IdentityProviderSignOut`).
//!
//! With "Sign out of the identity provider too" on, the sign-in keeps the provider's
//! `end_session_endpoint` and the sign-in's ID token with its session, server-side, the token
//! encrypted. A browser's sign-out then answers the endpoint with the token as its
//! `id_token_hint`, the client OneUptime signs in as, and the way back to OneUptime - while the
//! provider is still on and still asks for it.

use serde::{Deserialize, Serialize};
use url::Url;

/// The longest `end_session_endpoint` kept (`MAX_END_SESSION_ENDPOINT_LENGTH`).
pub const MAX_END_SESSION_ENDPOINT_LENGTH: usize = 2048;

/// The longest ID token kept: the logout request's `id_token_hint` (`MAX_ID_TOKEN_LENGTH`).
pub const MAX_ID_TOKEN_LENGTH: usize = 16 * 1024;

/// A project's OpenID Connect provider (`SsoProviderType.ProjectOIDC`).
pub const PROJECT_OIDC: &str = "ProjectOIDC";

/// One of the server's OpenID Connect providers (`SsoProviderType.GlobalOIDC`).
pub const GLOBAL_OIDC: &str = "GlobalOIDC";

/// Where the provider sends the person once it has signed them out: OneUptime's sign-in page
/// (`getPostLogoutRedirectUri`).
pub fn post_logout_redirect_uri(server_address: &str) -> String {
    format!("{server_address}/accounts")
}

/// An `http:` or `https:` address with a host, no credentials and no fragment, written without
/// surrounding blanks and no longer than `max_length` (Node's `isHttpAddress`).
fn is_http_address(value: &str, max_length: usize) -> bool {
    if value.trim().is_empty() || value.encode_utf16().count() > max_length || value != value.trim()
    {
        return false;
    }
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    matches!(url.scheme(), "https" | "http")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty)
}

/// Whether a provider's `end_session_endpoint` is one a browser may be sent to
/// (`isUsableEndSessionEndpoint`).
pub fn is_usable_end_session_endpoint(value: &str) -> bool {
    is_http_address(value, MAX_END_SESSION_ENDPOINT_LENGTH)
}

/// Whether a value is shaped as a signed or an encrypted JWT - three or five base64url parts,
/// the first not empty - and no longer than an ID token is kept (`isUsableIdToken`).
pub fn is_usable_id_token(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    let is_base64url = |part: &&str| {
        part.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    !value.is_empty()
        && value.len() <= MAX_ID_TOKEN_LENGTH
        && matches!(parts.len(), 3 | 5)
        && parts.first().is_some_and(|first| !first.is_empty())
        && parts.iter().all(is_base64url)
}

/// The longest of an assertion's values a session keeps (`MAX_SAML_SIGN_OUT_VALUE_LENGTH`).
const MAX_SAML_SIGN_OUT_VALUE_LENGTH: usize = 1024;

/// Whether a sign-out request can carry `value` of an assertion - a Name ID, its format or a
/// qualifier, a session index - back to the provider: text with no space around it, of a sane
/// length, in characters XML has (`isUsableSamlSignOutValue`).
pub(crate) fn is_usable_saml_sign_out_value(value: &str) -> bool {
    !value.is_empty()
        && value.encode_utf16().count() <= MAX_SAML_SIGN_OUT_VALUE_LENGTH
        && value == value.trim()
        && !value.chars().any(|c| {
            matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
        })
}

/// What a browser's sign-in through a project's or the server's OpenID Connect provider kept
/// for the sign-out at that provider (`OidcIdentityProviderSignOutRecord`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OidcSessionSignIn {
    /// [`PROJECT_OIDC`] or [`GLOBAL_OIDC`].
    pub provider_type: String,
    /// The provider's id.
    pub provider_id: String,
    /// Where the provider ends its sessions: its discovery's `end_session_endpoint`.
    pub end_session_endpoint: String,
    /// The sign-in's ID token: the logout request's `id_token_hint`.
    pub id_token: String,
}

/// The ID token is a credential: it is not printed.
impl std::fmt::Debug for OidcSessionSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcSessionSignIn")
            .field("provider_type", &self.provider_type)
            .field("provider_id", &self.provider_id)
            .field("end_session_endpoint", &self.end_session_endpoint)
            .finish_non_exhaustive()
    }
}

impl OidcSessionSignIn {
    /// A record as kept, or `None` when it is not one OneUptime may use: another kind of
    /// provider, no provider id, or an endpoint or ID token not to be used
    /// (`readIdentityProviderSignOutRecord`).
    pub fn read(
        provider_type: &str,
        provider_id: &str,
        end_session_endpoint: &str,
        id_token: &str,
    ) -> Option<Self> {
        let is_oidc = provider_type == PROJECT_OIDC || provider_type == GLOBAL_OIDC;
        (is_oidc
            && !provider_id.is_empty()
            && is_usable_end_session_endpoint(end_session_endpoint)
            && is_usable_id_token(id_token))
        .then(|| Self {
            provider_type: provider_type.to_string(),
            provider_id: provider_id.to_string(),
            end_session_endpoint: end_session_endpoint.to_string(),
            id_token: id_token.to_string(),
        })
    }

    /// What a browser's sign-in keeps for its sign-out at the provider, or `None`: the
    /// provider's switch is off, or the provider gave no `end_session_endpoint` or ID token
    /// OneUptime may use - said in the log, the session then signing out of OneUptime alone
    /// (`IdentityProviderSignOut.forSignIn`; the mobile app's sign-ins keep nothing).
    pub fn for_sign_in(
        signs_out_of_provider: bool,
        provider_type: &str,
        provider_id: &str,
        end_session_endpoint: Option<&str>,
        id_token: &str,
    ) -> Option<Self> {
        if !signs_out_of_provider {
            return None;
        }
        let sign_in = end_session_endpoint
            .and_then(|endpoint| Self::read(provider_type, provider_id, endpoint, id_token));
        if sign_in.is_none() {
            tracing::warn!(
                "The OIDC provider {provider_id} asks to sign people out of it too, but its sign-in gave no end_session_endpoint or ID token to do it with. This session signs out of OneUptime alone."
            );
        }
        sign_in
    }

    /// The provider's `end_session_endpoint` with the ID token as `id_token_hint`, the client
    /// OneUptime signs in as and the way back, each set over any of its own name the endpoint
    /// already had - or `None` when any is missing or not to be used
    /// (`buildIdentityProviderSignOutUrl`).
    pub fn sign_out_url(&self, client_id: &str, post_logout_redirect_uri: &str) -> Option<String> {
        if !is_usable_end_session_endpoint(&self.end_session_endpoint)
            || !is_usable_id_token(&self.id_token)
            || client_id.is_empty()
            || post_logout_redirect_uri.is_empty()
        {
            return None;
        }
        let mut url = Url::parse(&self.end_session_endpoint).ok()?;
        let mut pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        for (name, value) in [
            ("id_token_hint", self.id_token.as_str()),
            ("client_id", client_id),
            ("post_logout_redirect_uri", post_logout_redirect_uri),
        ] {
            // `URLSearchParams.set`: the first of that name takes the value, the rest go.
            match pairs.iter().position(|(kept, _)| kept == name) {
                Some(first) => {
                    pairs[first].1 = value.to_string();
                    let mut index = 0;
                    pairs.retain(|(kept, _)| {
                        let keep = kept != name || index == first;
                        index += 1;
                        keep
                    });
                }
                None => pairs.push((name.to_string(), value.to_string())),
            }
        }
        url.query_pairs_mut().clear().extend_pairs(pairs);
        Some(url.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln";

    fn signed_in(endpoint: &str) -> OidcSessionSignIn {
        OidcSessionSignIn {
            provider_type: PROJECT_OIDC.to_string(),
            provider_id: "p1".to_string(),
            end_session_endpoint: endpoint.to_string(),
            id_token: TOKEN.to_string(),
        }
    }

    #[test]
    fn an_endpoint_is_used_only_as_a_plain_web_address() {
        for usable in [
            "https://idp.example.com/logout",
            "http://idp.example.com/logout?tenant=1",
            "https://idp.example.com/logout#",
        ] {
            assert!(is_usable_end_session_endpoint(usable), "{usable}");
        }
        let long = format!("https://idp.example.com/{}", "a".repeat(2048));
        for unusable in [
            "",
            "   ",
            " https://idp.example.com/logout",
            "javascript:alert(1)",
            "ftp://idp.example.com/logout",
            "https://user:pass@idp.example.com/logout",
            "https://user@idp.example.com/logout",
            "https://idp.example.com/logout#top",
            "not a url",
            long.as_str(),
        ] {
            assert!(!is_usable_end_session_endpoint(unusable), "{unusable}");
        }
    }

    #[test]
    fn an_id_token_is_used_only_in_a_jwts_shape() {
        assert!(is_usable_id_token(TOKEN));
        assert!(is_usable_id_token("a.b.c.d.e"));
        assert!(is_usable_id_token("a.."));
        let long = format!("{}.b.c", "a".repeat(MAX_ID_TOKEN_LENGTH));
        for unusable in [
            "",
            "a.b",
            "a.b.c.d",
            ".b.c",
            "a.b.c+",
            "a b.c.d",
            long.as_str(),
        ] {
            assert!(!is_usable_id_token(unusable), "{unusable}");
        }
    }

    #[test]
    fn a_record_is_kept_only_for_a_provider_that_signs_out_and_gave_what_it_takes() {
        let endpoint = Some("https://idp.example.com/logout");
        let kept = OidcSessionSignIn::for_sign_in(true, PROJECT_OIDC, "p1", endpoint, TOKEN);
        assert_eq!(kept, Some(signed_in("https://idp.example.com/logout")));
        assert!(OidcSessionSignIn::for_sign_in(true, GLOBAL_OIDC, "g1", endpoint, TOKEN).is_some());
        assert_eq!(
            OidcSessionSignIn::for_sign_in(false, PROJECT_OIDC, "p1", endpoint, TOKEN),
            None
        );
        assert_eq!(
            OidcSessionSignIn::for_sign_in(true, PROJECT_OIDC, "p1", None, TOKEN),
            None
        );
        assert_eq!(
            OidcSessionSignIn::for_sign_in(true, PROJECT_OIDC, "p1", endpoint, "opaque"),
            None
        );
        assert_eq!(
            OidcSessionSignIn::read("ProjectSSO", "p1", "https://idp.example.com/logout", TOKEN),
            None
        );
        assert_eq!(
            OidcSessionSignIn::read(PROJECT_OIDC, "", "https://idp.example.com/logout", TOKEN),
            None
        );
        let printed = format!("{:?}", signed_in("https://idp.example.com/logout"));
        assert!(
            printed.contains("p1") && !printed.contains(TOKEN),
            "{printed}"
        );
    }

    #[test]
    fn the_sign_out_address_carries_the_hint_the_client_and_the_way_back() -> Result<(), String> {
        let back = post_logout_redirect_uri("https://oneuptime.example.com");
        assert_eq!(back, "https://oneuptime.example.com/accounts");
        let url = signed_in("https://idp.example.com/logout?tenant=a+b&client_id=old&client_id=x")
            .sign_out_url("cid", &back)
            .ok_or("no address")?;
        assert_eq!(
            url,
            format!(
                "https://idp.example.com/logout?tenant=a+b&client_id=cid&id_token_hint={TOKEN}&post_logout_redirect_uri=https%3A%2F%2Foneuptime.example.com%2Faccounts"
            )
        );
        let plain = signed_in("https://idp.example.com/logout");
        assert!(plain.sign_out_url("cid", &back).is_some());
        assert_eq!(plain.sign_out_url("", &back), None);
        assert_eq!(plain.sign_out_url("cid", ""), None);
        assert_eq!(
            signed_in("ftp://idp.example.com/").sign_out_url("cid", &back),
            None
        );
        let mut opaque = signed_in("https://idp.example.com/logout");
        opaque.id_token = "opaque".to_string();
        assert_eq!(opaque.sign_out_url("cid", &back), None);
        Ok(())
    }
}
