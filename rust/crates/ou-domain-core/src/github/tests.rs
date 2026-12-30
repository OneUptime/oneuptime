use super::oauth_state::*;
use super::*;
use crate::not_served::{
    NotServed, MONITOR_REFRESH_NOT_SERVED_MESSAGE, TXT_CHECK_NOT_SERVED_MESSAGE,
};
use crate::state::{DomainVerifier, GitHubAppConfig, GitHubInstallationRepository, ProbeNotifier};
use crate::DomainError;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// An imported repository is named as on GitHub, and says whose it is only where the project has
/// one of its name (#17093).
#[test]
fn an_imported_repository_is_named_beside_the_projects_others() {
    let shop = GitHubInstallationRepository {
        external_id: None,
        organization_name: "Acme".to_string(),
        repository_name: "Shop".to_string(),
        full_name: "Acme/Shop".to_string(),
        description: None,
        default_branch: "main".to_string(),
        html_url: "https://github.com/Acme/Shop".to_string(),
    };
    for (taken, name) in [
        (&["web"][..], "Shop"),
        (&["shop"], "Acme/Shop"),
        (&["shop", "acme/shop"], "Acme/Shop (2)"),
        (&["shop", "acme/shop", "acme/shop (2)"], "Acme/Shop (3)"),
    ] {
        let taken = taken.iter().map(|name| name.to_string()).collect();
        assert_eq!(shop.name_beside(&taken), name);
    }
}

#[test]
fn an_oauth_token_is_well_formed() {
    let tok = generate_oauth_token();
    assert!(is_well_formed_token(&tok));
    assert!(!is_well_formed_token("short"));
}

#[test]
fn gitlab_and_forgejo_webhook_signatures_fail_closed() {
    // GitLab token verification fails closed on empty/missing/wrong tokens.
    assert!(!verify_gitlab_webhook_token(None, Some("secret")));
    assert!(!verify_gitlab_webhook_token(Some("secret"), None));
    assert!(!verify_gitlab_webhook_token(Some(""), Some("secret")));
    assert!(!verify_gitlab_webhook_token(Some("secret"), Some("   ")));
    assert!(!verify_gitlab_webhook_token(Some("wrong"), Some("secret")));
    assert!(verify_gitlab_webhook_token(Some("s3cr3t"), Some("s3cr3t")));

    // Forgejo / Gitea HMAC-SHA256 verification.
    let body = br#"{"action":"opened","number":42}"#;
    let secret = "forgejo-webhook-secret";
    let hex_sig = compute_code_host_hmac_sha256(body, secret).unwrap_or_default();
    assert_eq!(hex_sig.len(), 64);

    let mut hdrs = HeaderMap::new();
    assert!(!verify_forgejo_webhook_signature(&hdrs, body, Some(secret)));
    if let Ok(val) = HeaderValue::from_str(&hex_sig) {
        hdrs.insert("x-forgejo-signature", val);
    }
    assert!(verify_forgejo_webhook_signature(&hdrs, body, Some(secret)));
    assert!(!verify_forgejo_webhook_signature(
        &hdrs,
        body,
        Some("other")
    ));
    assert!(!verify_forgejo_webhook_signature(&hdrs, b"", Some(secret)));

    // X-Hub-Signature-256 requires `sha256=` prefix.
    let mut hub_hdrs = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&hex_sig) {
        hub_hdrs.insert("x-hub-signature-256", val);
    }
    assert!(!verify_forgejo_webhook_signature(
        &hub_hdrs,
        body,
        Some(secret)
    ));
    if let Ok(val) = HeaderValue::from_str(&format!("sha256={hex_sig}")) {
        hub_hdrs.insert("x-hub-signature-256", val);
    }
    assert!(verify_forgejo_webhook_signature(
        &hub_hdrs,
        body,
        Some(secret)
    ));
}

/// `LiveGitHubClient` against a GitHub of the test's own, on a local port: what it asks
/// (method, path, query, headers) and what it makes of the answers.
mod live_client_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{
        CoreDomainConfig, CoreDomainState, CoreStore, GitHubClient, InMemoryCoreStore,
        ProjectRecord, SettingsStore,
    };
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::hmac;
    use axum::extract::{Path, Query, State};
    use axum::routing::{get, post};
    use axum::Router;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver};
    use ou_code_host::github::app::{GITHUB_API_VERSION, INSTALLATION_NOT_FOUND_MESSAGE};
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use parking_lot::Mutex;
    use sqlx::postgres::PgPoolOptions;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// One request the mock GitHub was sent.
    #[derive(Debug, Clone)]
    struct Seen {
        route: String,
        query: String,
        authorization: String,
        api_version: String,
    }

    /// A GitHub with `repositories` repositories and `installations` installations, which
    /// answers `failure.1` on page `failure.0` of either list, and refuses tokens for the
    /// installation `"gone"`. The person signed in is account 42, and sees every repository
    /// of an installation as an admin, but for those `access` says otherwise of.
    #[derive(Clone)]
    struct MockGitHub {
        seen: Arc<Mutex<Vec<Seen>>>,
        repositories: usize,
        installations: usize,
        failure: Option<(usize, u16)>,
        access: Arc<Mutex<Access>>,
    }

    /// What the person signed in sees, and where the installations are.
    #[derive(Clone)]
    struct Access {
        /// How many of an installation's repositories they see: all of them when `None`.
        sees: Option<usize>,
        /// The first repository they have no admin on.
        reads_from: usize,
        account_type: &'static str,
        /// The account the first installation is on.
        first_account: i64,
        /// What `/user` answers instead.
        user_failure: Option<u16>,
    }

    fn header(headers: &HeaderMap, name: &str) -> String {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    impl MockGitHub {
        fn new(repositories: usize, installations: usize, failure: Option<(usize, u16)>) -> Self {
            Self {
                seen: Arc::new(Mutex::new(Vec::new())),
                repositories,
                installations,
                failure,
                access: Arc::new(Mutex::new(Access {
                    sees: None,
                    reads_from: usize::MAX,
                    account_type: "Organization",
                    first_account: 901,
                    user_failure: None,
                })),
            }
        }

        fn with_access(self, change: impl FnOnce(&mut Access)) -> Self {
            change(&mut self.access.lock());
            self
        }

        fn record(&self, route: String, query: &HashMap<String, String>, headers: &HeaderMap) {
            let mut pairs: Vec<String> = Vec::new();
            for key in ["per_page", "page"] {
                if let Some(value) = query.get(key) {
                    pairs.push(format!("{key}={value}"));
                }
            }
            self.seen.lock().push(Seen {
                route,
                query: pairs.join("&"),
                authorization: header(headers, "authorization"),
                api_version: header(headers, "x-github-api-version"),
            });
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().clone()
        }

        /// The page `query` asks for of `total` items made by `item`, or the failure.
        fn page(
            &self,
            query: &HashMap<String, String>,
            total: usize,
            field: &str,
            item: impl Fn(usize) -> Value,
        ) -> Response {
            let page: usize = query.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
            let per_page: usize = query
                .get("per_page")
                .and_then(|p| p.parse().ok())
                .unwrap_or(30);
            if let Some((failing_page, status)) = self.failure {
                if failing_page == page {
                    let status =
                        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                    return (status, Json(json!({ "message": "Server Error" }))).into_response();
                }
            }
            let start = (page.saturating_sub(1)) * per_page;
            let end = (start + per_page).min(total);
            let items: Vec<Value> = (start..end).map(|n| item(n + 1)).collect();
            Json(json!({ "total_count": total, field: items })).into_response()
        }

        async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
            async fn token(
                State(mock): State<MockGitHub>,
                Path(installation_id): Path<String>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record(
                    format!("POST /app/installations/{installation_id}/access_tokens"),
                    &query,
                    &headers,
                );
                if installation_id == "gone" {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "message": "Not Found" })),
                    )
                        .into_response();
                }
                if installation_id == "broken" {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "message": "Internal Server Error" })),
                    )
                        .into_response();
                }
                Json(json!({ "token": format!("installation-token-{installation_id}") }))
                    .into_response()
            }
            async fn repositories(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record(
                    "GET /installation/repositories".to_string(),
                    &query,
                    &headers,
                );
                mock.page(&query, mock.repositories, "repositories", |n| {
                    json!({
                        "id": n,
                        "full_name": format!("acme/repo-{n}"),
                        "description": (n == 250).then_some("The last one"),
                        "default_branch": "trunk",
                        "html_url": format!("https://github.com/acme/repo-{n}"),
                    })
                })
            }
            async fn oauth_token(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record(
                    "POST /login/oauth/access_token".to_string(),
                    &query,
                    &headers,
                );
                Json(json!({ "access_token": "user-token" })).into_response()
            }
            async fn installations(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record("GET /user/installations".to_string(), &query, &headers);
                let access = mock.access.lock().clone();
                mock.page(&query, mock.installations, "installations", |n| {
                    json!({
                        "id": 5000 + n,
                        "account": {
                            "id": access.first_account + n as i64 - 1,
                            "login": format!("org-{n}"),
                            "type": access.account_type,
                        },
                    })
                })
            }
            async fn user(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record("GET /user".to_string(), &query, &headers);
                let failure = mock.access.lock().user_failure;
                if let Some(status) = failure.and_then(|code| StatusCode::from_u16(code).ok()) {
                    return status.into_response();
                }
                Json(json!({ "id": 42, "login": "person" })).into_response()
            }
            async fn seen_repositories(
                State(mock): State<MockGitHub>,
                Path(installation_id): Path<String>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record(
                    format!("GET /user/installations/{installation_id}/repositories"),
                    &query,
                    &headers,
                );
                let access = mock.access.lock().clone();
                let sees = access.sees.unwrap_or(mock.repositories);
                mock.page(&query, sees, "repositories", |n| {
                    json!({
                        "id": n,
                        "full_name": format!("acme/repo-{n}"),
                        "permissions": { "admin": n < access.reads_from, "pull": true },
                    })
                })
            }

            let router = Router::new()
                .route(
                    "/app/installations/{installation_id}/access_tokens",
                    post(token),
                )
                .route("/installation/repositories", get(repositories))
                .route("/login/oauth/access_token", post(oauth_token))
                .route("/user", get(user))
                .route("/user/installations", get(installations))
                .route(
                    "/user/installations/{installation_id}/repositories",
                    get(seen_repositories),
                )
                .with_state(self.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            Ok(format!("http://{address}"))
        }
    }

    /// A client of a GitHub App with a freshly made RSA key, asking the mock at `base`.
    fn client_of(base: &str) -> Result<LiveGitHubClient, Box<dyn std::error::Error>> {
        let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
            .map_err(|_| "could not make an RSA key")?;
        let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode the key")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STD.encode(der.as_ref())
        );
        Ok(LiveGitHubClient::new(GitHubAppConfig {
            app_id: Some("10001".to_string()),
            app_name: Some("OneUptime".to_string()),
            client_id: Some("client-id".to_string()),
            client_secret: Some("client-secret".to_string()),
            private_key: Some(pem),
        })
        .with_api_base(base, base))
    }

    #[tokio::test]
    async fn every_page_of_an_installations_repositories_is_read_until_a_short_page() -> TestResult
    {
        let mock = MockGitHub::new(250, 0, None);
        let base = mock.serve().await?;
        let client = client_of(&base)?;

        let repos = client.list_installation_repositories("4242").await?;

        assert_eq!(repos.len(), 250);
        assert_eq!(repos[0].full_name, "acme/repo-1");
        assert_eq!(repos[249].full_name, "acme/repo-250");
        assert_eq!(repos[249].default_branch, "trunk");
        assert_eq!(repos[0].description, None);
        assert_eq!(repos[249].description.as_deref(), Some("The last one"));
        let seen = mock.seen();
        assert_eq!(seen[0].route, "POST /app/installations/4242/access_tokens");
        // The token is asked for with the App's JWT: header.payload.signature.
        assert_eq!(
            seen[0]
                .authorization
                .trim_start_matches("Bearer ")
                .matches('.')
                .count(),
            2
        );
        let pages: Vec<&Seen> = seen
            .iter()
            .filter(|s| s.route == "GET /installation/repositories")
            .collect();
        let queries: Vec<&str> = pages.iter().map(|s| s.query.as_str()).collect();
        assert_eq!(
            queries,
            vec![
                "per_page=100&page=1",
                "per_page=100&page=2",
                "per_page=100&page=3"
            ]
        );
        for page in pages {
            assert_eq!(page.authorization, "Bearer installation-token-4242");
            assert_eq!(page.api_version, GITHUB_API_VERSION);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_full_last_page_is_followed_by_one_more_ask() -> TestResult {
        let mock = MockGitHub::new(100, 0, None);
        let base = mock.serve().await?;
        let repos = client_of(&base)?
            .list_installation_repositories("4242")
            .await?;
        assert_eq!(repos.len(), 100);
        let asks = mock
            .seen()
            .iter()
            .filter(|s| s.route == "GET /installation/repositories")
            .count();
        assert_eq!(asks, 2, "page 2 comes back empty and ends the list");
        Ok(())
    }

    #[tokio::test]
    async fn an_error_on_any_page_fails_the_list_instead_of_answering_part_of_it() -> TestResult {
        for status in [401_u16, 403, 502] {
            let mock = MockGitHub::new(250, 0, Some((2, status)));
            let base = mock.serve().await?;
            let result = client_of(&base)?
                .list_installation_repositories("4242")
                .await;
            let Err(DomainError::BadData(message)) = result else {
                return Err(format!("HTTP {status} on page 2 must fail, got {result:?}").into());
            };
            assert!(
                message.contains(&format!("HTTP {status} on page 2")),
                "{message}"
            );
            assert!(message.contains("installation 4242"), "{message}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_installation_token_fails_the_list() -> TestResult {
        let mock = MockGitHub::new(5, 0, None);
        let base = mock.serve().await?;
        let client = client_of(&base)?;
        let result = client.list_installation_repositories("gone").await;
        let Err(DomainError::BadData(message)) = result else {
            return Err(format!("a 404 token must fail, got {result:?}").into());
        };
        assert_eq!(message, INSTALLATION_NOT_FOUND_MESSAGE);

        let result = client.list_installation_repositories("broken").await;
        let Err(DomainError::BadData(message)) = result else {
            return Err(format!("a 500 token must fail, got {result:?}").into());
        };
        assert!(
            message.contains("installation broken") && message.contains("Internal Server Error"),
            "{message}"
        );
        assert!(
            !mock
                .seen()
                .iter()
                .any(|s| s.route == "GET /installation/repositories"),
            "no list is asked for without a token"
        );
        Ok(())
    }

    #[tokio::test]
    async fn every_page_of_a_persons_installations_is_read_and_an_error_says_so() -> TestResult {
        let mock = MockGitHub::new(1, 120, None);
        let base = mock.serve().await?;
        let installations = client_of(&base)?
            .list_installations_for_oauth_code("oauth-code")
            .await?;
        assert_eq!(installations.len(), 120);
        assert_eq!(installations[119].installation_id, "5120");
        assert_eq!(installations[119].account_login, "org-120");
        let seen = mock.seen();
        let pages: Vec<&Seen> = seen
            .iter()
            .filter(|s| s.route == "GET /user/installations")
            .collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1].query, "per_page=100&page=2");
        assert_eq!(pages[1].authorization, "Bearer user-token");
        assert_eq!(pages[1].api_version, GITHUB_API_VERSION);

        let failing = MockGitHub::new(1, 120, Some((2, 500)));
        let base = failing.serve().await?;
        let result = client_of(&base)?
            .list_installations_for_oauth_code("oauth-code")
            .await;
        assert!(
            matches!(
                &result,
                Err(DomainError::BadData(message)) if message == GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE
            ),
            "{result:?}"
        );
        // Whether a person administers an installation is never answered from a part.
        let verified = client_of(&base)?
            .verify_user_controls_installation("oauth-code", "5001")
            .await;
        assert!(verified.is_err(), "{verified:?}");
        Ok(())
    }

    /// Connecting an installation gives a project write access to all of its repositories, so it
    /// takes admin on each of them: GitHub lists the installation to anybody who may read one.
    #[tokio::test]
    async fn only_an_admin_of_every_repository_may_connect_an_organizations_installation(
    ) -> TestResult {
        for (repositories, sees, reads_from, may_connect) in [
            // An owner of the organization: admin on all of them, on two pages.
            (150, None, usize::MAX, true),
            (100, None, usize::MAX, true),
            (1, None, usize::MAX, true),
            // Admin on the first page, but only read on one of the second.
            (150, None, 120, false),
            // Somebody who may read one repository, and one who administers that one.
            (150, Some(1), 1, false),
            (150, Some(1), usize::MAX, false),
            // All but one.
            (150, Some(149), usize::MAX, false),
            // An installation that reaches nothing has nobody who administers it.
            (0, None, usize::MAX, false),
        ] {
            let case = format!("{repositories} {sees:?} {reads_from}");
            let mock = MockGitHub::new(repositories, 1, None).with_access(|access| {
                access.sees = sees;
                access.reads_from = reads_from;
            });
            let base = mock.serve().await?;
            let client = client_of(&base)?;
            let offered = client
                .list_installations_for_oauth_code("oauth-code")
                .await?;
            assert_eq!(!offered.is_empty(), may_connect, "{case}");
            assert_eq!(
                client
                    .verify_user_controls_installation("oauth-code", "5001")
                    .await?,
                may_connect,
                "{case}"
            );
            // One that is not listed to the person at all.
            assert!(
                !client
                    .verify_user_controls_installation("oauth-code", "9999")
                    .await?,
                "{case}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_personal_accounts_installation_is_connected_by_its_owner() -> TestResult {
        for (account_type, account, may_connect) in [
            ("User", 42, true),
            // A collaborator with admin on every repository, but not the account's owner.
            ("User", 43, false),
            // No kind of account GitHub has told of.
            ("Enterprise", 42, false),
            ("", 42, false),
        ] {
            let mock = MockGitHub::new(3, 1, None).with_access(|access| {
                access.account_type = account_type;
                access.first_account = account;
            });
            let base = mock.serve().await?;
            let client = client_of(&base)?;
            assert_eq!(
                client
                    .verify_user_controls_installation("oauth-code", "5001")
                    .await?,
                may_connect,
                "{account_type} {account}"
            );
            assert_eq!(
                client
                    .list_installations_for_oauth_code("oauth-code")
                    .await?
                    .len(),
                usize::from(may_connect),
                "{account_type} {account}"
            );
        }
        Ok(())
    }

    /// What GitHub does not say is no yes.
    #[tokio::test]
    async fn an_access_github_cannot_tell_is_refused() -> TestResult {
        let unknown_person =
            MockGitHub::new(3, 1, None).with_access(|access| access.user_failure = Some(502));
        let unread_repositories = MockGitHub::new(150, 1, Some((2, 403)));
        for mock in [unknown_person, unread_repositories] {
            let base = mock.serve().await?;
            let client = client_of(&base)?;
            let verified = client
                .verify_user_controls_installation("oauth-code", "5001")
                .await;
            assert!(
                matches!(verified, Err(DomainError::BadData(_))),
                "{verified:?}"
            );
            let listed = client.list_installations_for_oauth_code("oauth-code").await;
            assert!(matches!(listed, Err(DomainError::BadData(_))), "{listed:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn github_webhook_verifies_hmac_and_handles_install_deployment_and_release_events(
    ) -> TestResult {
        let store = Arc::new(InMemoryCoreStore::new());
        let pid = Uuid::new_v4().to_string();
        store.insert_project(ProjectRecord::new(pid.clone(), "GHProj"));
        store.bind_project_github_installation(&pid, "777").await?;

        let secret = "whsec_test_github_1234";
        let cfg = CoreDomainConfig {
            github_webhook_secret: Some(secret.to_string()),
            ..CoreDomainConfig::default()
        };
        let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::new("gh-test-jwt"));
        let mut state = CoreDomainState::with_in_memory_providers(
            cfg,
            auth,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        #[derive(Debug)]
        struct WebhookTestGitHubClient(std::sync::Mutex<Vec<GitHubInstallationRepository>>);
        #[async_trait::async_trait]
        impl GitHubClient for WebhookTestGitHubClient {
            async fn verify_user_controls_installation(
                &self,
                _: &str,
                _: &str,
            ) -> Result<bool, DomainError> {
                Ok(true)
            }
            async fn list_installation_repositories(
                &self,
                _: &str,
            ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
                Ok(self.0.lock().map(|g| g.clone()).unwrap_or_default())
            }
        }
        let gh_mock = Arc::new(WebhookTestGitHubClient(std::sync::Mutex::new(vec![
            GitHubInstallationRepository {
                external_id: None,
                organization_name: "acme".to_string(),
                repository_name: "api".to_string(),
                full_name: "acme/api".to_string(),
                description: None,
                default_branch: "trunk".to_string(),
                html_url: "https://github.com/acme/api".to_string(),
            },
        ])));
        state.github_client = Arc::clone(&gh_mock) as Arc<dyn GitHubClient>;
        state.cache = Some(Arc::new(ou_cache::LocalCacheBackend::new(64)));

        let sign = |body: &[u8]| -> Result<String, Box<dyn std::error::Error>> {
            let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
            let tag = hmac::sign(&key, body);
            Ok(format!("sha256={}", hex::encode(tag.as_ref())))
        };

        // Missing & invalid signature refused
        let empty_hdrs = HeaderMap::new();
        assert!(
            handle_github_webhook(&state, &empty_hdrs, Bytes::from_static(b"{}"))
                .await
                .is_err()
        );
        let mut bad_hdrs = HeaderMap::new();
        bad_hdrs.insert("x-hub-signature-256", "sha256=deadbeef".parse()?);
        assert!(
            handle_github_webhook(&state, &bad_hdrs, Bytes::from_static(b"{}"))
                .await
                .is_err()
        );

        // installation.created imports repositories
        let install_body = Bytes::from(
            json!({
                "action": "created",
                "installation": { "id": 777 },
                "repositories": [{ "full_name": "acme/api", "name": "api", "default_branch": "main" }]
            })
            .to_string(),
        );
        let mut h = HeaderMap::new();
        h.insert("x-hub-signature-256", sign(&install_body)?.parse()?);
        h.insert("x-github-event", "installation".parse()?);
        h.insert("x-github-delivery", "del-inst-1".parse()?);
        let res = handle_github_webhook(&state, &h, install_body).await?;
        assert_eq!(res.0["success"], true);
        assert!(store
            .find_connected_github_repository("777", "acme", "api")
            .await?
            .is_some());

        // deployment_status recorded once, then deduped on second delivery
        let ds_body = Bytes::from(
            json!({
                "action": "created",
                "installation": { "id": 777 },
                "repository": { "full_name": "acme/api", "name": "api", "owner": { "login": "acme" } },
                "deployment": { "id": 91, "sha": "abc1234", "environment": "production", "ref": "main" },
                "deployment_status": { "id": 501, "state": "success", "description": "Deployed" }
            })
            .to_string(),
        );
        let mut h_ds = HeaderMap::new();
        h_ds.insert("x-hub-signature-256", sign(&ds_body)?.parse()?);
        h_ds.insert("x-github-event", "deployment_status".parse()?);
        h_ds.insert("x-github-delivery", "del-ds-1".parse()?);
        let r1 = handle_github_webhook(&state, &h_ds, ds_body.clone()).await?;
        assert_eq!(r1.0["success"], true);
        let r2 = handle_github_webhook(&state, &h_ds, ds_body).await?;
        assert_eq!(r2.0["success"], true);

        // release published recorded once, then deduped
        let rel_body = Bytes::from(
            json!({
                "action": "published",
                "installation": { "id": 777 },
                "repository": { "full_name": "acme/api", "name": "api", "owner": { "login": "acme" } },
                "release": { "id": 801, "tag_name": "v1.2.3", "name": "Release 1.2.3", "draft": false, "prerelease": false }
            })
            .to_string(),
        );
        let mut h_rel = HeaderMap::new();
        h_rel.insert("x-hub-signature-256", sign(&rel_body)?.parse()?);
        h_rel.insert("x-github-event", "release".parse()?);
        h_rel.insert("x-github-delivery", "del-rel-1".parse()?);
        let _ = handle_github_webhook(&state, &h_rel, rel_body.clone()).await?;
        let _ = handle_github_webhook(&state, &h_rel, rel_body).await?;

        // installation_repositories added & removed
        if let Ok(mut repos) = gh_mock.0.lock() {
            repos.push(GitHubInstallationRepository {
                external_id: None,
                organization_name: "acme".to_string(),
                repository_name: "web".to_string(),
                full_name: "acme/web".to_string(),
                description: None,
                default_branch: "develop".to_string(),
                html_url: "https://github.com/acme/web".to_string(),
            });
        }
        let ir_body = Bytes::from(
            json!({
                "action": "added",
                "installation": { "id": 777 },
                "repositories_added": [{ "full_name": "acme/web", "name": "web" }],
                "repositories_removed": [{ "full_name": "acme/api" }]
            })
            .to_string(),
        );
        let mut h_ir = HeaderMap::new();
        h_ir.insert("x-hub-signature-256", sign(&ir_body)?.parse()?);
        h_ir.insert("x-github-event", "installation_repositories".parse()?);
        let _ = handle_github_webhook(&state, &h_ir, ir_body).await?;
        assert!(store
            .find_connected_github_repository("777", "acme", "web")
            .await?
            .is_some());
        assert!(store
            .find_connected_github_repository("777", "acme", "api")
            .await?
            .is_none());
        Ok(())
    }

    /// A deployment or a release that PostgreSQL or ClickHouse did not take is told as failed,
    /// which GitHub shows, and is recorded once when it is sent again.
    #[tokio::test]
    async fn a_change_a_database_did_not_take_is_recorded_when_it_is_sent_again() -> TestResult {
        const SECRET: &str = "whsec_test_github_5678";

        async fn sent(
            state: &CoreDomainState,
            event: &'static str,
            body: &Bytes,
        ) -> Result<Json<Value>, DomainError> {
            let mut headers = HeaderMap::new();
            if let Ok(signature) = ou_http_kit::sign_oneuptime_webhook(SECRET, body).parse() {
                headers.insert("x-hub-signature-256", signature);
            }
            headers.insert("x-github-event", HeaderValue::from_static(event));
            headers.insert("x-github-delivery", HeaderValue::from_static(event));
            handle_github_webhook(state, &headers, body.clone()).await
        }

        let connected = Arc::new(InMemoryCoreStore::new());
        let project_id = Uuid::new_v4().to_string();
        connected.insert_project(ProjectRecord::new(project_id.clone(), "Shop"));
        connected
            .bind_project_github_installation(&project_id, "777")
            .await?;
        let repository = GitHubInstallationRepository {
            external_id: None,
            organization_name: "acme".to_string(),
            repository_name: "api".to_string(),
            full_name: "acme/api".to_string(),
            description: None,
            default_branch: "main".to_string(),
            html_url: "https://github.com/acme/api".to_string(),
        };
        connected
            .import_github_repositories_for_project(&project_id, "777", &[repository])
            .await?;
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                github_webhook_secret: Some(SECRET.to_string()),
                ..CoreDomainConfig::default()
            },
            Arc::new(InMemoryAuthResolver::new("gh-test-jwt")),
            Arc::clone(&connected) as Arc<dyn CoreStore>,
        );
        state.atomic_cache = Some(Arc::new(ou_cache::LocalCacheBackend::new(64)));
        let closed =
            PgPoolOptions::new().connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let clickhouse = Arc::new(ClickHouseClient::new(ClickHouseConfig::new(
            "http://127.0.0.1:1",
        ))?);

        let deployment = json!({
            "action": "created",
            "installation": { "id": 777 },
            "repository": { "full_name": "acme/api" },
            "deployment": { "id": 91, "sha": "abc1234", "environment": "production", "ref": "main" },
            "deployment_status": { "id": 501, "state": "success", "description": "Deployed" },
        });
        let release = json!({
            "action": "published",
            "installation": { "id": 777 },
            "repository": { "full_name": "acme/api" },
            "release": { "id": 801, "tag_name": "v1.2.3", "name": "1.2.3", "draft": false },
        });
        for (event, payload, recorded) in [
            (
                "deployment_status",
                deployment,
                "deployment-status-recorded",
            ),
            ("release", release, "release-recorded"),
        ] {
            let body = Bytes::from(payload.to_string());
            state.store = Arc::new(PgCoreStore::new(closed.clone()));
            let without_postgres = sent(&state, event, &body).await;
            state.store = Arc::clone(&connected) as Arc<dyn CoreStore>;
            state.clickhouse = Some(Arc::clone(&clickhouse));
            let without_clickhouse = sent(&state, event, &body).await;
            for failed in [without_postgres, without_clickhouse] {
                assert!(
                    matches!(failed, Err(DomainError::ServiceUnavailable(_))),
                    "{event}: {failed:?}"
                );
            }
            state.clickhouse = None;
            for outcome in [recorded, "duplicate-delivery"] {
                let answer = sent(&state, event, &body).await?;
                assert_eq!(answer.0["outcome"], outcome, "{event}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn create_oauth_state_returns_service_unavailable_without_cache() {
        let store = Arc::new(InMemoryCoreStore::new());
        let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::new("gh-no-cache"));
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            auth,
            store as Arc<dyn CoreStore>,
        );
        state.cache = None;
        state.atomic_cache = None;

        let err = oauth_state::create_oauth_state(
            &state,
            &HeaderMap::new(),
            WorkspaceOAuthFlow::GitHubAppInstall,
            "proj-1",
            "user-1",
            Vec::new(),
        )
        .await
        .err();
        assert!(
            matches!(err, Some(DomainError::ServiceUnavailable(_))),
            "expected ServiceUnavailable when cache is missing, got {err:?}"
        );
    }

    #[tokio::test]
    async fn not_served_providers_refuse_domain_probe_and_github_methods() {
        let txt = NotServed.check_txt("acme.test", "tok", 0).await.err();
        assert!(
            matches!(txt, Some(DomainError::BadData(ref m)) if m == TXT_CHECK_NOT_SERVED_MESSAGE),
            "{txt:?}"
        );
        let refresh = NotServed
            .trigger_monitor_refresh("proj-1", "mon-1")
            .await
            .err();
        assert!(
            matches!(refresh, Some(DomainError::BadData(ref m)) if m == MONITOR_REFRESH_NOT_SERVED_MESSAGE),
            "{refresh:?}"
        );
        assert!(matches!(
            NotServed.list_installations_for_oauth_code("code").await,
            Err(DomainError::ServiceUnavailable(_))
        ));
        assert!(matches!(
            NotServed
                .verify_user_controls_installation("code", "100")
                .await,
            Err(DomainError::ServiceUnavailable(_))
        ));
        assert!(matches!(
            NotServed.list_installation_repositories("100").await,
            Err(DomainError::ServiceUnavailable(_))
        ));
    }
}
