//! The pictures a record's Markdown shows, read through the record as Node's `MarkdownFiles` hands
//! them out (#11256, #16904): `GET|POST /api/<record>/:id/markdown-files` over PostgreSQL
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use axum::body::Body;
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use http::{header, HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::MarkdownFileLeftOutReason::{
    self, NotAPicture, NotFound, OverTotalSize, TooLarge, TooMany,
};
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, MarkdownFileReference, MarkdownFiles,
    MarkdownFilesResolver as _, PgMarkdownFilesResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{
    custom_field_definition_table, find_table, InteractionProps, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// The headers of whoever asks.
type Caller = Vec<(&'static str, String)>;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
/// Another customer's.
const ELSEWHERE: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe rest of a picture";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF";
const SVG: &[u8] = b"<svg><script>alert(1)</script></svg>";

fn address(token: &str) -> String {
    format!("/file/image/access-token/{token}")
}

/// Stores a private picture of `project` that `token` addresses, and answers its ID.
async fn upload(
    pool: &PgPool,
    project: Uuid,
    token: &str,
    name: &str,
    file_type: &str,
    bytes: &[u8],
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let row = json!({
        "_id": id,
        "version": 1,
        "file": format!("\\x{}", hex::encode(bytes)),
        "name": name,
        "fileType": file_type,
        "slug": id,
        "isPublic": false,
        "imageAccessToken": token,
        "projectId": project,
    });
    store_record(pool, "File", row.as_object().ok_or("row")?).await?;
    Ok(id)
}

/// Stores a record of `table` in `project` with `held`, and what the database asks for.
async fn record(pool: &PgPool, table: &str, project: Uuid, held: Value) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let descriptor = find_table(table).ok_or("no such table")?;
    let mut row = any_record(descriptor, id, project, |column| !column.nullable);
    row.extend(held.as_object().cloned().ok_or("held")?);
    store_record(pool, table, &row).await?;
    Ok(id)
}

struct Server {
    app: Router,
    resolver: Arc<InMemoryAuthResolver>,
}

impl Server {
    fn over(pool: &PgPool) -> Self {
        let resolver = Arc::new(InMemoryAuthResolver::new("markdown-files-secret"));
        for project in [PROJECT, ELSEWHERE] {
            resolver.add_project(ProjectAuthState {
                project_id: project.to_string(),
                is_blocked: false,
                current_plan: Some(PlanType::Enterprise),
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: resolver.clone(),
            service_config: PgServiceConfig::default(),
            markdown_files_resolver: Some(Arc::new(PgMarkdownFilesResolver::new(pool.clone()))),
            mount_prefix: "/api".to_string(),
        });
        Self { app, resolver }
    }

    /// An API key of `project` that holds `permission`.
    fn key(&self, project: Uuid, permission: UserPermission) -> Caller {
        let key = Uuid::new_v4();
        let access = UserTenantAccessPermission {
            permissions: vec![permission],
            is_sso_sign_in_awaited: false,
        };
        let id = Uuid::new_v4().to_string();
        self.resolver
            .add_project_api_key(key, project.to_string(), id, "Mailer", access, false);
        vec![("apikey", key.to_string())]
    }

    /// Somebody signed in who owns `project`, or a server admin.
    fn person(&self, project: Uuid, is_master_admin: bool) -> TestResult<Caller> {
        let id = Uuid::new_v4().to_string();
        let access = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        };
        self.resolver.set_user_global_permissions(
            &id,
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
            },
        );
        self.resolver
            .set_user_tenant_permissions(&id, project.to_string(), access, Vec::new());
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: id,
            session_id: None,
            is_master_admin,
            exp: None,
        })?;
        Ok(vec![
            ("authorization", format!("Bearer {token}")),
            ("tenantid", project.to_string()),
        ])
    }

    async fn ask(
        &self,
        method: Method,
        path: &str,
        caller: &Caller,
    ) -> TestResult<(StatusCode, HeaderMap, Value)> {
        let uri = format!("/api{path}/markdown-files");
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in caller {
            request = request.header(*name, value);
        }
        let answer = self
            .app
            .clone()
            .oneshot(request.body(Body::empty())?)
            .await?;
        let (status, headers) = (answer.status(), answer.headers().clone());
        let bytes = answer.into_body().collect().await?.to_bytes();
        let body = serde_json::from_slice(&bytes)?;
        Ok((status, headers, body))
    }

    async fn get(&self, path: &str, caller: &Caller) -> TestResult<(StatusCode, Value)> {
        let (status, _, body) = self.ask(Method::GET, path, caller).await?;
        Ok((status, body))
    }
}

/// The names of the pictures handed out, each with the fields that show it.
fn handed_out(answer: &Value) -> Vec<(&str, Vec<&str>)> {
    let files = answer["files"].as_array().into_iter().flatten();
    files
        .map(|file| {
            let fields = file["fields"].as_array().into_iter().flatten();
            let fields = fields.filter_map(Value::as_str).collect();
            (file["name"].as_str().unwrap_or_default(), fields)
        })
        .collect()
}

/// The answer has the documented shape, and the pictures come in the order the record shows them:
/// its columns first, in the model's own order, then its Markdown custom fields as they were made.
#[tokio::test]
async fn a_records_pictures_come_as_documented_in_the_order_it_shows_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for (token, name) in [
        ("cafe0001", "first.png"),
        ("cafe0002", "cause.png"),
        ("cafe0003", "remedy.png"),
        ("cafe0004", "evidence.png"),
        ("cafe0005", "ticket.png"),
        ("cafe0006", "older.png"),
    ] {
        upload(&pool, PROJECT, token, name, "image/png", PNG).await?;
    }
    upload(&pool, PROJECT, "cafe0007", "plan.svg", "image/svg+xml", SVG).await?;
    upload(&pool, ELSEWHERE, "cafe0008", "theirs.png", "image/png", PNG).await?;
    for (project, name, kind, made, deleted) in [
        (PROJECT, "Evidence", "Markdown", "2026-02-01", None),
        (PROJECT, "Before", "Markdown", "2026-01-01", None),
        (PROJECT, "Ticket", "Text", "2026-01-01", None),
        (
            PROJECT,
            "Gone",
            "Markdown",
            "2026-01-01",
            Some("2026-03-01"),
        ),
        (ELSEWHERE, "Theirs", "Markdown", "2026-01-01", None),
    ] {
        let field = json!({
            "name": name, "customFieldType": kind, "createdAt": made, "deletedAt": deleted
        });
        record(&pool, "IncidentCustomField", project, field).await?;
    }
    let shows = |token: &str| format!("![shot]({})", address(token));
    let whole = format!("https://oneuptime.example{}", address("cafe0001"));
    let incident = record(
        &pool,
        "Incident",
        PROJECT,
        json!({
            "description": format!(
                "![a]({whole}) again {} {} {} {}",
                shows("cafe0001"), shows("cafe0007"), shows("cafe0008"), shows("deadbeef")
            ),
            "remediationNotes": format!("{} {}", shows("cafe0003"), shows("cafe0001")),
            "rootCause": shows("cafe0002"),
            "customFields": {
                "Before": shows("cafe0006"),
                "Evidence": shows("cafe0004"),
                "Ticket": shows("cafe0005"),
                "Gone": shows("cafe0005"),
                "Theirs": shows("cafe0005"),
            },
        }),
    )
    .await?;

    let server = Server::over(&pool);
    let key = server.key(PROJECT, UserPermission::allow("ReadProjectIncident"));
    let path = format!("/incident/{incident}");
    let (status, headers, answer) = server.ask(Method::GET, &path, &key).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        handed_out(&answer),
        [
            ("first.png", vec!["description", "remediationNotes"]),
            ("cause.png", vec!["rootCause"]),
            ("remedy.png", vec!["remediationNotes"]),
            ("older.png", vec!["Before"]),
            ("evidence.png", vec!["Evidence"]),
        ]
    );
    assert_eq!(
        answer["files"][0],
        json!({
            "name": "first.png",
            "mimeType": "image/png",
            "sizeInBytes": PNG.len(),
            "base64": BASE64_STD.encode(PNG),
            // What Node names the picture this token addresses.
            "contentId": "image-47f78223f4a72055f0547cf5",
            "urls": [whole, address("cafe0001")],
            "fields": ["description", "remediationNotes"],
        })
    );
    let not_found = "No file of this project has this address. It may have been deleted, or copied from another project.";
    let not_a_picture = "Only pictures such as PNG, JPEG, GIF and WebP are handed out. An SVG can carry script, so it is left out.";
    let left_out = |name: Value, token: &str, reason: &str, message: &str| {
        json!({
            "name": name,
            "urls": [address(token)],
            "fields": ["description"],
            "reason": reason,
            "message": message,
        })
    };
    assert_eq!(
        answer["leftOut"],
        json!([
            left_out(json!("plan.svg"), "cafe0007", "NotAPicture", not_a_picture),
            // Of another project's file, not even the name.
            left_out(Value::Null, "cafe0008", "NotFound", not_found),
            left_out(Value::Null, "deadbeef", "NotFound", not_found),
        ])
    );
    assert_eq!(
        headers.get(header::CACHE_CONTROL).ok_or("kept")?,
        "no-store, no-cache, must-revalidate"
    );
    // A person is answered the same, and so is a POST.
    let person = server.person(PROJECT, false)?;
    let (status, _, again) = server.ask(Method::POST, &path, &person).await?;
    assert_eq!((status, again), (StatusCode::OK, answer));
    Ok(())
}

/// Seven kinds of record have no Markdown but in their custom fields.
#[tokio::test]
async fn a_record_that_shows_pictures_in_its_custom_fields_alone_is_read_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    upload(&pool, PROJECT, "cafe0001", "shot.jpg", "image/jpg", JPEG).await?;
    let server = Server::over(&pool);
    let key = server.key(PROJECT, UserPermission::allow("ProjectOwner"));
    let mut defined = Vec::new();
    for (table, path) in [
        ("Monitor", "/monitor"),
        ("MonitorTemplate", "/monitor-template"),
        ("OnCallDutyPolicy", "/on-call-duty-policy"),
        ("Team", "/team"),
        ("ProjectUserProfile", "/project-user-profile"),
        ("InventoryItem", "/inventory-item"),
        ("Service", "/service"),
    ] {
        let descriptor = find_table(table).ok_or(table)?;
        let definitions = custom_field_definition_table(descriptor).ok_or(table)?;
        if !defined.contains(&definitions) {
            defined.push(definitions);
            let field = json!({ "name": "Evidence", "customFieldType": "Markdown" });
            record(&pool, definitions, PROJECT, field).await?;
        }
        let shown = json!({ "Evidence": format!("![shot]({})", address("cafe0001")) });
        let id = record(&pool, table, PROJECT, json!({ "customFields": shown })).await?;
        let (status, answer) = server.get(&format!("{path}/{id}"), &key).await?;
        assert_eq!(status, StatusCode::OK, "{table}: {answer}");
        assert_eq!(
            handed_out(&answer),
            [("shot.jpg", vec!["Evidence"])],
            "{table}"
        );
        assert_eq!(answer["files"][0]["mimeType"], "image/jpeg");
        assert_eq!(answer["leftOut"], json!([]));
    }
    Ok(())
}

/// A picture is handed out through a record the caller may read, of a project whose files they may
/// see, and to nobody else.
#[tokio::test]
async fn a_picture_is_handed_only_to_who_may_read_the_record_and_open_its_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let file = upload(&pool, PROJECT, "cafe0001", "shot.png", "image/png", PNG).await?;
    let shown = json!({ "description": format!("![shot]({})", address("cafe0001")) });
    let incident = record(&pool, "Incident", PROJECT, shown).await?;
    let server = Server::over(&pool);
    let path = format!("/incident/{incident}");

    let production = Uuid::new_v4().to_string();
    let limited = UserPermission::allow("ReadProjectIncident");
    for caller in [
        server.key(PROJECT, limited.clone()),
        server.person(PROJECT, false)?,
        server.person(PROJECT, true)?,
    ] {
        let (status, answer) = server.get(&path, &caller).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(handed_out(&answer), [("shot.png", vec!["description"])]);
    }
    // Another project's key and owner, a server admin at work there, and a key of this project
    // for the incidents of a label this one does not have.
    for caller in [
        server.key(ELSEWHERE, UserPermission::allow("ProjectOwner")),
        server.person(ELSEWHERE, false)?,
        server.person(ELSEWHERE, true)?,
        server.key(PROJECT, limited.with_labels([production])),
    ] {
        let (status, answer) = server.get(&path, &caller).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        assert_eq!(answer["error"], "Incident not found.");
    }
    // Somebody of another project who names this one.
    let mut stranger = server.person(ELSEWHERE, false)?;
    stranger.retain(|(name, _)| *name != "tenantid");
    stranger.push(("tenantid", PROJECT.to_string()));
    let (status, answer) = server.get(&path, &stranger).await?;
    assert!(status.is_client_error(), "{status} {answer}");
    assert_eq!(answer.get("files"), None);
    // A key that reads no incidents, and a request nobody signed.
    let monitors = server.key(PROJECT, UserPermission::allow("ReadProjectMonitor"));
    let (status, answer) = server.get(&path, &monitors).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    let (status, _) = server.get(&path, &Vec::new()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Whoever may read a record of a project they cannot open gets its public pictures alone.
    let files = PgMarkdownFilesResolver::new(pool.clone());
    let shown = || vec![reference("cafe0001")];
    let mut theirs = InteractionProps::for_api_key(ELSEWHERE.to_string(), "a-key", Some("Mailer"));
    theirs.user_tenant_access_permission = HashMap::from([(
        ELSEWHERE.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    )]);
    let answer = files.hand_out(shown(), PROJECT, &theirs).await?;
    assert_eq!(left_out(&answer), [(None, NotFound)]);
    assert!(answer.files.is_empty());

    // A member whose SSO sign-in is still awaited for the project cannot open its private files.
    let mut sso_awaited = InteractionProps::for_user(Uuid::new_v4().to_string(), None::<String>);
    sso_awaited.user_tenant_access_permission = HashMap::from([(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: true,
        },
    )]);
    let answer = files.hand_out(shown(), PROJECT, &sso_awaited).await?;
    assert_eq!(left_out(&answer), [(None, NotFound)]);
    assert!(answer.files.is_empty());

    sqlx::query(r#"UPDATE "File" SET "isPublic" = true WHERE "_id" = $1"#)
        .bind(file)
        .execute(&pool)
        .await?;
    let answer = files.hand_out(shown(), PROJECT, &theirs).await?;
    assert_eq!(answer.files.len(), 1);
    assert_eq!(answer.left_out, []);
    let answer = files.hand_out(shown(), PROJECT, &sso_awaited).await?;
    assert_eq!(answer.files.len(), 1);
    assert_eq!(answer.left_out, []);
    Ok(())
}

/// What the caller may not read of a record is not looked in: neither the picture nor its name
/// comes back.
#[tokio::test]
async fn a_field_the_caller_may_not_read_adds_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    upload(&pool, PROJECT, "cafe0001", "shot.png", "image/png", PNG).await?;
    let project = json!({
        "_id": PROJECT,
        "version": 1,
        "name": "Shop",
        "slug": "shop",
        "aiContext": format!("![shot]({})", address("cafe0001")),
    });
    store_record(&pool, "Project", project.as_object().ok_or("row")?).await?;
    let server = Server::over(&pool);
    let path = format!("/project/{PROJECT}");
    let shown = vec![("shot.png", vec!["aiContext"])];
    for (permission, sees) in [("ProjectOwner", shown), ("BillingViewer", Vec::new())] {
        let key = server.key(PROJECT, UserPermission::allow(permission));
        let (status, answer) = server.get(&path, &key).await?;
        assert_eq!(status, StatusCode::OK, "{permission}: {answer}");
        assert_eq!(handed_out(&answer), sees, "{permission}");
        assert_eq!(answer["leftOut"], json!([]), "{permission}");
    }
    Ok(())
}

/// A picture `token` addresses, as a record's description shows it.
fn reference(token: &str) -> MarkdownFileReference {
    MarkdownFileReference {
        token: token.to_string(),
        urls: vec![address(token)],
        fields: vec!["description".to_string()],
    }
}

fn left_out(answer: &MarkdownFiles) -> Vec<(Option<&str>, MarkdownFileLeftOutReason)> {
    let files = answer.left_out.iter();
    files
        .map(|file| (file.name.as_deref(), file.reason))
        .collect()
}

#[tokio::test]
async fn a_file_is_handed_out_or_left_out_with_the_reason() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for (token, name, file_type, bytes) in [
        ("aa0001", "diagram.png", "image/png", PNG),
        ("aa0002", "photo.jpg", "image/jpg", JPEG),
        ("aa0003", "vector.svg", "image/svg+xml", SVG),
        // A page that says it is a picture.
        ("aa0004", "page.png", "image/png", b"<!DOCTYPE html><html>"),
        ("aa0005", "deleted.png", "image/png", PNG),
    ] {
        upload(&pool, PROJECT, token, name, file_type, bytes).await?;
    }
    sqlx::query(r#"UPDATE "File" SET "deletedAt" = now() WHERE "imageAccessToken" = 'aa0005'"#)
        .execute(&pool)
        .await?;
    upload(&pool, ELSEWHERE, "bb0001", "theirs.png", "image/png", PNG).await?;

    let files = PgMarkdownFilesResolver::new(pool.clone());
    let root = InteractionProps::root();
    let too_long = "a".repeat(101);
    let tokens = [
        "aa0001", "aa0002", "aa0003", "aa0004", "aa0005", "bb0001", "deadbeef", &too_long,
    ];
    let all = || tokens.map(reference).to_vec();
    let answer = files.hand_out(all(), PROJECT, &root).await?;
    let handed: Vec<_> = answer
        .files
        .iter()
        .map(|file| (file.name.as_str(), file.mime_type.as_str(), &file.base64))
        .collect();
    let (png, jpeg) = (BASE64_STD.encode(PNG), BASE64_STD.encode(JPEG));
    assert_eq!(
        handed,
        [
            ("diagram.png", "image/png", &png),
            ("photo.jpg", "image/jpeg", &jpeg)
        ]
    );
    assert_eq!(
        left_out(&answer),
        [
            (Some("vector.svg"), NotAPicture),
            (Some("page.png"), NotAPicture),
            (None, NotFound),
            (None, NotFound),
            (None, NotFound),
            (None, NotFound),
        ]
    );

    // The limits: on one file, on all together, on their number, and on the addresses looked up.
    let (one, both) = (PNG.len(), PNG.len() + JPEG.len());
    let (first, second) = (Some("diagram.png"), Some("photo.jpg"));
    for (limits, handed, reasons) in [
        ((one - 1, both, 20, 2), 1, vec![(first, TooLarge)]),
        ((one, both, 20, 2), 2, vec![]),
        ((one, both - 1, 20, 2), 1, vec![(second, OverTotalSize)]),
        ((one, both, 1, 2), 1, vec![(second, TooMany)]),
        ((one, both, 20, 1), 1, vec![(None, TooMany)]),
    ] {
        let (file, total, count, addresses) = limits;
        let files = files.clone().with_limits(file, total, count, addresses);
        let two = vec![reference("aa0001"), reference("aa0002")];
        let answer = files.hand_out(two, PROJECT, &root).await?;
        assert_eq!(answer.files.len(), handed, "{limits:?}");
        assert_eq!(left_out(&answer), reasons, "{limits:?}");
    }
    Ok(())
}
