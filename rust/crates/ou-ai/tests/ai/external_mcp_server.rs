//! A project's own MCP servers on PostgreSQL: saved only with settings OneUptime can use, in
//! Node's words (`ExternalMcpServerService`), and tested through
//! `POST /api/external-mcp-server/test` by who Node lets test them, the check written to the
//! server's row as Node writes it (`ExternalMcpServerAPI`, `ExternalMcpServerCheck`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use futures::future::join_all;
use http_body_util::BodyExt;
use ou_ai::external_mcp::access::{
    external_mcp_server_test_refusal_message, EXTERNAL_MCP_SERVER_ID_REQUIRED_MESSAGE,
    EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE,
};
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::hooks::external_mcp_server::{
    EXTERNAL_MCP_SERVER_AUTH_TYPE_MESSAGE, EXTERNAL_MCP_SERVER_HEADERS_NOT_JSON_MESSAGE,
    EXTERNAL_MCP_SERVER_LIMIT_MESSAGE,
};
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::store::memory::InMemoryProject;
use ou_ai::{LLMProviderConfig, LlmType};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{DbError, InteractionProps, PgService, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Map, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{encryption_secret, Backing, Stores, TestResult, OTHER_PROJECT, PROJECT, USER};
use crate::external_mcp_client::{fake_mcp, settings_reaching_loopback, Answers, TOKEN};
use crate::hooks::{member, object, registry, service, table};

/// The text Node refuses a test with when the caller may not change MCP servers.
const TEST_REFUSED: &str = "You do not have permission to test this MCP server. You need one of these permissions: Project Owner, Project Admin.";

/// A server `props` saves with `data` (the project's, named "kagent", unless `data` says).
async fn save(
    service: &PgService,
    data: Value,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let mut row = object(json!({"projectId": PROJECT.to_string(), "name": "kagent"}));
    row.extend(object(data));
    let created = service
        .create(
            table("ExternalMcpServer").map_err(DbError::Database)?,
            row,
            props,
            Vec::new(),
        )
        .await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

/// `props`'s edit of the server `id`.
async fn edit(
    service: &PgService,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let id = Uuid::parse_str(id).map_err(|error| DbError::Database(error.to_string()))?;
    service
        .update_one_by_id(
            table("ExternalMcpServer").map_err(DbError::Database)?,
            id,
            object(data),
            None,
            props,
        )
        .await?;
    Ok(())
}

/// The server `id` as its row holds it, its secrets read.
async fn row(
    service: &PgService,
    id: &str,
) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    let select = object(json!({
        "_id": true, "name": true, "url": true, "authType": true, "bearerToken": true,
        "headers": true, "oauthTokenUrl": true, "oauthClientId": true,
        "oauthClientSecret": true, "oauthScope": true, "oauthAudience": true,
        "toolCallTimeoutInSeconds": true, "lastCheckedAt": true, "lastConnectedAt": true,
        "lastError": true, "transport": true, "serverName": true, "serverVersion": true,
        "protocolVersion": true, "tools": true,
    }));
    let found = service
        .find_one_by_id(
            table("ExternalMcpServer")?,
            Uuid::parse_str(id)?,
            Some(&select),
            &InteractionProps::root(),
        )
        .await?
        .ok_or("no server")?;
    Ok(found.into_iter().collect())
}

#[tokio::test]
async fn a_server_is_saved_only_with_settings_oneuptime_can_use() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let admin = member(USER, &["ProjectAdmin"]);
    let url = "https://mcp.example.com/mcp";
    for (data, message) in [
        (json!({}), "The MCP server's URL is required.".to_string()),
        (
            json!({"url": "mcp.example.com"}),
            "The MCP server's URL is not a valid URL. Use the full address, such as https://mcp.example.com/mcp.".to_string(),
        ),
        (
            json!({"url": "ftp://mcp.example.com/mcp"}),
            "The MCP server's URL must start with https:// or http://.".to_string(),
        ),
        (
            json!({"url": "https://ops:pw@mcp.example.com/mcp"}),
            "The MCP server's URL cannot hold a user name or password. Put the sign-in under Authentication instead.".to_string(),
        ),
        (
            json!({"url": url, "authType": "Kerberos"}),
            EXTERNAL_MCP_SERVER_AUTH_TYPE_MESSAGE.to_string(),
        ),
        (
            json!({"url": url, "authType": "BearerToken", "bearerToken": "   "}),
            "The token is required.".to_string(),
        ),
        (
            json!({"url": url, "authType": "BearerToken", "bearerToken": "tok\nen"}),
            "The token cannot hold a line break or another control character.".to_string(),
        ),
        (
            json!({"url": url, "authType": "Headers", "headers": "{not json"}),
            EXTERNAL_MCP_SERVER_HEADERS_NOT_JSON_MESSAGE.to_string(),
        ),
        (
            json!({"url": url, "authType": "Headers", "headers": {}}),
            "Add at least one header, such as X-API-Key, with its value.".to_string(),
        ),
        (
            json!({"url": url, "authType": "Headers", "headers": {"Mcp-Session-Id": "s"}}),
            "OneUptime sets the Mcp-Session-Id header itself. Remove it from the headers."
                .to_string(),
        ),
        (
            json!({"url": url, "authType": "OAuthClientCredentials", "oauthClientId": "c", "oauthClientSecret": "secret"}),
            "The token URL is required.".to_string(),
        ),
        (
            json!({"url": url, "authType": "OAuthClientCredentials", "oauthTokenUrl": "https://auth.example.com/token", "oauthClientSecret": "secret"}),
            "The client ID is required.".to_string(),
        ),
        (
            json!({"url": url, "toolCallTimeoutInSeconds": "0"}),
            "The tool call timeout must be a whole number of seconds from 1 to 3600. Leave it empty for the default.".to_string(),
        ),
        (
            json!({"url": url, "headers": {"_oneuptimeRunnerProxy": {"runnerId": "not-a-runner"}}}),
            "Runner proxy configuration requires a valid runnerId UUID.".to_string(),
        ),
    ] {
        let refused = save(service, data.clone(), &admin).await;
        assert_eq!(refused, Err(DbError::BadData(message)), "{data}");
    }
    let servers = table("ExternalMcpServer")?;
    assert_eq!(
        crate::hooks::ids_read(service, servers, json!({}), &InteractionProps::root())
            .await?
            .len(),
        0
    );

    // A project has at most 20.
    for _ in 0..20 {
        save(service, json!({"url": url}), &InteractionProps::root()).await?;
    }
    assert_eq!(
        save(service, json!({"url": url}), &admin).await,
        Err(DbError::BadData(
            "A project can have at most 20 MCP servers. Remove one you no longer use first."
                .to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn servers_added_together_stay_within_a_projects_limit() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    for project in [PROJECT, OTHER_PROJECT] {
        stores
            .add_project(project, &InMemoryProject::default())
            .await?;
    }
    let service = service(&stores)?;
    let root = InteractionProps::root();
    let server = |project: Uuid| json!({"projectId": project.to_string(), "url": "https://mcp.example.com/mcp"});

    let mut added = 0;
    for answer in join_all((0..25).map(|_| save(service, server(PROJECT), &root))).await {
        match answer {
            Ok(_) => added += 1,
            Err(refused) => assert_eq!(
                refused,
                DbError::BadData(EXTERNAL_MCP_SERVER_LIMIT_MESSAGE.to_string())
            ),
        }
    }
    assert_eq!(added, 20);
    // Another project has a limit of its own.
    save(service, server(OTHER_PROJECT), &root).await?;
    Ok(())
}

#[tokio::test]
async fn a_saved_server_keeps_its_values_trimmed_and_only_its_own_sign_in() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let admin = member(USER, &["ProjectAdmin"]);
    let runner = Uuid::new_v4().to_string();

    // No authentication given is None; a timeout given as text is a number.
    let plain = save(
        service,
        json!({"url": "  https://mcp.example.com/mcp  ", "name": " kagent ", "bearerToken": "left-over", "toolCallTimeoutInSeconds": " 120 "}),
        &admin,
    )
    .await?;
    let saved = row(service, &plain).await?;
    assert_eq!(
        (
            &saved["url"],
            &saved["name"],
            &saved["authType"],
            &saved["bearerToken"],
            &saved["toolCallTimeoutInSeconds"],
        ),
        (
            &json!("https://mcp.example.com/mcp"),
            &json!("kagent"),
            &json!("None"),
            &Value::Null,
            &json!(120),
        )
    );

    // A bearer token keeps its token alone; the Runner proxy settings stay in the headers.
    let bearer = save(
        service,
        json!({
            "url": "https://mcp.example.com/mcp", "authType": "BearerToken",
            "bearerToken": "  tok-1234  ", "oauthClientId": "stale", "oauthScope": "",
            "headers": {"X-Tenant": "a", "_oneuptimeRunnerProxy": {"runnerId": runner, "transportMode": "PrivateHttp"}},
        }),
        &admin,
    )
    .await?;
    let saved = row(service, &bearer).await?;
    assert_eq!(
        (
            &saved["bearerToken"],
            &saved["oauthClientId"],
            &saved["oauthScope"],
            &saved["headers"],
        ),
        (
            &json!("tok-1234"),
            &Value::Null,
            &Value::Null,
            &json!({"_oneuptimeRunnerProxy": {"runnerId": runner, "transportMode": "PrivateHttp"}}),
        )
    );

    // Headers given as text are read as JSON, each name and value trimmed.
    let headers = save(
        service,
        json!({"url": "https://mcp.example.com/mcp", "authType": "Headers", "headers": "{\" X-API-Key \": \" k-1 \", \"X-Tenant\": \"t \"}"}),
        &admin,
    )
    .await?;
    let saved = row(service, &headers).await?;
    assert_eq!(
        saved["headers"],
        json!({"X-API-Key": "k-1", "X-Tenant": "t"})
    );

    // A header without a value is refused, not dropped: Node never saves it.
    let empty = save(
        service,
        json!({"url": "https://mcp.example.com/mcp", "authType": "Headers", "headers": {"X-API-Key": "k-1", "X-Empty": " "}}),
        &admin,
    )
    .await;
    assert_eq!(
        empty.map_err(|error| error.to_string()),
        Err(DbError::BadData("The X-Empty header needs a value.".to_string()).to_string())
    );
    Ok(())
}

#[tokio::test]
async fn an_edit_is_checked_against_what_the_server_holds() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let admin = member(USER, &["ProjectAdmin"]);
    let id = save(
        service,
        json!({"url": "https://mcp.example.com/mcp", "authType": "BearerToken", "bearerToken": "tok-1234"}),
        &admin,
    )
    .await?;

    // A secret left empty keeps the stored one, as the form never shows it.
    edit(
        service,
        &id,
        json!({"bearerToken": "", "name": "renamed"}),
        &admin,
    )
    .await?;
    let saved = row(service, &id).await?;
    assert_eq!(
        (&saved["bearerToken"], &saved["name"]),
        (&json!("tok-1234"), &json!("renamed"))
    );

    // What the server would then lack is refused, in Node's words.
    for (data, message) in [
        (
            json!({"authType": "OAuthClientCredentials"}),
            "The token URL is required.",
        ),
        (
            json!({"url": "ftp://mcp.example.com"}),
            "The MCP server's URL must start with https:// or http://.",
        ),
        (json!({"authType": "Basic"}), EXTERNAL_MCP_SERVER_AUTH_TYPE_MESSAGE),
        (
            json!({"toolCallTimeoutInSeconds": 3601}),
            "The tool call timeout must be a whole number of seconds from 1 to 3600. Leave it empty for the default.",
        ),
    ] {
        assert_eq!(
            edit(service, &id, data.clone(), &admin).await,
            Err(DbError::BadData(message.to_string())),
            "{data}"
        );
    }

    // A new token replaces the stored one, trimmed.
    edit(service, &id, json!({"bearerToken": " tok-5678 "}), &admin).await?;
    assert_eq!(row(service, &id).await?["bearerToken"], json!("tok-5678"));

    // Switching to None takes the token away, so it never stays behind a server that no
    // longer sends it.
    edit(service, &id, json!({"authType": "None"}), &admin).await?;
    let saved = row(service, &id).await?;
    assert_eq!(
        (&saved["authType"], &saved["bearerToken"]),
        (&json!("None"), &Value::Null)
    );
    Ok(())
}

/// The routes over `service`, with who may call them.
struct App {
    router: Router,
    resolver: Arc<InMemoryAuthResolver>,
}

fn app(stores: &Stores) -> Result<App, Box<dyn std::error::Error>> {
    let Backing::Postgres { pool, service, .. } = &stores.backing else {
        return Err("not on PostgreSQL".into());
    };
    let resolver = Arc::new(InMemoryAuthResolver::new(["jwt", "mcp", "key"].join("-")));
    for project in [PROJECT, OTHER_PROJECT] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let state = AiState::new(LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-unused".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    })
    .with_auth_resolver(resolver.clone())
    .with_external_mcp_servers(
        Arc::new(PgExternalMcpServerStore::new(
            pool.clone(),
            Arc::clone(service),
            encryption_secret(),
            None,
        )),
        settings_reaching_loopback(),
    );
    Ok(App {
        router: build_app_pipelines_router(Arc::new(state)),
        resolver,
    })
}

impl App {
    /// A session of a new person holding `permissions` in `project`.
    fn member(
        &self,
        project: Uuid,
        permissions: &[&str],
    ) -> Result<String, Box<dyn std::error::Error>> {
        let user = Uuid::new_v4().to_string();
        self.resolver.set_user_tenant_permissions(
            user.clone(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|p| UserPermission::allow(*p))
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        Ok(self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?)
    }

    /// A project API key of `PROJECT` holding `permission`, issued for reading only.
    fn read_only_key(&self, permission: &str) -> String {
        let key = Uuid::new_v4();
        self.resolver.add_project_api_key(
            key,
            PROJECT.to_string(),
            Uuid::new_v4().to_string(),
            "Read only",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
            true,
        );
        key.to_string()
    }

    /// The answer to a test of what `body` names, asked with `headers`.
    async fn test(
        &self,
        headers: &[(&str, &str)],
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/external-mcp-server/test")
            .header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self
            .router
            .clone()
            .oneshot(request.body(Body::from(serde_json::to_vec(&body)?))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }
}

#[tokio::test]
async fn test_connection_reaches_the_server_and_writes_what_node_writes() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let fake = fake_mcp(Answers::Json, Some(format!("Bearer {TOKEN}"))).await?;
    // Saved through the CRUD API, as the Dashboard saves it: the token encrypted at rest.
    let id = save(
        service,
        json!({"url": fake.url, "authType": "BearerToken", "bearerToken": TOKEN}),
        &member(USER, &["ProjectAdmin"]),
    )
    .await?;
    let app = app(&stores)?;
    let tenant = PROJECT.to_string();
    let owner = format!("Bearer {}", app.member(PROJECT, &["ProjectOwner"])?);
    let headers = [
        ("authorization", owner.as_str()),
        ("tenantid", tenant.as_str()),
    ];

    let (status, check) = app
        .test(&headers, json!({"externalMcpServerId": id}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{check}");
    // The keys the Dashboard reads (`ExternalMcpServerTestApi`).
    assert_eq!(
        (
            &check["isConnected"],
            &check["message"],
            &check["transport"],
            &check["serverName"],
            &check["serverVersion"],
            &check["protocolVersion"],
            &check["toolsLeftOut"],
        ),
        (
            &json!(true),
            &json!("Connected to \"kagent\" over Streamable HTTP. It offers 3 tools, 1 of them only reads."),
            &json!("StreamableHttp"),
            &json!("kAgent tools"),
            &json!("0.7.1"),
            &json!("2025-06-18"),
            &json!(0),
        )
    );
    assert!(check["durationInMs"].is_u64(), "{check}");
    assert!(check.get("failureKind").is_none(), "{check}");
    // The server was signed in to with the token the row keeps.
    assert!(fake
        .seen_rpc("initialize")
        .iter()
        .all(|seen| seen.header("authorization") == Some(format!("Bearer {TOKEN}").as_str())));

    let saved = row(service, &id).await?;
    assert_eq!(
        (
            &saved["lastError"],
            &saved["transport"],
            &saved["serverName"],
            &saved["serverVersion"],
            &saved["protocolVersion"],
            &saved["tools"],
        ),
        (
            &Value::Null,
            &json!("StreamableHttp"),
            &json!("kAgent tools"),
            &json!("0.7.1"),
            &json!("2025-06-18"),
            &check["tools"],
        )
    );
    assert!(!saved["lastCheckedAt"].is_null() && !saved["lastConnectedAt"].is_null());
    let connected_at = saved["lastConnectedAt"].clone();

    // A failed test writes when it was tried and why it failed - and nothing else.
    let failing = fake_mcp(Answers::ServerError, None).await?;
    edit(
        service,
        &id,
        json!({"url": failing.url}),
        &InteractionProps::root(),
    )
    .await?;
    let (status, check) = app
        .test(&headers, json!({"externalMcpServerId": id}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{check}");
    assert_eq!(
        (
            &check["isConnected"],
            &check["failureKind"],
            &check["message"],
            &check["tools"]
        ),
        (
            &json!(false),
            &json!("ServerError"),
            &json!("The server answered with HTTP 500: The database is down."),
            &json!([]),
        )
    );
    let failed = row(service, &id).await?;
    assert_eq!(
        (
            &failed["lastError"],
            &failed["lastConnectedAt"],
            &failed["transport"],
            &failed["tools"],
        ),
        (
            &json!("The server answered with HTTP 500: The database is down."),
            &connected_at,
            &json!("StreamableHttp"),
            &saved["tools"],
        )
    );
    Ok(())
}

#[tokio::test]
async fn only_who_may_change_a_project_s_servers_tests_one_of_them() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let fake = fake_mcp(Answers::Json, None).await?;
    let id = save(service, json!({"url": fake.url}), &InteractionProps::root()).await?;
    let app = app(&stores)?;
    let tenant = PROJECT.to_string();
    let body = json!({"externalMcpServerId": id});

    // Another project's owner: the server is not found, whichever project it names.
    let other_tenant = OTHER_PROJECT.to_string();
    let other_owner = format!("Bearer {}", app.member(OTHER_PROJECT, &["ProjectOwner"])?);
    let answer = app
        .test(
            &[
                ("authorization", other_owner.as_str()),
                ("tenantid", other_tenant.as_str()),
            ],
            body.clone(),
        )
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::BAD_REQUEST,
            json!({"message": EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE})
        )
    );
    let answer = app
        .test(
            &[
                ("authorization", other_owner.as_str()),
                ("tenantid", tenant.as_str()),
            ],
            body.clone(),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{answer:?}");

    // A member who reads the project's servers but may not change them.
    let viewer = format!(
        "Bearer {}",
        app.member(PROJECT, &["ReadExternalMcpServer"])?
    );
    let answer = app
        .test(
            &[
                ("authorization", viewer.as_str()),
                ("tenantid", tenant.as_str()),
            ],
            body.clone(),
        )
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"message": TEST_REFUSED})
        )
    );
    assert_eq!(external_mcp_server_test_refusal_message(), TEST_REFUSED);

    // A key issued for reading only, though its permission could change them.
    let key = app.read_only_key("ProjectOwner");
    let answer = app
        .test(
            &[("apikey", key.as_str()), ("tenantid", tenant.as_str())],
            body.clone(),
        )
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"message": ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE})
        )
    );

    // A test names its server.
    let owner = format!("Bearer {}", app.member(PROJECT, &["ProjectAdmin"])?);
    let headers = [
        ("authorization", owner.as_str()),
        ("tenantid", tenant.as_str()),
    ];
    for (body, message) in [
        (json!({}), EXTERNAL_MCP_SERVER_ID_REQUIRED_MESSAGE),
        (
            json!({"externalMcpServerId": ""}),
            EXTERNAL_MCP_SERVER_ID_REQUIRED_MESSAGE,
        ),
        (
            json!({"externalMcpServerId": 7}),
            EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE,
        ),
        (
            json!({"externalMcpServerId": "not-an-id"}),
            EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE,
        ),
        (
            json!({"externalMcpServerId": Uuid::new_v4().to_string()}),
            EXTERNAL_MCP_SERVER_NOT_FOUND_MESSAGE,
        ),
    ] {
        let answer = app.test(&headers, body.clone()).await?;
        assert_eq!(
            answer,
            (StatusCode::BAD_REQUEST, json!({"message": message})),
            "{body}"
        );
    }
    // Nobody refused reached the server.
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());

    // A project admin may.
    let (status, check) = app.test(&headers, body).await?;
    assert_eq!(
        (status, &check["isConnected"]),
        (StatusCode::OK, &json!(true)),
        "{check}"
    );
    Ok(())
}
