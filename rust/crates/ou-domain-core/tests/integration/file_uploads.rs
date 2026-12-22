//! An upload as `FileHooks` takes it before it is stored, as Node's
//! `FileService.onBeforeCreate` does: of a type OneUptime takes, with an
//! access token of the server's making, in the project it was sent from
//! and only from someone who can act there, private, credited to whoever
//! sent it, and scanned for malware while the installation scans files.
//! Scans go to a stand-in clamd. The hooks run on a database copied from
//! Node's baseline, both through a `PgService`, for the refusals, and
//! directly, for what an upload is handed on with.

use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::file_uploads::{
    FILE_TYPE_NOT_SUPPORTED_MESSAGE, UPLOAD_OUTSIDE_PROJECT_MESSAGE,
};
use ou_domain_core::hooks::FileHooks;
use ou_security::malware_scan::{
    malware_found_message, MalwareScanner, MALWARE_SCAN_UNAVAILABLE_MESSAGE,
};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// A project the request does not name.
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
/// The project's owner.
const ADA: &str = "44444444-4444-4444-8444-444444444444";
/// Someone who is not one of the project's people.
const BO: &str = "55555555-5555-4555-8555-555555555555";
const API_KEY: &str = "66666666-6666-4666-8666-666666666666";

/// The first bytes of a PNG.
const BYTES: [u8; 6] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a];

/// A database copied from Node's baseline, holding the project and two
/// people.
async fn database() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Acme', 'acme')"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    for (id, email) in [(ADA, "ada@example.com"), (BO, "bo@example.com")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, $2, $2)"#,
        )
        .bind(id)
        .bind(email)
        .execute(&pool)
        .await?;
    }
    Ok(Some((database, pool)))
}

/// A `PgService` on `pool` that runs `File`'s hooks with `scanner`.
fn service(pool: &PgPool, scanner: &MalwareScanner) -> Result<PgService, HookRegistryError> {
    let mut hooks = PgHookRegistry::new();
    hooks.register("File", Arc::new(FileHooks::with_scanner(scanner.clone())))?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// An object from JSON.
fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// `user`, signed in to the project they own, on a plan that has all.
fn owner(user: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: Vec::new(),
    });
    props
}

/// `user`, signed in, asking about the project without being one of its
/// people.
fn outsider(user: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props
}

/// A master admin, asking about the project, who belongs to no project.
fn master_admin() -> InteractionProps {
    let mut props = outsider(BO);
    props.is_master_admin = true;
    props
}

/// The project's API key, which may do what its owner may, holding the
/// global permissions every project API key holds.
fn api_key() -> InteractionProps {
    let mut props = InteractionProps::for_api_key(PROJECT, API_KEY, None::<&str>);
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: ["Public", "User", "CurrentUser", "AuthenticatedRequest"]
            .map(str::to_string)
            .to_vec(),
    });
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// OneUptime itself, uploading in `project`.
fn root(project: Option<&str>) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = project.map(str::to_string);
    props
}

/// A file as Node's `JSONFunctions` sends one.
fn buffer(bytes: &[u8]) -> Value {
    json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": bytes } })
}

/// A screenshot, uploaded as the dashboard uploads one.
fn upload() -> Value {
    json!({ "name": "screenshot.png", "fileType": "image/png", "file": buffer(&BYTES) })
}

/// `upload()` with `key` set to `value`, or left out for `None`.
fn upload_with(key: &str, value: Option<Value>) -> Value {
    let mut data = object(upload());
    match value {
        Some(value) => data.insert(key.to_string(), value),
        None => data.remove(key),
    };
    Value::Object(data)
}

/// What `FileHooks` hands an upload of `data` by `props` on with, or how it
/// refuses it.
async fn handed_on(
    service: &PgService,
    hooks: &FileHooks,
    data: Value,
    props: InteractionProps,
) -> Result<Result<PgRow, DbError>, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table("File").ok_or("no File table")?;
    let ctx = HookContext { service, table };
    Ok(hooks
        .on_before_create(ctx, CreateBy::new(object(data), props))
        .await
        .map(|on_create| on_create.create_by.data))
}

/// How a create of `data` by `props` through `service` was refused.
async fn create_refusal(
    service: &PgService,
    data: Value,
    props: &InteractionProps,
) -> Result<DbError, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table("File").ok_or("no File table")?;
    match service.create(table, object(data), props, Vec::new()).await {
        Ok(_) => Err("expected the create to be refused".into()),
        Err(refusal) => Ok(refusal),
    }
}

/// Whether `token` is one the server made: 32 random bytes, in lower-case
/// hex.
fn is_server_token(token: Option<&Value>) -> bool {
    token.and_then(Value::as_str).is_some_and(|token| {
        token.len() == 64
            && token
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// A clamd that answers every stream with one line, keeping what it was sent.
struct FakeClamd {
    port: u16,
    streams: Arc<Mutex<Vec<Vec<u8>>>>,
    task: JoinHandle<()>,
}

impl Drop for FakeClamd {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeClamd {
    async fn start(reply: &'static str) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let streams = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn({
            let streams = streams.clone();
            async move {
                while let Ok((socket, _)) = listener.accept().await {
                    tokio::spawn(answer(socket, reply, streams.clone()));
                }
            }
        });
        Ok(Self {
            port,
            streams,
            task,
        })
    }

    fn scanner(&self) -> MalwareScanner {
        MalwareScanner::new("127.0.0.1", self.port)
    }

    fn streams(&self) -> Vec<Vec<u8>> {
        self.streams.lock().clone()
    }
}

/// Reads one INSTREAM from `socket`, keeps the file, and answers `reply`.
async fn answer(
    mut socket: TcpStream,
    reply: &'static str,
    streams: Arc<Mutex<Vec<Vec<u8>>>>,
) -> std::io::Result<()> {
    while socket.read_u8().await? != 0 {}
    let mut file = Vec::new();
    loop {
        let length = socket.read_u32().await? as usize;
        if length == 0 {
            break;
        }
        let mut chunk = vec![0; length];
        socket.read_exact(&mut chunk).await?;
        file.extend_from_slice(&chunk);
    }
    streams.lock().push(file);
    socket.write_all(format!("{reply}\0").as_bytes()).await?;
    let mut rest = Vec::new();
    socket.read_to_end(&mut rest).await.map(|_| ())
}

/// A scanner whose clamd nobody runs: every scan of it fails.
async fn unreachable_scanner() -> std::io::Result<MalwareScanner> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    Ok(MalwareScanner::new(
        "127.0.0.1",
        listener.local_addr()?.port(),
    ))
}

#[tokio::test]
async fn a_members_and_an_api_keys_clean_upload_is_scanned_with_its_own_bytes() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let clamd = FakeClamd::start("stream: OK").await?;
    let service = service(&pool, &clamd.scanner())?;
    let hooks = FileHooks::with_scanner(clamd.scanner());
    let asked = json!({
        "name": "screenshot.png",
        "fileType": " IMAGE/PNG\n",
        "file": buffer(&BYTES),
        "imageAccessToken": "chosen-by-the-request",
        "isPublic": true,
        "projectId": OTHER_PROJECT,
        "createdByUserId": BO,
    });

    let by_member = handed_on(&service, &hooks, asked.clone(), owner(ADA)).await??;
    assert_eq!(by_member.get("fileType"), Some(&json!("image/png")));
    assert!(is_server_token(by_member.get("imageAccessToken")));
    assert_eq!(by_member.get("projectId"), Some(&json!(PROJECT)));
    assert_eq!(by_member.get("isPublic"), Some(&json!(false)));
    assert_eq!(by_member.get("createdByUserId"), Some(&json!(ADA)));
    assert_eq!(by_member.get("file"), Some(&buffer(&BYTES)));

    let by_key = handed_on(&service, &hooks, asked, api_key()).await??;
    assert!(is_server_token(by_key.get("imageAccessToken")));
    assert_ne!(
        by_key.get("imageAccessToken"),
        by_member.get("imageAccessToken")
    );
    assert_eq!(by_key.get("projectId"), Some(&json!(PROJECT)));
    assert_eq!(by_key.get("isPublic"), Some(&json!(false)));
    assert_eq!(by_key.get("createdByUserId"), Some(&Value::Null));

    assert_eq!(clamd.streams(), [BYTES.to_vec(), BYTES.to_vec()]);
    Ok(())
}

#[tokio::test]
async fn an_upload_clamd_flags_is_refused_naming_the_file() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let clamd = FakeClamd::start("stream: Pretend-Test-Signature FOUND").await?;
    let service = service(&pool, &clamd.scanner())?;

    for props in [owner(ADA), api_key()] {
        assert_eq!(
            create_refusal(&service, upload(), &props).await?,
            DbError::BadData(malware_found_message("screenshot.png"))
        );
    }
    let nameless = upload_with("name", Some(json!("  ")));
    assert_eq!(
        create_refusal(&service, nameless, &owner(ADA)).await?,
        DbError::BadData(
            "\"A file\" did not pass the virus scan, so it was not accepted. Remove it and try again."
                .to_string()
        )
    );
    let hooks = FileHooks::with_scanner(clamd.scanner());
    let unnamed = upload_with("name", None);
    assert_eq!(
        handed_on(&service, &hooks, unnamed, owner(ADA)).await?,
        Err(DbError::BadData(malware_found_message("")))
    );
    assert_eq!(clamd.streams().len(), 4);
    Ok(())
}

#[tokio::test]
async fn an_upload_is_refused_while_the_scanner_cannot_be_asked() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let service = service(&pool, &unreachable_scanner().await?)?;

    assert_eq!(
        create_refusal(&service, upload(), &owner(ADA)).await?,
        DbError::ServiceUnavailable(MALWARE_SCAN_UNAVAILABLE_MESSAGE.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn a_file_not_sent_as_bytes_is_refused_while_files_are_scanned_and_kept_otherwise(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let clamd = FakeClamd::start("stream: OK").await?;
    let service = service(&pool, &clamd.scanner())?;
    let scanning = FileHooks::with_scanner(clamd.scanner());
    let not_scanning = FileHooks::with_scanner(MalwareScanner::new("", clamd.port));
    let not_bytes = [
        json!("iVBORw0KGgo="),
        json!(5),
        json!(true),
        json!([137, 80]),
        json!({ "type": "Buffer", "data": [137, 80] }),
        json!({ "_type": "Base64", "value": "iVBORw0KGgo=" }),
        json!({ "_type": "Buffer", "value": { "type": "Blob", "data": [137] } }),
        json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [137, 256] } }),
        json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": "iVBORw0KGgo=" } }),
    ];

    for file in not_bytes {
        let data = upload_with("file", Some(file.clone()));
        assert_eq!(
            handed_on(&service, &scanning, data.clone(), owner(ADA)).await?,
            Err(DbError::ServiceUnavailable(
                MALWARE_SCAN_UNAVAILABLE_MESSAGE.to_string()
            )),
            "{file}"
        );
        let kept = handed_on(&service, &not_scanning, data, owner(ADA)).await??;
        assert_eq!(kept.get("file"), Some(&file));
    }
    assert!(clamd.streams().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_write_that_carries_no_bytes_has_nothing_to_scan() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let scanner = unreachable_scanner().await?;
    let service = service(&pool, &scanner)?;
    let hooks = FileHooks::with_scanner(scanner);

    for file in [
        None,
        Some(Value::Null),
        Some(json!(false)),
        Some(json!(0)),
        Some(json!("")),
    ] {
        let data = upload_with("file", file.clone());
        let handed = handed_on(&service, &hooks, data, owner(ADA)).await?;
        assert!(handed.is_ok(), "{file:?}: {handed:?}");
    }
    Ok(())
}

#[tokio::test]
async fn oneuptime_itself_is_not_scanned_and_says_what_it_means() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let scanner = unreachable_scanner().await?;
    let service = service(&pool, &scanner)?;
    let hooks = FileHooks::with_scanner(scanner);

    let own = json!({
        "name": "capture.pcap",
        "fileType": "application/vnd.tcpdump.pcap",
        "file": buffer(&BYTES),
        "imageAccessToken": "a-token-oneuptime-chose",
        "isPublic": true,
    });
    let handed = handed_on(&service, &hooks, own, root(Some(PROJECT))).await??;
    assert_eq!(
        handed.get("imageAccessToken"),
        Some(&json!("a-token-oneuptime-chose"))
    );
    assert_eq!(handed.get("isPublic"), Some(&json!(true)));
    assert_eq!(handed.get("projectId"), Some(&json!(PROJECT)));
    assert_eq!(handed.get("createdByUserId"), Some(&Value::Null));

    for token in [None, Some(json!("")), Some(Value::Null)] {
        let data = upload_with("imageAccessToken", token.clone());
        let handed = handed_on(&service, &hooks, data, root(None)).await??;
        assert!(is_server_token(handed.get("imageAccessToken")), "{token:?}");
        assert_eq!(handed.get("projectId"), Some(&Value::Null));
        assert_eq!(handed.get("isPublic"), None);
    }
    Ok(())
}

#[tokio::test]
async fn a_file_of_a_type_oneuptime_does_not_take_is_refused_before_any_scan() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let clamd = FakeClamd::start("stream: OK").await?;
    let service = service(&pool, &clamd.scanner())?;
    let hooks = FileHooks::with_scanner(clamd.scanner());
    let refused = DbError::BadData(FILE_TYPE_NOT_SUPPORTED_MESSAGE.to_string());

    assert_eq!(
        create_refusal(
            &service,
            upload_with("fileType", Some(json!("application/x-msdownload"))),
            &owner(ADA)
        )
        .await?,
        refused
    );
    for file_type in [
        None,
        Some(Value::Null),
        Some(json!("")),
        Some(json!("text/html")),
        Some(json!("image/jpg")),
        Some(json!(5)),
        Some(json!(["image/png"])),
    ] {
        let data = upload_with("fileType", file_type.clone());
        assert_eq!(
            handed_on(&service, &hooks, data, root(None)).await?,
            Err(refused.clone()),
            "{file_type:?}"
        );
    }
    assert!(clamd.streams().is_empty());

    // Lower case as JavaScript writes it: the Kelvin sign is a "k".
    let kelvin = upload_with("fileType", Some(json!("TEXT/MAR\u{212a}DOWN")));
    let handed = handed_on(&service, &hooks, kelvin, owner(ADA)).await??;
    assert_eq!(handed.get("fileType"), Some(&json!("text/markdown")));
    Ok(())
}

#[tokio::test]
async fn only_someone_who_can_act_in_the_project_uploads_into_it() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let clamd = FakeClamd::start("stream: OK").await?;
    let service = service(&pool, &clamd.scanner())?;
    let hooks = FileHooks::with_scanner(clamd.scanner());

    assert_eq!(
        create_refusal(&service, upload(), &outsider(BO)).await?,
        DbError::NotAuthorized(UPLOAD_OUTSIDE_PROJECT_MESSAGE.to_string())
    );
    assert!(clamd.streams().is_empty());

    let by_admin = handed_on(&service, &hooks, upload(), master_admin()).await??;
    assert_eq!(by_admin.get("projectId"), Some(&json!(PROJECT)));
    assert_eq!(by_admin.get("createdByUserId"), Some(&json!(BO)));

    let mut nowhere = outsider(BO);
    nowhere.tenant_id = None;
    let by_nobody_in_particular = handed_on(&service, &hooks, upload(), nowhere).await??;
    assert_eq!(by_nobody_in_particular.get("projectId"), Some(&Value::Null));
    assert_eq!(by_nobody_in_particular.get("isPublic"), Some(&json!(false)));
    Ok(())
}

#[tokio::test]
async fn without_a_scanner_an_upload_goes_through_unscanned_as_before() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let clamd = FakeClamd::start("stream: Pretend-Test-Signature FOUND").await?;
    let off = MalwareScanner::new("", clamd.port);
    let service = service(&pool, &off)?;
    let hooks = FileHooks::with_scanner(off);

    let handed = handed_on(&service, &hooks, upload(), owner(ADA)).await??;
    assert_eq!(handed.get("file"), Some(&buffer(&BYTES)));
    assert!(clamd.streams().is_empty());
    Ok(())
}
