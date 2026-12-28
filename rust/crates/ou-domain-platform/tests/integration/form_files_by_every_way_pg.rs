//! The files somebody may send through a form (#17078), on PostgreSQL: the kinds and the number
//! Node took, as the form's page is told and as they are sent, with a submission and with a
//! message to a request, wherever the form is.

use crate::common::{router, TestResult};
use crate::form_ways_in::{FormProject, Target, TestForm, WayIn};
use axum::http::StatusCode;
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const WAYS: [WayIn; 3] = [WayIn::Link, WayIn::OwnDomain, WayIn::StatusPage];

/// How the files of Office before 2007 begin, and those since.
const OLE: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
const ZIP: &[u8] = b"PK\x03\x04";

/// Every kind of file Node's forms took, in its order (`CUSTOM_FIELD_FILE_TYPES`): its type, an
/// ending of its names, and a file of it.
const KINDS: [(&str, &str, &[u8]); 25] = [
    ("application/pdf", ".pdf", b"%PDF-1.7"),
    ("application/msword", ".doc", OLE),
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".docx",
        ZIP,
    ),
    ("application/vnd.oasis.opendocument.text", ".odt", ZIP),
    ("application/rtf", ".rtf", b"{\\rtf1}"),
    ("application/vnd.ms-excel", ".xls", OLE),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".xlsx",
        ZIP,
    ),
    (
        "application/vnd.oasis.opendocument.spreadsheet",
        ".ods",
        ZIP,
    ),
    ("application/vnd.ms-powerpoint", ".ppt", OLE),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".pptx",
        ZIP,
    ),
    (
        "application/vnd.oasis.opendocument.presentation",
        ".odp",
        ZIP,
    ),
    ("image/png", ".png", b"\x89PNG\r\n\x1a\n"),
    ("image/jpeg", ".jpeg", b"\xff\xd8\xff\xe0"),
    ("image/gif", ".gif", b"GIF89a"),
    ("image/webp", ".webp", b"RIFF\x04\x00\x00\x00WEBP"),
    ("image/bmp", ".bmp", b"BM\x1a\x00"),
    ("image/tiff", ".tiff", b"II\x2a\x00"),
    ("image/avif", ".avif", b"\x00\x00\x00\x20ftypavif"),
    ("image/heic", ".HEIC", b"\x00\x00\x00\x20ftypheic"),
    ("text/plain", ".txt", b"It is down"),
    ("text/markdown", ".md", b"# Down"),
    ("text/csv", ".csv", b"when,what\n"),
    ("application/json", ".json", b"{\"down\":true}"),
    ("application/zip", ".zip", ZIP),
    ("application/vnd.tcpdump.pcap", ".pcap", b"\xd4\xc3\xb2\xa1"),
];

fn file(name: &str, file_type: &str, bytes: &[u8]) -> Value {
    json!({ "name": name, "fileType": file_type, "data": STANDARD.encode(bytes) })
}

/// A form that asks for photos and creates incidents.
async fn add_form(project: &FormProject) -> TestResult<TestForm> {
    let photos = json!({ "id": "photos", "source": "Question", "label": "Photos", "type": "Multiple files" });
    project
        .add_form("Report a problem", Target::Incident, &[photos], json!({}))
        .await
}

/// Sends the form with `photos`, and answers what it was answered.
async fn send_in(
    form: &TestForm,
    router: &Router,
    way: WayIn,
    photos: &Value,
) -> TestResult<Value> {
    let answers = json!({ "title": "It is down", "email": "ann@acme.test", "photos": photos });
    let sent = form.submit(router, way, &answers).await?;
    assert_eq!(sent.status, StatusCode::OK, "{way:?}: {}", sent.text()?);
    sent.json()
}

/// Holds that `kept` says of the files of `kinds` what Node wrote of a file, with the name each is
/// stored under: 100 characters of the 300 it was sent with, its ending among them.
async fn assert_kept(pool: &PgPool, kept: &Value, kinds: &[(&str, &str, &[u8])]) -> TestResult {
    let kept = kept.as_array().ok_or("no list of files")?;
    assert_eq!(kept.len(), kinds.len());
    for (file, (file_type, ending, bytes)) in kept.iter().zip(kinds) {
        let id = Uuid::parse_str(file["fileId"].as_str().unwrap_or_default())?;
        let name = format!("{}{ending}", "p".repeat(100 - ending.len()));
        let size = bytes.len();
        assert_eq!(
            *file,
            json!({ "fileId": id, "name": name, "fileType": file_type, "size": size })
        );
        let stored: (String, String, Vec<u8>) =
            sqlx::query_as(r#"SELECT "name", "fileType", "file" FROM "File" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(pool)
                .await?;
        assert_eq!(stored, (name, file_type.to_string(), bytes.to_vec()));
    }
    Ok(())
}

#[tokio::test]
async fn a_form_takes_the_files_node_took() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let router = router(Arc::new(project.platform()?));
    let types = KINDS.map(|(file_type, ..)| file_type);
    for way in WAYS {
        let form = add_form(&project).await?;
        let page = form.read(&router, way).await?;
        assert_eq!(page.status, StatusCode::OK, "{way:?}: {}", page.text()?);
        let page = page.json()?;
        let asked = page["fields"]
            .as_array()
            .and_then(|fields| fields.iter().find(|field| field["id"] == "photos"))
            .ok_or("the form asks for no photos")?;
        assert_eq!(asked["fileTypes"], json!(types), "{way:?}");
        assert_eq!(asked["maxFiles"], 10, "{way:?}");

        // Every kind, ten at a time, as long as a browser lets a name be.
        for kinds in KINDS.chunks(10) {
            let files: Value = kinds
                .iter()
                .map(|(file_type, ending, bytes)| {
                    let name = format!("{}{ending}", "p".repeat(300 - ending.len()));
                    file(&name, file_type, bytes)
                })
                .collect();
            let sent = send_in(&form, &router, way, &files).await?;
            let access = json!({ "credential": sent["followUp"]["credential"] });
            let reply = json!({ "access": access, "answers": { "files": files } });
            let replied = form.post(&router, way, "follow-up/reply", &reply).await?;
            assert_eq!(
                replied.status,
                StatusCode::OK,
                "{way:?}: {}",
                replied.text()?
            );

            let answer: Value = sqlx::query_scalar(
                r#"SELECT answer->'value' FROM "FormSubmission", jsonb_array_elements("answers") answer
                   WHERE "formId" = $1 AND answer->>'fieldId' = 'photos'
                   ORDER BY "createdAt" DESC LIMIT 1"#,
            )
            .bind(form.id)
            .fetch_one(&project.pool)
            .await?;
            assert_kept(&project.pool, &answer, kinds).await?;
            let message: Value = sqlx::query_scalar(
                r#"SELECT "files" FROM "FormSubmissionMessage" WHERE "formId" = $1
                   ORDER BY "createdAt" DESC LIMIT 1"#,
            )
            .bind(form.id)
            .fetch_one(&project.pool)
            .await?;
            assert_kept(&project.pool, &message, kinds).await?;
        }

        // One more than a question takes.
        let files = vec![file("a.txt", "text/plain", b"a"); 11];
        let answers = json!({ "title": "It is down", "photos": files });
        let refused = form.submit(&router, way, &answers).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{way:?}");
        assert_eq!(refused.json()?["message"], "Photos takes at most 10 files.");
    }
    Ok(())
}

/// A program is none of the kinds a form takes, whatever type it is sent as.
#[tokio::test]
async fn a_file_that_does_not_hold_what_its_type_says_is_refused() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let router = router(Arc::new(project.platform()?));
    for way in WAYS {
        let form = add_form(&project).await?;
        let sent = send_in(&form, &router, way, &json!([])).await?;
        let access = json!({ "credential": sent["followUp"]["credential"] });
        for (file_type, ending, _) in KINDS {
            let program = file(&format!("report{ending}"), file_type, b"\x7fELF\x02\x01");
            let answers = json!({ "title": "It is down", "photos": [program] });
            let reply = json!({ "access": access, "answers": { "files": [program] } });
            for (label, refused) in [
                ("Photos", form.submit(&router, way, &answers).await?),
                (
                    "Files",
                    form.post(&router, way, "follow-up/reply", &reply).await?,
                ),
            ] {
                assert_eq!(
                    refused.status,
                    StatusCode::BAD_REQUEST,
                    "{way:?}: {file_type}"
                );
                assert_eq!(
                    refused.json()?["message"],
                    format!("A file in {label} does not hold what its type says. Upload the file as it was saved."),
                    "{way:?}: {file_type}"
                );
            }
        }
    }
    let stored: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "File""#)
        .fetch_one(&project.pool)
        .await?;
    assert_eq!(stored, 0);
    Ok(())
}

/// Everything that describes the files of the project's forms, and what is beside it.
async fn descriptions(pool: &PgPool) -> TestResult<Vec<(String, Value)>> {
    Ok(sqlx::query_as(
        r#"SELECT 'submission ' || "_id", "answers" FROM "FormSubmission"
           UNION ALL SELECT 'incident ' || "_id", "customFields" FROM "Incident"
           UNION ALL SELECT 'alert ' || "_id", "customFields" FROM "Alert"
           UNION ALL SELECT 'maintenance ' || "_id", "customFields" FROM "ScheduledMaintenance"
           ORDER BY 1"#,
    )
    .fetch_all(pool)
    .await?)
}

/// The files the releases before stored say their size after the update as those sent now do, in
/// the submission and on the record made from it. Nothing else is changed.
#[tokio::test]
async fn files_sent_before_the_update_say_their_size() -> TestResult {
    let project = ou_testkit::or_skip!(FormProject::start().await?);
    let pool = &project.pool;
    let release = ou_db_pg::rust_schema_migrations();
    let update = release
        .iter()
        .position(|migration| migration.name == "NameTheSizeOfFilesSentWithForms")
        .ok_or("no such migration")?;
    ou_db_pg::run_schema_migrations(pool, &release[..update]).await?;

    let router = router(Arc::new(project.platform()?));
    for target in [
        Target::Incident,
        Target::Alert,
        Target::ScheduledMaintenance,
    ] {
        let mut questions = vec![json!({
            "id": "photos", "source": "Question", "label": "Photos", "type": "Multiple files"
        })];
        for (id, kind) in [("log", "File"), ("dumps", "MultipleFiles")] {
            let field = json!({ "name": format!("The {id}"), "customFieldType": kind });
            let field_id = project
                .add(&format!("{}CustomField", target.table()), field)
                .await?;
            questions.push(json!({
                "id": id, "source": "TargetCustomField", "label": id, "customFieldId": field_id
            }));
        }
        let form = project
            .add_form("Report a problem", target, &questions, json!({}))
            .await?;
        let text = |name: &str| file(name, "text/plain", name.as_bytes());
        // What a visitor writes may look like the description of a file.
        let looks_like_one = r#"{"fileType": "text/plain", "sizeInBytes": 7}"#;
        let mut answers = json!({
            "title": looks_like_one,
            "photos": [text(r#"a "sizeInBytes": 7.txt"#), text("b.txt")],
            "log": text("log.txt"),
            "dumps": [text("one.txt"), text("two.txt")],
        });
        if target == Target::ScheduledMaintenance {
            answers["startsAt"] = json!("2041-01-01T10:00:00.000Z");
            answers["endsAt"] = json!("2041-01-01T11:00:00.000Z");
        }
        let sent = form.submit(&router, WayIn::Link, &answers).await?;
        assert_eq!(sent.status, StatusCode::OK, "{target:?}: {}", sent.text()?);
        // And so may the names of a project's own fields.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{}" SET "customFields" = "customFields"
               || '{{"fileType": "text", "sizeInBytes": 7}}'"#,
            target.table()
        )))
        .execute(pool)
        .await?;
    }
    let now = descriptions(pool).await?;
    assert_eq!(now.len(), 6);

    // As the releases before wrote them.
    let mut described = 0;
    for (table, column) in [
        ("FormSubmission", "answers"),
        ("Incident", "customFields"),
        ("Alert", "customFields"),
        ("ScheduledMaintenance", "customFields"),
    ] {
        let sql = format!(
            r#"UPDATE "{table}"
               SET "{column}" = replace("{column}"::text, '"size": ', '"sizeInBytes": ')::jsonb"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
        let sql = format!(
            r#"SELECT COUNT(*) FROM "{table}",
                   regexp_matches("{column}"::text, '"fileId": "[^"]*", "fileType": "text/plain", "sizeInBytes": \d+}}', 'g')"#
        );
        described += sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql))
            .fetch_one(pool)
            .await?;
    }
    // Five files a submission, and three of them on its record as well.
    assert_eq!(described, 3 * (5 + 3));

    // Twice, as the pods of a release start.
    for _ in 0..2 {
        ou_db_pg::run_schema_migrations(pool, &release).await?;
        assert_eq!(descriptions(pool).await?, now);
    }
    Ok(())
}
