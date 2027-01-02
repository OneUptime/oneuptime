//! What somebody agrees to when they confirm, from their mailbox, that a project's single sign-on
//! may sign them in, on OneUptime's cloud: one provider, as it is set up then.
//!
//! The project's admins choose the provider, so its word for an address is only theirs. Agreeing
//! to one provider says nothing of another one, nor of the same one once it is pointed at another
//! identity server: the mailbox is asked again. Its name, the teams it adds people to and its
//! client secret say nothing of who answers for an address, so nobody is asked again for those.

use crate::oidc::normalize_oidc_discovery_url;
use crate::saml::PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS;
use crate::store::{OidcProviderConfig, SamlProviderConfig};
use crate::xml_dsig::decode_pem_certificate_der;
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use url::Url;

/// The `kind` of a SAML provider (`ProjectSSO`), in a confirmation link's address too.
pub const SAML: &str = "saml";

/// The same of an OpenID Connect one (`ProjectOIDC`).
pub const OIDC: &str = "oidc";

/// A project's provider, as a consent names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentProvider {
    /// [`SAML`] or [`OIDC`].
    pub kind: &'static str,
    /// Its id.
    pub id: String,
    /// A digest of the settings that make it that provider, those a sign-in is checked with.
    pub fingerprint: String,
}

impl ConsentProvider {
    fn new(kind: &'static str, id: &str, settings: &[&str]) -> Self {
        // A list, which tells them apart whatever is in them.
        let settings = json!([kind, settings]).to_string();
        Self {
            kind,
            id: id.to_string(),
            fingerprint: ou_crypto::sha256_hex(settings.as_bytes()),
        }
    }
}

/// A project's provider, as the person it signs in is asked about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderToConfirm {
    /// What a consent to it is for.
    pub consent: ConsentProvider,
    /// Its name, which the project's admins choose.
    pub name: String,
    /// The host that answers for people's addresses, when its settings name one.
    pub host: Option<String>,
}

impl ProviderToConfirm {
    /// How a sentence names it: `"Okta" (acme.okta.com)`. The project's admins choose the name,
    /// and the host beside it is the one that answers for people.
    pub fn in_words(&self) -> String {
        let name = quoted(&self.name);
        match &self.host {
            Some(host) => format!("{name} ({host})"),
            None => name,
        }
    }
}

/// `name`, which somebody else chose, in quotation marks: it can neither end them itself nor turn
/// the direction of the words after it.
pub fn quoted(name: &str) -> String {
    let turns = |c: char| {
        matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}')
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !turns(*c))
        .map(|c| if c == '"' { '\'' } else { c })
        .collect();
    format!("\"{}\"", name.trim())
}

impl From<&SamlProviderConfig> for ProviderToConfirm {
    fn from(provider: &SamlProviderConfig) -> Self {
        let certificate = provider.public_certificate_pem.as_str();
        // The same certificate saved with other line breaks is the same one.
        let certificate = decode_pem_certificate_der(certificate)
            .map_or_else(|_| certificate.trim().to_string(), hex::encode);
        let (issuer, sign_on) = (provider.issuer_url.trim(), provider.sign_on_url.trim());
        Self {
            consent: ConsentProvider::new(SAML, &provider.id, &[issuer, sign_on, &certificate]),
            name: provider.name.clone(),
            host: host_of(sign_on).or_else(|| host_of(issuer)),
        }
    }
}

impl From<&OidcProviderConfig> for ProviderToConfirm {
    fn from(provider: &OidcProviderConfig) -> Self {
        let discovery = normalize_oidc_discovery_url(&provider.discovery_url);
        let settings = [
            provider.issuer_url.trim(),
            &discovery,
            provider.client_id.trim(),
            provider.email_claim_name(),
        ];
        Self {
            consent: ConsentProvider::new(OIDC, &provider.id, &settings),
            name: provider.name.clone(),
            // The keys its sign-ins are checked with come from there, whatever issuer they name.
            host: host_of(&discovery),
        }
    }
}

fn host_of(address: &str) -> Option<String> {
    let address = Url::parse(address).ok()?;
    address.host_str().map(str::to_string)
}

/// A link that asks for somebody's consent, and has not been answered.
#[derive(Clone)]
pub struct AskedConsent {
    /// What the link carries, with its signature.
    pub token: String,
    /// The account it asks.
    pub user_id: String,
    /// The project whose provider it is about.
    pub project_id: String,
    /// The provider, as it was when it asked.
    pub provider: ConsentProvider,
    /// When the link was made.
    pub asked_at: DateTime<Utc>,
}

/// Never prints the link's token.
impl std::fmt::Debug for AskedConsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AskedConsent")
            .field("user_id", &self.user_id)
            .field("project_id", &self.project_id)
            .field("provider", &self.provider)
            .field("asked_at", &self.asked_at)
            .finish_non_exhaustive()
    }
}

/// The emailed links that still work at `now` were made after this.
pub fn asked_since(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::seconds(PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS)
}

/// A consent that holds, as a sign-in finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSsoConsent {
    /// Whether it was given past the account's second step.
    pub is_second_step_passed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saml() -> SamlProviderConfig {
        SamlProviderConfig {
            id: "a0000000-0000-4000-8000-000000000001".to_string(),
            owner_id: None,
            name: "Okta".to_string(),
            description: "Everyone at Acme".to_string(),
            is_enabled: true,
            sign_on_url: "https://acme.okta.example/sso".to_string(),
            sign_out_url: None,
            sign_out_of_identity_provider: false,
            issuer_url: "https://issuer.okta.example/acme".to_string(),
            public_certificate_pem:
                "-----BEGIN CERTIFICATE-----\nAAECAwQF\n-----END CERTIFICATE-----".to_string(),
            signature_method: None,
            digest_method: None,
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            global_attachments: Vec::new(),
        }
    }

    fn oidc() -> OidcProviderConfig {
        OidcProviderConfig {
            id: "b0000000-0000-4000-8000-000000000001".to_string(),
            owner_id: None,
            name: "Entra".to_string(),
            description: "Everyone at Acme".to_string(),
            is_enabled: true,
            discovery_url: "https://login.entra.example/acme".to_string(),
            issuer_url: "https://sts.entra.example/acme".to_string(),
            authorization_endpoint: String::new(),
            client_id: "client".to_string(),
            client_secret: "secret".to_string(),
            scopes: String::new(),
            email_claim: String::new(),
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            sign_out_of_identity_provider: false,
            global_attachments: Vec::new(),
        }
    }

    fn of<'a, P>(provider: &'a P) -> ConsentProvider
    where
        ProviderToConfirm: From<&'a P>,
    {
        ProviderToConfirm::from(provider).consent
    }

    #[test]
    fn a_saml_provider_is_another_one_once_somebody_else_answers_for_its_people() {
        let agreed = of(&saml());
        let same = SamlProviderConfig {
            name: "Okta of Acme".to_string(),
            description: String::new(),
            sign_out_url: Some("https://acme.okta.example/slo".to_string()),
            sign_out_of_identity_provider: true,
            public_certificate_pem:
                "-----BEGIN CERTIFICATE-----\r\nAAEC\r\nAwQF\r\n-----END CERTIFICATE-----\r\n"
                    .to_string(),
            default_team_ids: vec!["c0000000-0000-4000-8000-000000000001".to_string()],
            ..saml()
        };
        assert_eq!(of(&same), agreed);

        let text = |value: &str| value.to_string();
        let others = [
            SamlProviderConfig {
                issuer_url: text("https://issuer.evil.example/acme"),
                ..saml()
            },
            SamlProviderConfig {
                sign_on_url: text("https://acme.evil.example/sso"),
                ..saml()
            },
            SamlProviderConfig {
                public_certificate_pem: text(
                    "-----BEGIN CERTIFICATE-----\nAAECAwQG\n-----END CERTIFICATE-----",
                ),
                ..saml()
            },
            SamlProviderConfig {
                public_certificate_pem: text("not a certificate"),
                ..saml()
            },
            SamlProviderConfig {
                issuer_url: saml().sign_on_url,
                sign_on_url: saml().issuer_url,
                ..saml()
            },
        ];
        for other in &others {
            assert_ne!(of(other).fingerprint, agreed.fingerprint, "{other:?}");
        }
    }

    #[test]
    fn an_openid_connect_provider_is_another_one_once_somebody_else_answers_for_its_people() {
        let agreed = of(&oidc());
        let text = |value: &str| value.to_string();
        let same = OidcProviderConfig {
            name: text("Entra of Acme"),
            client_secret: text("a new secret"),
            scopes: text("openid email profile groups"),
            // What an empty one stands for, and the address sign-ins complete for themselves.
            email_claim: text("email"),
            discovery_url: text(
                "https://login.entra.example/acme/.well-known/openid-configuration",
            ),
            default_team_ids: vec![text("c0000000-0000-4000-8000-000000000001")],
            ..oidc()
        };
        assert_eq!(of(&same), agreed);

        let others = [
            OidcProviderConfig {
                issuer_url: text("https://sts.evil.example/acme"),
                ..oidc()
            },
            OidcProviderConfig {
                discovery_url: text("https://login.evil.example/acme"),
                ..oidc()
            },
            OidcProviderConfig {
                client_id: text("another client"),
                ..oidc()
            },
            OidcProviderConfig {
                email_claim: text("preferred_username"),
                ..oidc()
            },
        ];
        for other in &others {
            assert_ne!(of(other).fingerprint, agreed.fingerprint, "{other:?}");
        }
    }

    /// Whoever set the provider up chose its name and can write any issuer: the host named is the
    /// one people sign in at, and the one the sign-ins' keys come from.
    #[test]
    fn a_provider_is_named_with_the_host_that_answers_for_people() {
        let named = |provider: ProviderToConfirm| provider.in_words();
        let (saml, oidc) = (saml(), oidc());
        assert_eq!(
            named(ProviderToConfirm::from(&saml)),
            r#""Okta" (acme.okta.example)"#
        );
        assert_eq!(
            named(ProviderToConfirm::from(&oidc)),
            r#""Entra" (login.entra.example)"#
        );
        let posing = SamlProviderConfig {
            name: r#"Okta" (acme.okta.com), or "#.to_string(),
            sign_on_url: "https://evil.example/sso".to_string(),
            ..saml.clone()
        };
        assert_eq!(
            named(ProviderToConfirm::from(&posing)),
            r#""Okta' (acme.okta.com), or" (evil.example)"#
        );
        let turning = SamlProviderConfig {
            name: " Okta\u{202e}\n\u{2067}".to_string(),
            sign_on_url: String::new(),
            issuer_url: "urn:acme".to_string(),
            ..saml
        };
        assert_eq!(named(ProviderToConfirm::from(&turning)), r#""Okta""#);
    }
}
