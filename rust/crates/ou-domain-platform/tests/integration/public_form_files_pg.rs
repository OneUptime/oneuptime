//! The files a stranger sends through a public form, with a submission or with a message to a
//! request (#16832), on PostgreSQL: none can name a file that is stored already, each is checked,
//! scanned and counted before it is stored, and what is taken away again when a request does not
//! go through is what that request stored.

use crate::common::{send_json, HttpResponse, TestResult};
use crate::form_ways_in::{FormProject, Target, WayIn};
use axum::http::{Method, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::public_form::{FORM_NO_ALERT_SEVERITY_MESSAGE, FORM_NO_SEVERITY_MESSAGE};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_domain_platform::status_pages_forms::{FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE};
use ou_domain_platform::testing::ensure_project;
use ou_security::malware_scan::{MalwareScanner, MALWARE_SCAN_UNAVAILABLE_MESSAGE};
use ou_security::{FormRateLimit, FormRateLimitConfig, InMemoryRateLimitStore};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

/// What an entry that is no file chosen on the form is answered.
const NOT_A_FILE: &str =
    "Files takes a file chosen on the form, with its name, its type and its contents.";

/// How many bytes of files a form of these tests takes in an hour.
const FILE_ALLOWANCE: u64 = 1000;

/// A form of a project of its own, whose submissions create incidents and can be followed.
pub(crate) struct TestForm {
    pub(crate) router: Router,
    pub(crate) pool: PgPool,
    pub(crate) project_id: Uuid,
    form_id: Uuid,
    share_key: Uuid,
    _database: TestPgDatabase,
}

pub(crate) async fn start_form(scanner: MalwareScanner) -> TestResult<Option<TestForm>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let [project_id, form_id, share_key, state_id, severity_id] =
        std::array::from_fn(|_| Uuid::new_v4());
    ensure_project(&pool, project_id).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Created', 'created', '#f59e0b', 1, true, NOW(), NOW())"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Form" (
               "_id", "version", "projectId", "name", "shareKey", "isEnabled", "enableFollowUps",
               "targetType", "fields", "targetSettings", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Support', $3, true, true, 'Incident', $4, $5, NOW(), NOW())"#,
    )
    .bind(form_id)
    .bind(project_id)
    .bind(share_key)
    .bind(json!([
        { "id": "title", "source": "TargetField", "label": "Title", "targetField": "title", "isRequired": true },
        { "id": "email", "source": "Submitter", "label": "Email", "submitterField": "Email" },
        { "id": "logs", "source": "Question", "label": "Logs", "type": "Multiple files" }
    ]))
    .bind(json!({ "incidentSeverityId": severity_id.to_string() }))
    .execute(&pool)
    .await?;

    let config = PlatformConfig {
        is_billing_enabled: false,
        malware_scanner: scanner,
        ..PlatformConfig::default()
    };
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    // They number the incident a submission creates, which its submitter is told.
    register_incident_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let limits = FormRateLimitConfig {
        submit_per_form_and_ip: 1000,
        submit_per_ip: 1000,
        submit_per_form_limit: 1000,
        file_limit_bytes: FILE_ALLOWANCE,
        ..FormRateLimitConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_hooked_service(Arc::new(service))
    .with_form_rate_limit(FormRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        limits,
    ));
    Ok(Some(TestForm {
        router: crate::common::router(Arc::new(state)),
        pool,
        project_id,
        form_id,
        share_key,
        _database: database,
    }))
}

pub(crate) fn no_scanner() -> MalwareScanner {
    MalwareScanner::new("", 0)
}

fn file(name: &str, file_type: &str, bytes: &[u8]) -> Value {
    json!({ "name": name, "fileType": file_type, "data": STANDARD.encode(bytes) })
}

pub(crate) fn text_file(name: &str, text: &str) -> Value {
    file(name, "text/plain", text.as_bytes())
}

impl TestForm {
    pub(crate) async fn post(&self, route: &str, body: &Value) -> TestResult<HttpResponse> {
        self.post_from("203.0.113.7", route, body).await
    }

    async fn post_from(
        &self,
        address: &str,
        route: &str,
        body: &Value,
    ) -> TestResult<HttpResponse> {
        send_json(
            &self.router,
            Method::POST,
            &format!("/api/form/public/{}/{route}", self.share_key),
            &[
                ("origin", "https://oneuptime.com"),
                (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
                ("x-forwarded-for", address),
            ],
            body,
        )
        .await
    }

    async fn submit(&self, logs: Value) -> TestResult<HttpResponse> {
        self.submit_from("203.0.113.7", logs).await
    }

    async fn submit_from(&self, address: &str, logs: Value) -> TestResult<HttpResponse> {
        let answers = json!({ "title": "Down", "email": "ann@acme.test", "logs": logs });
        let body = json!({ "data": { "answers": answers } });
        self.post_from(address, "submit", &body).await
    }

    /// Submits the form with `logs`, and answers the link its submitter follows the request by.
    pub(crate) async fn follow(&self, logs: Value) -> TestResult<String> {
        let submitted = self.submit(logs).await?;
        assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);
        Ok(submitted.json()?["followUp"]["credential"]
            .as_str()
            .ok_or("the submission is not followed")?
            .to_string())
    }

    async fn reply(&self, credential: &str, answers: Value) -> TestResult<HttpResponse> {
        self.post(
            "follow-up/reply",
            &json!({ "access": { "credential": credential }, "answers": answers }),
        )
        .await
    }

    async fn ids(&self, sql: &'static str) -> TestResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(sql).fetch_all(&self.pool).await?)
    }

    /// Every file there is.
    async fn stored(&self) -> TestResult<Vec<Uuid>> {
        self.ids(r#"SELECT "_id" FROM "File" ORDER BY "_id""#).await
    }

    /// Every file attached to a private note.
    async fn attached(&self) -> TestResult<Vec<Uuid>> {
        self.ids(r#"SELECT "fileId" FROM "IncidentInternalNoteFile" ORDER BY "fileId""#)
            .await
    }

    /// The files of every message, as the messages keep them.
    async fn files_of_messages(&self) -> TestResult<Vec<Value>> {
        let files: Vec<Value> = sqlx::query_scalar(
            r#"SELECT "files" FROM "FormSubmissionMessage" ORDER BY "createdAt", "_id""#,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(files)
    }

    async fn store_file(&self, project_id: Uuid, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "File" (
                   "_id", "version", "projectId", "name", "fileType", "file", "slug", "isPublic",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, 'application/pdf', '%PDF-1.4 secret', $4, FALSE, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }
}

fn refusal(response: &HttpResponse) -> TestResult<(StatusCode, String)> {
    let message = response.json()?["message"].as_str().map(str::to_string);
    Ok((response.status, message.unwrap_or_default()))
}

/// A file of the project, one of another submission of the same form, and one of another project:
/// named by its id alone, twice, with everything that is known of it, or beside a file that is
/// refused, it is neither attached, nor kept with the message, nor taken away.
#[tokio::test]
async fn a_message_names_no_file_that_is_stored_already() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let other_project = Uuid::new_v4();
    ensure_project(&form.pool, other_project).await?;
    let of_project = form.store_file(form.project_id, "contract.pdf").await?;
    let of_other_project = form.store_file(other_project, "invoice.pdf").await?;
    form.follow(json!([text_file("theirs.txt", "somebody else's")]))
        .await?;
    let of_other_submission = *form.attached().await?.first().ok_or("no attachment")?;
    let credential = form.follow(json!([])).await?;
    let (stored, attached) = (form.stored().await?, form.attached().await?);
    assert_eq!((stored.len(), attached.len()), (3, 1));

    for id in [of_project, of_other_submission, of_other_project] {
        let named = json!({ "fileId": id });
        let known = json!({
            "fileId": id, "_id": id, "name": "contract.pdf", "fileType": "application/pdf", "size": 15
        });
        for files in [
            json!([named]),
            json!(named),
            json!([named, named]),
            json!([known, known]),
            json!([id]),
            // A file stored before the one that is refused is not taken away with it: none is.
            json!([named, file("broken.txt", "text/plain", b"\0")]),
            json!([text_file("mine.txt", "mine"), named]),
        ] {
            for answers in [
                json!({ "message": "See the file", "files": files }),
                json!({ "files": files }),
            ] {
                let refused = form.reply(&credential, answers).await?;
                let (status, message) = refusal(&refused)?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{files}");
                assert_eq!(message, NOT_A_FILE, "{files}");
            }
        }
        // Outside the answers nothing is read: this is a message with no file.
        let beside = json!({
            "access": { "credential": credential },
            "answers": { "message": "Hello" },
            "files": [known],
            "fileId": id,
        });
        let sent = form.post("follow-up/reply", &beside).await?;
        assert_eq!(sent.status, StatusCode::OK, "{}", sent.text()?);
    }
    assert_eq!(form.stored().await?, stored);
    assert_eq!(form.attached().await?, attached);
    assert_eq!(form.files_of_messages().await?, vec![json!([]); 3]);

    // An id beside a file's own contents says nothing either: the file is a new one, twice when it
    // is sent twice.
    let mut mine = text_file("mine.txt", "mine");
    mine["fileId"] = json!(of_project);
    mine["_id"] = json!(of_project);
    mine["projectId"] = json!(other_project);
    let sent = form
        .reply(&credential, json!({ "files": [mine, mine] }))
        .await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text()?);
    let new: Vec<Uuid> = form
        .stored()
        .await?
        .into_iter()
        .filter(|id| !stored.contains(id))
        .collect();
    assert_eq!(new.len(), 2);
    let new_attachments: Vec<Uuid> = form
        .attached()
        .await?
        .into_iter()
        .filter(|id| !attached.contains(id))
        .collect();
    assert_eq!(new_attachments, new);
    let secret: Vec<Vec<u8>> =
        sqlx::query_scalar(r#"SELECT "file" FROM "File" WHERE "_id" = ANY($1)"#)
            .bind([of_project, of_other_project])
            .fetch_all(&form.pool)
            .await?;
    assert_eq!(secret, vec![b"%PDF-1.4 secret".to_vec(); 2]);
    Ok(())
}

/// The first submission of a form reads its files the same way.
#[tokio::test]
async fn a_submission_names_no_file_that_is_stored_already() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let stored = form.store_file(form.project_id, "contract.pdf").await?;
    let named = json!({ "fileId": stored, "name": "contract.pdf", "fileType": "application/pdf" });
    for logs in [
        json!([named]),
        json!([named, named]),
        json!([text_file("mine.txt", "mine"), named]),
        json!([named, file("broken.txt", "text/plain", b"\0")]),
    ] {
        let refused = form.submit(logs.clone()).await?;
        let (status, message) = refusal(&refused)?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{logs}");
        assert_eq!(message, NOT_A_FILE.replacen("Files", "Logs", 1), "{logs}");
    }
    assert_eq!(form.stored().await?, vec![stored]);
    let incidents = form.ids(r#"SELECT "_id" FROM "Incident""#).await?;
    assert!(incidents.is_empty(), "{incidents:?}");

    let mut mine = text_file("mine.txt", "mine");
    mine["fileId"] = json!(stored);
    form.follow(json!([mine])).await?;
    let attached = form.attached().await?;
    assert_eq!(attached.len(), 1);
    assert_ne!(attached, vec![stored]);
    Ok(())
}

/// What a message's file is kept as: a private file of the form's project that nobody uploaded,
/// named in the message by what was stored, attached to the private note, and shown to those
/// following by its name and size alone.
#[tokio::test]
async fn a_message_keeps_its_files_as_a_submission_does() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let credential = form
        .follow(json!([file(
            "C:\\logs\\one.json",
            "application/json",
            b"{}"
        )]))
        .await?;
    let sent = form
        .reply(
            &credential,
            json!({ "message": "Two", "files": [
                file("../../two.pdf", "Application/PDF", b"%PDF-1.7 two"),
                text_file("three.txt", "three"),
            ]}),
        )
        .await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text()?);
    assert_eq!(
        sent.json()?["messages"][0]["files"],
        json!([{ "name": "two.pdf", "size": 12 }, { "name": "three.txt", "size": 5 }])
    );

    type Row = (
        Uuid,
        String,
        String,
        i32,
        Option<Uuid>,
        bool,
        Option<Uuid>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        r#"SELECT "_id", "name"::text, "fileType"::text, octet_length("file"), "projectId",
                  "isPublic", "createdByUserId", "imageAccessToken"::text
           FROM "File" ORDER BY "createdAt""#,
    )
    .fetch_all(&form.pool)
    .await?;
    let kept: Vec<Value> = rows
        .iter()
        .map(|(id, name, file_type, size, ..)| {
            json!({ "fileId": id, "name": name, "fileType": file_type, "size": size })
        })
        .collect();
    let named: Vec<(&str, &str, i32)> = rows
        .iter()
        .map(|row| (row.1.as_str(), row.2.as_str(), row.3))
        .collect();
    assert_eq!(
        named,
        vec![
            ("one.json", "application/json", 2),
            ("two.pdf", "application/pdf", 12),
            ("three.txt", "text/plain", 5),
        ]
    );
    let mut tokens = Vec::new();
    for (.., project_id, is_public, uploaded_by, token) in rows {
        assert_eq!(project_id, Some(form.project_id));
        assert!(!is_public && uploaded_by.is_none());
        tokens.push(token.unwrap_or_default());
    }
    tokens.sort();
    tokens.dedup();
    assert!(tokens.len() == 3 && tokens.iter().all(|token| token.len() == 64));

    assert_eq!(
        form.files_of_messages().await?,
        vec![json!([kept[1], kept[2]])]
    );
    let answers: Value = sqlx::query_scalar(r#"SELECT "answers" FROM "FormSubmission""#)
        .fetch_one(&form.pool)
        .await?;
    let logs = answers
        .as_array()
        .and_then(|answers| answers.iter().find(|answer| answer["label"] == "Logs"))
        .ok_or("no answer about the logs")?;
    assert_eq!(logs["value"], json!([kept[0]]));
    assert_eq!(form.attached().await?, form.stored().await?);
    Ok(())
}

/// Reads one INSTREAM from `socket` as clamd does, and flags a stream that holds "EICAR".
async fn scan(mut socket: TcpStream) -> std::io::Result<()> {
    while socket.read_u8().await? != 0 {}
    let mut bytes = Vec::new();
    loop {
        let length = socket.read_u32().await? as usize;
        if length == 0 {
            break;
        }
        let mut chunk = vec![0; length];
        socket.read_exact(&mut chunk).await?;
        bytes.extend(chunk);
    }
    let is_infected = bytes.windows(5).any(|window| window == b"EICAR");
    let answer: &[u8] = if is_infected {
        b"stream: Test-Signature FOUND\0"
    } else {
        b"stream: OK\0"
    };
    socket.write_all(answer).await
}

/// A file the installation's malware scanner flags is turned away by its name, and while the
/// scanner cannot be asked no file is taken. A message with no file is not in its way.
#[tokio::test]
async fn files_are_scanned_before_any_is_stored() -> TestResult {
    let clamd = TcpListener::bind("127.0.0.1:0").await?;
    let port = clamd.local_addr()?.port();
    let scanning = tokio::spawn(async move {
        while let Ok((socket, _)) = clamd.accept().await {
            tokio::spawn(scan(socket));
        }
    });
    let form = ou_testkit::or_skip!(start_form(MalwareScanner::new("127.0.0.1", port)).await?);
    let clean = text_file("clean.txt", "clean");
    let infected = text_file("logs.txt", "EICAR");

    let refused = form.submit(json!([clean, infected])).await?;
    let (status, message) = refusal(&refused)?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message.contains("logs.txt"), "{message}");
    let nothing: Vec<Uuid> = Vec::new();
    assert_eq!(form.stored().await?, nothing);
    assert_eq!(form.ids(r#"SELECT "_id" FROM "Incident""#).await?, nothing);

    let credential = form.follow(json!([clean])).await?;
    let refused = form
        .reply(&credential, json!({ "files": [clean, infected] }))
        .await?;
    assert_eq!(refusal(&refused)?, (StatusCode::BAD_REQUEST, message));
    assert_eq!(form.stored().await?.len(), 1);
    assert_eq!(form.files_of_messages().await?, Vec::<Value>::new());

    // The scanner goes away.
    scanning.abort();
    let _ = scanning.await;
    for refused in [
        form.submit(json!([clean])).await?,
        form.reply(&credential, json!({ "files": [clean] })).await?,
    ] {
        assert_eq!(refused.header("retry-after"), None);
        assert_eq!(
            refusal(&refused)?,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                MALWARE_SCAN_UNAVAILABLE_MESSAGE.to_string()
            )
        );
    }
    assert_eq!(form.stored().await?.len(), 1);
    let sent = form
        .reply(&credential, json!({ "message": "Still here" }))
        .await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text()?);
    Ok(())
}

/// A form takes so many bytes of files in an hour, its submissions and its messages together,
/// whoever sends them. What is over is refused before it is stored and does not count, and what
/// has no file goes on.
#[tokio::test]
async fn the_files_of_a_form_share_one_hourly_allowance() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let of_size = |size: u64| json!([text_file("a.txt", &"a".repeat(size as usize))]);
    let credential = form.follow(of_size(FILE_ALLOWANCE - 100)).await?;
    for refused in [
        form.reply(&credential, json!({ "files": of_size(101) }))
            .await?,
        form.submit_from("198.51.100.9", of_size(101)).await?,
    ] {
        let retry_after: u64 = refused.header("retry-after").unwrap_or_default().parse()?;
        assert!((1..=3600).contains(&retry_after), "{retry_after}");
        assert_eq!(
            refusal(&refused)?,
            (
                StatusCode::TOO_MANY_REQUESTS,
                "This form is receiving too many files right now. Please try again later."
                    .to_string()
            )
        );
    }
    assert_eq!(form.stored().await?.len(), 1);
    assert_eq!(form.files_of_messages().await?, Vec::<Value>::new());
    let incidents = form.ids(r#"SELECT "_id" FROM "Incident""#).await?;
    assert_eq!(incidents.len(), 1);

    // What is left fits to the byte. Nothing is left after it but for what has no file.
    for (address, files, status) in [
        ("198.51.100.9", of_size(100), StatusCode::OK),
        ("192.0.2.5", of_size(1), StatusCode::TOO_MANY_REQUESTS),
        ("192.0.2.5", json!([]), StatusCode::OK),
    ] {
        let sent = form.submit_from(address, files).await?;
        assert_eq!(sent.status, status, "{address}: {}", sent.text()?);
    }
    let sent = form
        .reply(&credential, json!({ "message": "It is still down" }))
        .await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text()?);
    assert_eq!(form.stored().await?.len(), 2);
    Ok(())
}

/// When a message cannot be kept, the files stored for it go, and no others.
#[tokio::test]
async fn a_message_that_cannot_be_kept_takes_only_its_own_files_away() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let stored = form.store_file(form.project_id, "contract.pdf").await?;
    let credential = form.follow(json!([text_file("one.txt", "one")])).await?;
    let before = form.stored().await?;
    // The table can be read but takes no row.
    sqlx::query(
        r#"ALTER TABLE "FormSubmissionMessage" ADD CONSTRAINT "closed" CHECK (false) NOT VALID"#,
    )
    .execute(&form.pool)
    .await?;
    let mut mine = text_file("mine.txt", "mine");
    mine["fileId"] = json!(stored);
    let refused = form
        .reply(&credential, json!({ "message": "Lost", "files": [mine] }))
        .await?;
    assert!(refused.status.is_server_error(), "{}", refused.status);
    assert_eq!(form.stored().await?, before);
    assert_eq!(form.attached().await?.len(), 1);
    Ok(())
}

/// A submission whose record cannot be created keeps no file. Once the record exists, nothing that
/// goes wrong after it takes its files away, or tells its submitter to send it again.
#[tokio::test]
async fn a_submission_loses_its_files_only_with_its_record() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let nothing: Vec<Uuid> = Vec::new();
    let logs = json!([text_file("one.txt", "one"), text_file("two.txt", "two")]);
    sqlx::query(r#"ALTER TABLE "Incident" ADD CONSTRAINT "closed" CHECK (false) NOT VALID"#)
        .execute(&form.pool)
        .await?;
    let refused = form.submit(logs.clone()).await?;
    assert_eq!(refusal(&refused)?, try_again());
    assert_eq!(form.stored().await?, nothing);
    sqlx::query(r#"ALTER TABLE "Incident" DROP CONSTRAINT "closed""#)
        .execute(&form.pool)
        .await?;

    for table in ["IncidentInternalNote", "FormSubmission"] {
        let sql =
            format!(r#"ALTER TABLE "{table}" ADD CONSTRAINT "closed" CHECK (false) NOT VALID"#);
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&form.pool)
            .await?;
        let before = form.stored().await?.len();
        let submitted = form.submit(logs.clone()).await?;
        assert_eq!(
            submitted.status,
            StatusCode::OK,
            "{table}: {}",
            submitted.text()?
        );
        let answer = submitted.json()?;
        assert!(answer["reference"].is_string(), "{table}: {answer}");
        // Without its row there is no submission to follow.
        assert_eq!(
            answer["followUp"].is_object(),
            table != "FormSubmission",
            "{table}: {answer}"
        );
        assert_eq!(form.stored().await?.len(), before + 2, "{table}");
    }
    let incidents = form.ids(r#"SELECT "_id" FROM "Incident""#).await?;
    assert_eq!(incidents.len(), 2);
    Ok(())
}

/// What a visitor is told whose submission created nothing.
fn try_again() -> (StatusCode, String) {
    let words = "Your response could not be submitted. Please try again in a few minutes.";
    (StatusCode::INTERNAL_SERVER_ERROR, words.to_string())
}

/// Why a submission could not create its record is for the server's log, with the form that lost
/// it. The visitor is asked to try again, except when only the form's team can help.
#[tokio::test]
async fn a_lost_submission_is_in_the_log_with_its_reason() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let log = ou_testkit::CapturedLog::default();
    let listening = log.listen();
    sqlx::query(r#"DELETE FROM "IncidentState""#)
        .execute(&form.pool)
        .await?;
    let lost = form.submit(json!([])).await?;
    assert_eq!(refusal(&lost)?, try_again());
    sqlx::query(r#"UPDATE "Form" SET "targetSettings" = '{}'"#)
        .execute(&form.pool)
        .await?;
    let without_severity = form.submit(json!([])).await?;
    assert_eq!(
        refusal(&without_severity)?,
        (
            StatusCode::BAD_REQUEST,
            FORM_NO_SEVERITY_MESSAGE.to_string()
        )
    );
    drop(listening);

    let mut lines = log.lines();
    lines.retain(|line| line.contains("could not create what a submission is for"));
    let reasons = [
        "This project has no incident state configured.",
        FORM_NO_SEVERITY_MESSAGE,
    ];
    assert_eq!(lines.len(), reasons.len(), "{lines:?}");
    for (line, reason) in lines.iter().zip(reasons) {
        assert!(line.starts_with("ERROR "), "{line}");
        assert!(line.contains(reason), "{line}");
        assert!(line.contains(&form.form_id.to_string()), "{line}");
    }
    assert_eq!(
        form.ids(r#"SELECT "_id" FROM "FormSubmission""#).await?,
        Vec::<Uuid>::new()
    );
    Ok(())
}

/// A form without a severity turns a report away before the report or its files are counted. So it
/// takes one from the moment its team has set a severity, on the form or on its incident template.
#[tokio::test]
async fn a_report_to_a_form_without_a_severity_counts_nothing() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let one_an_hour = FormRateLimitConfig {
        submit_per_form_limit: 1,
        file_limit_bytes: FILE_ALLOWANCE,
        ..FormRateLimitConfig::default()
    };
    let limit = FormRateLimit::new(Arc::new(InMemoryRateLimitStore::new()), one_an_hour);
    let platform = project.platform()?.with_form_rate_limit(limit);
    let router = crate::common::router(Arc::new(platform));

    let low = json!({ "name": "Low", "color": "#f59e0b", "order": 2 });
    let mut deleted = low.clone();
    deleted["deletedAt"] = json!("2026-03-01T00:00:00Z");
    let deleted = project.add("IncidentSeverity", deleted).await?;
    let of_incidents = project.add("IncidentSeverity", low.clone()).await?;
    let of_alerts = project.add("AlertSeverity", low).await?;
    let template = |severity: Option<Uuid>| {
        json!({
            "templateName": "Outage", "templateDescription": "", "title": "Outage",
            "incidentSeverityId": severity
        })
    };
    let bare = project.add("IncidentTemplate", template(None)).await?;
    let whole = project
        .add("IncidentTemplate", template(Some(of_incidents)))
        .await?;

    let logs =
        json!({ "id": "logs", "source": "Question", "label": "Logs", "type": "Multiple files" });
    let file = text_file("a.txt", &"a".repeat(FILE_ALLOWANCE as usize));
    let answers = json!({ "title": "The shop is down", "logs": [file] });
    let mut files = 0;
    for (target, without, with, message) in [
        (
            Target::Incident,
            json!({ "incidentSeverityId": deleted }),
            json!({ "incidentSeverityId": of_incidents }),
            FORM_NO_SEVERITY_MESSAGE,
        ),
        (
            Target::Incident,
            json!({ "incidentTemplateId": bare }),
            json!({ "incidentTemplateId": whole }),
            FORM_NO_SEVERITY_MESSAGE,
        ),
        (
            Target::Alert,
            json!({}),
            json!({ "alertSeverityId": of_alerts }),
            FORM_NO_ALERT_SEVERITY_MESSAGE,
        ),
    ] {
        let form = project
            .add_form(
                "Report an outage",
                target,
                std::slice::from_ref(&logs),
                json!({}),
            )
            .await?;
        let refused = (StatusCode::BAD_REQUEST, message.to_string());
        for (settings, answered) in [(&without, Some(&refused)), (&with, None)] {
            sqlx::query(r#"UPDATE "Form" SET "targetSettings" = $1 WHERE "_id" = $2"#)
                .bind(settings)
                .bind(form.id)
                .execute(&project.pool)
                .await?;
            let sent = form.submit(&router, WayIn::Link, &answers).await?;
            match answered {
                Some(refused) => assert_eq!(&refusal(&sent)?, refused, "{settings}"),
                None => {
                    assert_eq!(sent.status, StatusCode::OK, "{settings}: {}", sent.text()?);
                    files += 1;
                }
            }
            let stored: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "File""#)
                .fetch_one(&project.pool)
                .await?;
            assert_eq!(stored, files, "{settings}");
        }
        // That was the one report the form takes in an hour.
        let over = form
            .submit(&router, WayIn::Link, &json!({ "title": "Still down" }))
            .await?;
        assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS, "{message}");
    }
    Ok(())
}

/// Two people who write at once are both heard, and somebody who stops following while a message
/// is written is not brought back by it.
#[tokio::test]
async fn messages_sent_at_once_are_all_kept() -> TestResult {
    let form = ou_testkit::or_skip!(start_form(no_scanner()).await?);
    let credential = form.follow(json!([])).await?;
    let submission: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "FormSubmission""#)
        .fetch_one(&form.pool)
        .await?;
    // Somebody who stopped following.
    sqlx::query(
        r#"INSERT INTO "FormSubmissionFollower" (
               "_id", "projectId", "formId", "formSubmissionId", "email", "isSubmitter",
               "version", "createdAt", "updatedAt", "deletedAt"
           ) VALUES ($1, $2, $3, $4, 'left@acme.test', FALSE, 1, NOW(), NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(form.project_id)
    .bind(form.form_id)
    .bind(submission)
    .execute(&form.pool)
    .await?;

    let texts: Vec<String> = (0..8).map(|index| format!("message {index}")).collect();
    let sent = futures::future::join_all(texts.iter().map(|text| {
        form.reply(
            &credential,
            json!({ "message": text, "files": [text_file("a.txt", text)] }),
        )
    }))
    .await;
    for response in sent {
        let response = response?;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text()?);
    }
    let mut kept: Vec<String> = sqlx::query_scalar(
        r#"SELECT "message" FROM "FormSubmissionMessage" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_all(&form.pool)
    .await?;
    kept.sort();
    assert_eq!(kept, texts);
    assert_eq!(form.attached().await?.len(), 8);
    let following: Vec<String> = sqlx::query_scalar(
        r#"SELECT "email"::text FROM "FormSubmissionFollower" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_all(&form.pool)
    .await?;
    assert_eq!(following, vec!["ann@acme.test".to_string()]);
    Ok(())
}
