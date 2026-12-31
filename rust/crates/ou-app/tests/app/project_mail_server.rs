//! A project's own mail server can be changed once it is saved, and none of its credentials is
//! given back (#16944). Signed in to in another way, it keeps only the credential of that way
//! (#18925).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use ou_config::EnvSource;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, send, signed_in_owner, Answer, Services,
    TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("project-mail-", "encryption-0123456789");

/// What a mail server is signed in to with. Nobody may read it back.
const CREDENTIALS: [&str; 7] = [
    "password",
    "clientSecret",
    "amazonSesSecretAccessKey",
    "sendgridApiKey",
    "mailgunApiKey",
    "postmarkServerToken",
    "resendApiKey",
];

/// Every setting that decides whether an email arrives, and what it is changed to. The access key
/// comes before the way to sign in that keeps none.
fn changes() -> [(&'static str, Value); 24] {
    [
        ("username", json!("ops-2")),
        ("password", json!("password-2")),
        ("hostname", json!("mail-2.example.com")),
        ("port", json!(2525)),
        ("fromEmail", json!("status-2@example.com")),
        ("secure", json!(false)),
        ("transportType", json!("Microsoft Graph")),
        ("authType", json!("OAuth")),
        ("clientId", json!("client-2")),
        ("clientSecret", json!("client-secret-2")),
        ("tokenUrl", json!("https://login.example.com/token")),
        ("scope", json!("https://graph.example.com/.default")),
        ("oauthProviderType", json!("JWT Bearer")),
        ("amazonSesAccessKeyId", json!("access-key-2")),
        ("amazonSesSecretAccessKey", json!("secret-access-key-2")),
        ("amazonSesRegion", json!("eu-central-1")),
        ("amazonSesAuthenticationType", json!("IAM Role")),
        (
            "amazonSesRoleArn",
            json!("arn:aws:iam::123456789012:role/OneUptimeSes"),
        ),
        ("sendgridApiKey", json!("sendgrid-2")),
        ("mailgunApiKey", json!("mailgun-2")),
        ("mailgunDomain", json!("mg-2.example.com")),
        ("mailgunRegion", json!("EU")),
        ("postmarkServerToken", json!("postmark-2")),
        ("resendApiKey", json!("resend-2")),
    ]
}

/// The credentials that are sent to the address `setting` is a part of, and what is said to who
/// changes it without them.
fn sent_to(setting: &str) -> (&'static [&'static str], &'static str) {
    match setting {
        "hostname" | "port" => (
            &["password", "clientSecret"],
            "Enter the password and the client secret again: saved credentials are only sent to the address they were entered for.",
        ),
        "tokenUrl" => (
            &["clientSecret"],
            "Enter the client secret again: a saved client secret is only sent to the address it was entered for.",
        ),
        _ => (&[], ""),
    }
}

/// What the server answers the caller that `headers` name when they send `data`.
pub async fn ask(
    server: &Router,
    headers: [(&str, &str); 2],
    method: Method,
    path: &str,
    data: Value,
) -> TestResult<Answer> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let body = Body::from(json!({ "data": data }).to_string());
    send(server, request.body(body)?).await
}

/// A person who is an admin of `project`, and not its owner: the cookie their browser sends.
async fn signed_in_admin(pool: &PgPool, env: &EnvSource, project: Uuid) -> TestResult<String> {
    let (person, team) = (Uuid::new_v4(), Uuid::new_v4());
    let cookie = signed_in_owner(pool, env, person, Uuid::new_v4()).await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project}', 'Admins', '{team}');
           INSERT INTO "TeamMember"
             ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, '{project}', '{team}', '{person}', TRUE);
           INSERT INTO "TeamPermission"
             ("version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES (1, '{project}', '{team}', 'ProjectAdmin', FALSE)"#
    )))
    .execute(pool)
    .await?;
    Ok(cookie)
}

/// An API key that may do what `owner` may, made the way they make one.
pub async fn api_key(server: &Router, owner: [(&str, &str); 2]) -> TestResult<String> {
    let project = owner[1].1;
    let key = json!({
        "projectId": project, "name": "Terraform", "expiresAt": "2100-01-01T00:00:00.000Z",
    });
    let made = ask(server, owner, Method::POST, "/api/api-key", key).await?;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let made = made.json()?;
    let may = json!({
        "projectId": project, "apiKeyId": made["_id"], "permission": "ProjectOwner",
        "isBlockPermission": false,
    });
    let given = ask(server, owner, Method::POST, "/api/api-key-permission", may).await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    let key = made["apiKey"]["value"].as_str();
    Ok(key
        .ok_or("the key is not shown to whoever makes it")?
        .to_string())
}

/// The mail server `id` as the database has it, its credentials as they were typed in.
async fn kept(pool: &PgPool, id: &str) -> TestResult<Value> {
    let mut row: Value = sqlx::query_scalar(
        r#"SELECT to_jsonb(config) FROM "ProjectSMTPConfig" config WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    for credential in CREDENTIALS {
        let typed_in = match row[credential].as_str() {
            Some(stored) => json!(ou_crypto::decrypt_strict(stored, ENCRYPTION_SECRET)
                .ok_or("not encrypted with this secret")?),
            None => Value::Null,
        };
        row[credential] = typed_in;
    }
    Ok(row)
}

#[test]
fn whoever_runs_a_project_changes_every_setting_of_its_mail_server() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let server = &server.router;
        let project = Uuid::new_v4();
        let owner = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let admin = signed_in_admin(&pool, &env, project).await?;
        let project = project.to_string();
        let tenant = ("tenantid", project.as_str());
        let key = api_key(server, [("cookie", &owner), tenant]).await?;

        for caller in [
            ("cookie", owner.as_str()),
            ("cookie", admin.as_str()),
            ("apikey", key.as_str()),
        ] {
            let caller = [caller, tenant];
            let mut config = json!({
                "projectId": project, "name": "Mail", "hostname": "mail.example.com", "port": 587,
                "secure": true, "username": "ops", "fromEmail": "ops@example.com",
                "fromName": "Ops",
            });
            for credential in CREDENTIALS {
                config[credential] = json!(format!("first-{credential}"));
            }
            let made = ask(server, caller, Method::POST, "/api/smtp-config", config).await?;
            assert_eq!(made.status, StatusCode::OK, "{}", made.body);
            assert!(!made.body.contains("first-"), "{}", made.body);
            let made = made.json()?;
            let id = made["_id"].as_str().ok_or("the mail server has no id")?;
            let now = kept(&pool, id).await?;
            for credential in CREDENTIALS {
                assert_eq!(now[credential], json!(format!("first-{credential}")));
            }

            let path = format!("/api/smtp-config/{id}");
            for (setting, value) in changes() {
                sqlx::query(
                    r#"UPDATE "ProjectSMTPConfig"
                       SET "sendingHealth" = '{"status": "failing"}',
                           "failingNoticeSentToOwners" = TRUE
                       WHERE "_id" = $1::uuid"#,
                )
                .bind(id)
                .execute(&pool)
                .await?;
                let mut change = json!({ setting: value });
                // A credential goes only to the address it was entered for: another address asks
                // for those that are sent there.
                let (credentials, sentence) = sent_to(setting);
                if !credentials.is_empty() {
                    let alone = ask(server, caller, Method::PUT, &path, change.clone()).await?;
                    assert_eq!(alone.status, StatusCode::BAD_REQUEST, "{setting}");
                    assert!(alone.body.contains(sentence), "{setting}: {}", alone.body);
                }
                for credential in credentials {
                    change[*credential] = json!(format!("{credential} for {setting}"));
                }
                let saved = ask(server, caller, Method::PUT, &path, change).await?;
                assert_eq!(saved.status, StatusCode::OK, "{setting}: {}", saved.body);
                let now = kept(&pool, id).await?;
                assert_eq!(now[setting], value, "{setting}");
                // What the emails before it taught was learned with the settings before.
                assert_eq!(now["sendingHealth"], Value::Null, "{setting}");
                assert_eq!(now["failingNoticeSentToOwners"], false, "{setting}");
            }

            // The name says nothing of whether an email arrives.
            sqlx::query(
                r#"UPDATE "ProjectSMTPConfig" SET "sendingHealth" = '{"status": "failing"}'
                   WHERE "_id" = $1::uuid"#,
            )
            .bind(id)
            .execute(&pool)
            .await?;
            let name = format!("Mail {id}");
            let renamed = json!({ "name": name });
            let saved = ask(server, caller, Method::PUT, &path, renamed).await?;
            assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
            let now = kept(&pool, id).await?;
            assert_eq!(now["name"], json!(name));
            assert_eq!(now["sendingHealth"], json!({ "status": "failing" }));
        }
        Ok(())
    })
}

/// Each way a config sends, and the credential it signs in with, as its Edit dialog has them
/// (`SmtpConfigStoredCredentials.test.ts`). Each is another way than the one before it.
const WAYS: [(&str, &str, Option<&str>); 9] = [
    ("SMTP", "OAuth", Some("clientSecret")),
    ("SMTP", "None", None),
    ("SMTP", "Username and Password", Some("password")),
    ("SendGrid", "Username and Password", Some("sendgridApiKey")),
    ("Mailgun", "Username and Password", Some("mailgunApiKey")),
    (
        "Postmark",
        "Username and Password",
        Some("postmarkServerToken"),
    ),
    ("Resend", "Username and Password", Some("resendApiKey")),
    (
        "Amazon SES",
        "Username and Password",
        Some("amazonSesSecretAccessKey"),
    ),
    (
        "Microsoft Graph",
        "Username and Password",
        Some("clientSecret"),
    ),
];

/// A config whose way of signing in changes keeps the credential of the new way, saved before or
/// given with the change, and no other. A change of anything else leaves them all (#18925).
#[test]
fn a_mail_server_signed_in_to_in_another_way_keeps_only_that_ways_credential() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let server = &server.router;
        let project = Uuid::new_v4();
        let owner = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let project = project.to_string();
        let caller = [("cookie", owner.as_str()), ("tenantid", project.as_str())];
        let config = json!({
            "projectId": project, "name": "Mail", "hostname": "mail.example.com", "port": 587,
            "secure": true, "username": "ops", "fromEmail": "ops@example.com", "fromName": "Ops",
        });
        let made = ask(server, caller, Method::POST, "/api/smtp-config", config).await?;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        let made = made.json()?;
        let id = made["_id"].as_str().ok_or("the mail server has no id")?;
        let path = format!("/api/smtp-config/{id}");

        let credentials = |of: &dyn Fn(&str) -> Value| {
            let all = CREDENTIALS.map(|credential| (credential.to_string(), of(credential)));
            Value::Object(all.into_iter().collect())
        };
        let saved = credentials(&|credential| json!(format!("saved-{credential}")));
        let change = async |change: Value| -> TestResult<Value> {
            let said = format!("{change}");
            let answer = ask(server, caller, Method::PUT, &path, change).await?;
            assert_eq!(answer.status, StatusCode::OK, "{said}: {}", answer.body);
            let now = kept(&pool, id).await?;
            Ok(credentials(&|credential| now[credential].clone()))
        };

        for (transport, authentication, used) in WAYS {
            assert_eq!(change(saved.clone()).await?, saved);
            assert_eq!(change(json!({ "name": "Mail 2" })).await?, saved);
            let way = json!({ "transportType": transport, "authType": authentication });
            let left = credentials(&|credential| match used {
                Some(used) if used == credential => saved[credential].clone(),
                _ => Value::Null,
            });
            assert_eq!(change(way.clone()).await?, left, "{way}");
        }

        // Microsoft Graph and a mail server with OAuth sign in with the same client secret.
        assert_eq!(change(saved.clone()).await?, saved);
        let with_oauth = json!({ "transportType": "SMTP", "authType": "OAuth" });
        assert_eq!(change(with_oauth).await?, saved);

        let given = json!({ "authType": "Username and Password", "password": "given" });
        let left = credentials(&|credential| match credential {
            "password" => json!("given"),
            _ => Value::Null,
        });
        assert_eq!(change(given).await?, left);
        Ok(())
    })
}
