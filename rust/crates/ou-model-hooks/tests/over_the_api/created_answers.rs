//! What a create answers (#17081): nothing of the record that nobody may read, which no read
//! gives either - what the links in a subscriber's emails prove it with, an invited reader's
//! reset token, the credentials of a mail server or of a repository's webhook. To an
//! administrator of the installation, also what only they may read.

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

async fn status_page(server: &Server) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    let sql = r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
                 VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#;
    sqlx::query(sql)
        .bind(&id)
        .bind(&server.project)
        .execute(&server.pool)
        .await?;
    Ok(id)
}

/// Whether the row `id` of `table` keeps something in `column`.
async fn is_kept(server: &Server, table: &str, id: &str, column: &str) -> TestResult<bool> {
    let sql = format!(r#"SELECT "{column}" IS NOT NULL FROM "{table}" WHERE "_id" = $1::uuid"#);
    Ok(sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(&server.pool)
        .await?)
}

#[tokio::test]
async fn the_answer_of_a_create_holds_no_secret_nobody_may_read() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let page = status_page(&server).await?;
    let dashboard = json!({"name": "Ops"});
    let dashboard = server.create(&owner, "/dashboard", dashboard).await?;
    let form = json!({"name": "Ask us", "targetType": "Incident"});
    let form = server.create(&owner, "/form", form).await?;
    let made_by_us: &[&str] = &["unsubscribeToken", "subscriptionConfirmationToken"];
    let reset: &[&str] = &["resetPasswordToken", "resetPasswordExpires"];
    let cases: [(&str, &str, Value, &[&str]); 9] = [
        (
            "/status-page-subscriber",
            "StatusPageSubscriber",
            json!({"statusPageId": page, "subscriberEmail": "reader@example.com"}),
            made_by_us,
        ),
        (
            "/status-page-subscriber",
            "StatusPageSubscriber",
            json!({
                "statusPageId": page,
                "slackWorkspaceName": "acme",
                "slackIncomingWebhookUrl": "https://hooks.slack.com/services/T0/B0/x",
            }),
            &["slackIncomingWebhookUrl", "unsubscribeToken"],
        ),
        (
            "/status-page-subscriber",
            "StatusPageSubscriber",
            json!({
                "statusPageId": page,
                "microsoftTeamsWorkspaceName": "acme",
                "microsoftTeamsIncomingWebhookUrl": "https://acme.webhook.office.com/webhookb2/x",
            }),
            &["microsoftTeamsIncomingWebhookUrl", "unsubscribeToken"],
        ),
        (
            "/status-page-private-user",
            "StatusPagePrivateUser",
            json!({"statusPageId": page, "email": "reader@example.com"}),
            reset,
        ),
        (
            "/dashboard-private-user",
            "DashboardPrivateUser",
            json!({"dashboardId": dashboard, "email": "reader@example.com"}),
            reset,
        ),
        (
            "/form-private-user",
            "FormPrivateUser",
            json!({"formId": form, "email": "reader@example.com"}),
            reset,
        ),
        (
            "/smtp-config",
            "ProjectSMTPConfig",
            json!({
                "name": "Mail",
                "hostname": "mail.example.com",
                "port": 587,
                "secure": true,
                "username": "ops",
                "password": "not-read-again",
                "fromEmail": "ops@example.com",
                "fromName": "Ops",
            }),
            &["password"],
        ),
        (
            "/code-repository",
            "CodeRepository",
            json!({
                "name": "api",
                "organizationName": "acme",
                "repositoryName": "api",
                "repositoryHostedAt": "GitHub",
                "secretToken": "not-read-again",
            }),
            &["secretToken"],
        ),
        (
            "/monitor-secret",
            "MonitorSecret",
            json!({"name": "token", "secretValue": "not-read-again"}),
            &["secretValue"],
        ),
    ];
    for (path, table, data, secrets) in cases {
        let (status, answer) = server
            .ask(&owner, Method::POST, path, json!({ "data": data }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{path} {answer}");
        let id = answer["_id"].as_str().ok_or("no id")?;
        for secret in secrets {
            assert_eq!(answer.get(*secret), None, "{path} answers {secret}");
            assert!(
                is_kept(&server, table, id, secret).await?,
                "{path}: no {secret}"
            );
        }
    }
    Ok(())
}

/// Whether a probe is a global one, and a global OIDC provider but for its secret: no permission
/// reads them, an administrator of the installation does (#20030).
#[tokio::test]
async fn an_administrator_is_answered_what_only_they_may_read() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let admin = server.person(true).await?;
    server.confirms(&admin).await?;
    let probe = json!({ "data": { "name": "Frankfurt", "isGlobalProbe": true } });
    let (status, answer) = server.ask(&admin, Method::POST, "/probe", probe).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isGlobalProbe"], json!(true), "{answer}");

    let provider = json!({ "data": {
        "name": "Okta",
        "description": "How everybody signs in",
        "discoveryURL": "https://idp.example.com/.well-known/openid-configuration",
        "issuerURL": "https://idp.example.com",
        "clientId": "oneuptime",
        "clientSecret": "not-read-again",
        "scopes": "openid email profile",
        "emailClaimName": "email",
        "nameClaimName": "name",
    }});
    let (status, answer) = server
        .ask(&admin, Method::POST, "/global-oidc", provider)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["name"], json!("Okta"), "{answer}");
    assert_eq!(answer["clientId"], json!("oneuptime"), "{answer}");
    assert_eq!(answer["isEnabled"], json!(false), "{answer}");
    assert_eq!(answer.get("clientSecret"), None, "{answer}");
    let id = answer["_id"].as_str().ok_or("no id")?;
    assert!(is_kept(&server, "GlobalOIDC", id, "clientSecret").await?);

    // Whoever makes a probe of their project is answered it as they may read it.
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let probe = json!({ "data": { "name": "Our own" } });
    let (status, answer) = server.ask(&owner, Method::POST, "/probe", probe).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["name"], json!("Our own"), "{answer}");
    assert_eq!(answer.get("isGlobalProbe"), None, "{answer}");
    Ok(())
}

#[tokio::test]
async fn nobody_chooses_what_a_subscribers_links_prove_it_with() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let admin = server.person(true).await?;
    let page = status_page(&server).await?;
    let subscriber = |email: &str, token: &str| {
        json!({ "data": {
            "statusPageId": page,
            "subscriberEmail": email,
            token: "one-somebody-knows",
        }})
    };
    let path = "/status-page-subscriber";
    let named = subscriber("a@example.com", "unsubscribeToken");
    assert_eq!(
        server.ask(&owner, Method::POST, path, named).await?,
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "User is not allowed to create on unsubscribeToken column of Status Page Subscriber. No permission allows it: the column is set by the server, not by a request." })
        )
    );
    // The other is left out, and a server admin's are written over.
    for (caller, email, token) in [
        (&owner, "b@example.com", "subscriptionConfirmationToken"),
        (&admin, "c@example.com", "subscriptionConfirmationToken"),
        (&admin, "d@example.com", "unsubscribeToken"),
    ] {
        let (status, answer) = server
            .ask(caller, Method::POST, path, subscriber(email, token))
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let chosen: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageSubscriber"
           WHERE "subscriptionConfirmationToken" = 'one-somebody-knows'
              OR "unsubscribeToken" = 'one-somebody-knows'
              OR "subscriptionConfirmationToken" IS NULL
              OR "unsubscribeToken" IS NULL"#,
    )
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(chosen, 0);
    Ok(())
}
