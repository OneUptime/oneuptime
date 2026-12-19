//! A project's or the server's OpenID Connect provider is saved with "Sign out of the identity
//! provider too" on only when its discovery document names an end session endpoint (Node's
//! `IdentityProviderSignOutCheck`), and a provider is made with Node's defaults
//! (`fillOidcProviderDefaults`). Written through the service, on PostgreSQL.

use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderMap, Method};
use ou_auth::oidc::{OidcHttpFetcher, OidcHttpResponse};
use ou_auth::oidc_sign_out_check::{
    register_oidc_sign_out_checks_with, DISCOVERY_UNREADABLE_MESSAGE,
    NO_END_SESSION_ENDPOINT_MESSAGE,
};
use ou_auth::sso_hooks::{
    fill_oidc_provider_defaults, oidc_discovery_url, split_oidc_discovery_url,
};
use ou_auth::AuthError;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SIGNS_OUT: &str = "https://idp.example.com/.well-known/openid-configuration";
const NAMES_NONE: &str = "https://none.example.com/.well-known/openid-configuration";
const NOT_JSON: &str = "https://html.example.com/.well-known/openid-configuration";
const DOWN: &str = "https://down.example.com/.well-known/openid-configuration";

/// An identity provider's discovery documents, and the addresses asked for.
#[derive(Debug, Default)]
struct Documents {
    answers: HashMap<String, (u16, Vec<u8>)>,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl OidcHttpFetcher for Documents {
    async fn fetch(
        &self,
        _method: Method,
        url: &str,
        _headers: HeaderMap,
        _body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        self.asked.lock().push(url.to_string());
        let (status, body) = self
            .answers
            .get(url)
            .cloned()
            .ok_or_else(|| AuthError::NotFound(url.to_string()))?;
        Ok(OidcHttpResponse { status, body })
    }
}

impl Documents {
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock())
    }
}

fn documents() -> Result<Arc<Documents>, serde_json::Error> {
    let mut answers = HashMap::new();
    let ends = json!({ "issuer": "https://idp.example.com", "end_session_endpoint": "https://idp.example.com/logout" });
    answers.insert(SIGNS_OUT.to_string(), (200, serde_json::to_vec(&ends)?));
    let none = json!({ "issuer": "https://none.example.com", "end_session_endpoint": "javascript:alert(1)" });
    answers.insert(NAMES_NONE.to_string(), (200, serde_json::to_vec(&none)?));
    answers.insert(
        NOT_JSON.to_string(),
        (200, b"<html>Sign in</html>".to_vec()),
    );
    answers.insert(DOWN.to_string(), (503, serde_json::to_vec(&ends)?));
    Ok(Arc::new(Documents {
        answers,
        asked: Mutex::default(),
    }))
}

fn provider(project: Option<Uuid>, discovery: &str, signs_out: bool) -> Map<String, Value> {
    let mut row = Map::from_iter([
        // Each its own name: a project's provider names are its own.
        ("name".to_string(), json!(format!("IdP {}", Uuid::new_v4()))),
        ("issuerURL".to_string(), json!("https://idp.example.com")),
        ("discoveryURL".to_string(), json!(discovery)),
        ("clientId".to_string(), json!("client")),
        ("clientSecret".to_string(), json!("secret")),
        ("description".to_string(), json!("Sign in with IdP")),
        ("scopes".to_string(), json!("openid email profile")),
        ("emailClaimName".to_string(), json!("email")),
        ("nameClaimName".to_string(), json!("name")),
        ("signOutOfIdentityProvider".to_string(), json!(signs_out)),
    ]);
    if let Some(project) = project {
        row.insert("projectId".to_string(), json!(project.to_string()));
    }
    row
}

fn refusal(result: Result<impl std::fmt::Debug, DbError>) -> String {
    match result {
        Err(DbError::BadData(why)) => why,
        other => format!("not refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_provider_signs_people_out_of_itself_only_when_it_can() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Acme', $2)"#)
        .bind(project)
        .bind(project.to_string())
        .execute(&pool)
        .await?;
    let documents = documents()?;
    let mut hooks = PgHookRegistry::new();
    register_oidc_sign_out_checks_with(&mut hooks, documents.clone())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();

    for (table, owner) in [("ProjectOIDC", Some(project)), ("GlobalOIDC", None)] {
        let table = find_table(table).ok_or("no table")?;
        let create = |discovery: &str, signs_out: bool| {
            service.create(
                table,
                provider(owner, discovery, signs_out),
                &root,
                Vec::new(),
            )
        };
        // Made with the switch on: its discovery document is asked.
        for (discovery, refused) in [
            (NAMES_NONE, NO_END_SESSION_ENDPOINT_MESSAGE),
            (NOT_JSON, DISCOVERY_UNREADABLE_MESSAGE),
            (DOWN, DISCOVERY_UNREADABLE_MESSAGE),
            (
                "https://nowhere.example.com/.well-known/openid-configuration",
                DISCOVERY_UNREADABLE_MESSAGE,
            ),
        ] {
            assert_eq!(
                refusal(create(discovery, true).await),
                refused,
                "{discovery}"
            );
            assert_eq!(documents.asked(), [discovery]);
        }
        let made = create(SIGNS_OUT, true).await?;
        assert_eq!(documents.asked(), [SIGNS_OUT]);
        let on = made.record["_id"].as_str().ok_or("no id")?.to_string();
        // Made with it off: nothing is asked.
        let made = create(NAMES_NONE, false).await?;
        assert!(documents.asked().is_empty());
        let off = made.record["_id"].as_str().ok_or("no id")?.to_string();

        let update = |id: &str, data: Value| {
            let query = Map::from_iter([("_id".to_string(), json!(id))]);
            let data = data.as_object().cloned().unwrap_or_default();
            service.update_by(table, UpdateBy::new(query, data, root.clone()))
        };
        // Turned on for a provider that cannot: refused, and nothing written.
        let turned_on = update(&off, json!({ "signOutOfIdentityProvider": true })).await;
        assert_eq!(refusal(turned_on), NO_END_SESSION_ENDPOINT_MESSAGE);
        assert_eq!(documents.asked(), [NAMES_NONE]);
        // Turned on with a discovery URL that can.
        let moved = json!({ "signOutOfIdentityProvider": true, "discoveryURL": SIGNS_OUT });
        assert_eq!(update(&off, moved).await?, 1);
        assert_eq!(documents.asked(), [SIGNS_OUT]);
        // On already: its own URL again asks nothing; a new one is asked; turning it off with
        // any URL asks nothing.
        assert_eq!(
            update(&on, json!({ "discoveryURL": SIGNS_OUT, "name": "Renamed" })).await?,
            1
        );
        assert_eq!(update(&on, json!({ "name": "Renamed again" })).await?, 1);
        assert!(documents.asked().is_empty());
        let moved = update(&on, json!({ "discoveryURL": DOWN })).await;
        assert_eq!(refusal(moved), DISCOVERY_UNREADABLE_MESSAGE);
        assert_eq!(documents.asked(), [DOWN]);
        let off_again = json!({ "signOutOfIdentityProvider": false, "discoveryURL": NAMES_NONE });
        assert_eq!(update(&on, off_again).await?, 1);
        assert!(documents.asked().is_empty());
        // A provider that is off moves its discovery URL freely.
        assert_eq!(update(&on, json!({ "discoveryURL": NOT_JSON })).await?, 1);
        assert!(documents.asked().is_empty());
    }
    Ok(())
}

/// An issuer pasted as its discovery document's address is taken apart, and a discovery URL left
/// out is the issuer's own only when the issuer is an http(s) URL (`fillOidcProviderDefaults`).
#[test]
fn a_provider_is_made_with_nodes_defaults() {
    let filled = |row: Value| {
        let mut row = row.as_object().cloned().unwrap_or_default();
        fill_oidc_provider_defaults(&mut row);
        Value::Object(row)
    };
    let pasted = filled(json!({
        "name": "Okta",
        "issuerURL": "  https://acme.okta.com/oauth2/default/.well-known/OpenID-Configuration/?tenant=1#top ",
    }));
    assert_eq!(pasted["issuerURL"], "https://acme.okta.com/oauth2/default");
    assert_eq!(
        pasted["discoveryURL"],
        "https://acme.okta.com/oauth2/default/.well-known/openid-configuration?tenant=1"
    );
    assert_eq!(pasted["scopes"], "openid email profile");
    assert_eq!(pasted["emailClaimName"], "email");
    assert_eq!(pasted["nameClaimName"], "name");

    // A discovery URL that was given is kept.
    let given = filled(json!({
        "issuerURL": "https://idp.example.com/.well-known/openid-configuration",
        "discoveryURL": "https://other.example.com/discovery",
    }));
    assert_eq!(given["issuerURL"], "https://idp.example.com");
    assert_eq!(given["discoveryURL"], "https://other.example.com/discovery");

    // An issuer that is an http(s) URL has its own; one that is not has none.
    let plain = filled(json!({ "issuerURL": " https://idp.example.com/// " }));
    assert_eq!(plain["issuerURL"], "https://idp.example.com///");
    assert_eq!(
        plain["discoveryURL"],
        "https://idp.example.com/.well-known/openid-configuration"
    );
    let not_a_url = filled(json!({ "issuerURL": "idp.example.com" }));
    assert_eq!(not_a_url["issuerURL"], "idp.example.com");
    assert_eq!(not_a_url.get("discoveryURL"), None);

    assert_eq!(
        split_oidc_discovery_url("/.well-known/openid-configuration"),
        None
    );
    assert_eq!(
        split_oidc_discovery_url("///.well-known/openid-configuration"),
        None
    );
    assert_eq!(
        split_oidc_discovery_url("https://a/.well-known/openid-configurationx"),
        None
    );
    assert_eq!(
        split_oidc_discovery_url(
            "https://a/.well-known/openid-configuration/x/.well-known/openid-configuration"
        ),
        Some((
            "https://a/.well-known/openid-configuration/x".to_string(),
            "https://a/.well-known/openid-configuration/x/.well-known/openid-configuration"
                .to_string()
        ))
    );
    assert_eq!(
        split_oidc_discovery_url("https://a\n/.well-known/openid-configuration"),
        None
    );
    assert_eq!(
        split_oidc_discovery_url("é/.well-known/openid-configuration"),
        Some((
            "é".to_string(),
            "é/.well-known/openid-configuration".to_string()
        ))
    );
    assert_eq!(oidc_discovery_url("   "), "");
    assert_eq!(
        oidc_discovery_url("https://idp.example.com/"),
        "https://idp.example.com/.well-known/openid-configuration"
    );
}
