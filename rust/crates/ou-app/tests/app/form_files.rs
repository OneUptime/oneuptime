//! A file sent to a form, through everything a request goes through: a form takes files of
//! 10 MB, so what is sent to it may be larger than an ordinary request (#17786).

use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_domain_platform::status_pages_forms::{FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE};
use ou_frontend_host::testing::{rows, Page};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, Services, TestResult,
};

const HOST: &str = "oneuptime.example.com";
const FORM_HOST: &str = "report.acme.test";
const FILE_BYTES: usize = 5 * 1024 * 1024;

/// A form that asks for photos and opens incidents: the addresses of its link, of its own domain
/// and of a status page it is on, each with the host it is asked under.
async fn add_form(pool: &PgPool) -> TestResult<[(String, &'static str); 3]> {
    let text = |error: Box<dyn std::error::Error>| error.to_string();
    let project = rows::project(pool, "Acme").await.map_err(text)?;
    let form = rows::form(pool, &project, "Report a problem", true, None)
        .await
        .map_err(text)?;
    let apex = rows::domain(pool, &project, rows::apex_of(FORM_HOST), true)
        .await
        .map_err(text)?;
    rows::form_domain(pool, &project, &apex, &form.id, FORM_HOST)
        .await
        .map_err(text)?;
    let page = rows::status_page(pool, &project, &Page::titled("Status", "Acme's services"))
        .await
        .map_err(text)?;
    sqlx::query(
        r#"INSERT INTO "StatusPageForm" ("statusPageId", "formId") VALUES ($1::uuid, $2::uuid)"#,
    )
    .bind(&page)
    .bind(&form.id)
    .execute(pool)
    .await?;
    sqlx::query(
        r##"INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order", "isCreatedState")
            VALUES (1, $1::uuid, 'New', 'new', '#f59e0b', 1, true)"##,
    )
    .bind(&project)
    .execute(pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r##"INSERT INTO "IncidentSeverity" ("version", "projectId", "name", "slug", "color", "order")
            VALUES (1, $1::uuid, 'High', 'high', '#ef4444', 1) RETURNING "_id""##,
    )
    .bind(&project)
    .fetch_one(pool)
    .await?;
    let fields = json!([
        { "id": "title", "source": "TargetField", "label": "Title", "targetField": "title", "isRequired": true },
        { "id": "email", "source": "Submitter", "label": "Email", "submitterField": "Email" },
        { "id": "photos", "source": "Question", "label": "Photos", "type": "Multiple files", "isRequired": true },
    ]);
    sqlx::query(r#"UPDATE "Form" SET "fields" = $2, "targetSettings" = $3 WHERE "_id" = $1::uuid"#)
        .bind(&form.id)
        .bind(fields)
        .bind(json!({ "incidentSeverityId": severity }))
        .execute(pool)
        .await?;
    Ok([
        (format!("/api/form/public/{}", form.share_key), HOST),
        ("/api/form/custom-domain".to_string(), FORM_HOST),
        (format!("/api/status-page/forms/{page}/{}", form.id), HOST),
    ])
}

#[test]
fn a_form_and_the_messages_to_its_request_take_a_file_of_5_mb_wherever_it_is() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let files = image()?;
        let env = services.env(&[
            ("HOST", HOST),
            ("HTTP_PROTOCOL", "https"),
            ("ONEUPTIME_SECRET", concat!("form-files-", "cluster-key")),
            ("ENCRYPTION_SECRET", concat!("form-files-", "secret")),
        ]);
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;

        let mut photo = b"\x89PNG\r\n\x1a\n".to_vec();
        photo.resize(FILE_BYTES, 7);
        let photos = json!([
            { "name": "photo.png", "fileType": "image/png", "data": STANDARD.encode(photo) }
        ]);
        for (address, host) in add_form(&pool).await? {
            let origin = format!("https://{host}");
            let headers = [
                ("host", host),
                ("origin", origin.as_str()),
                (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
            ];
            let answers = json!({
                "title": "The printer is on fire", "email": "ann@example.com", "photos": photos
            });
            let submission = json!({ "data": { "answers": answers } });
            let submit = format!("{address}/submit");
            let sent = post_json(&server.router, &submit, &submission, &headers).await?;
            assert_eq!(sent.status, StatusCode::OK, "{address}: {}", sent.body);

            let credential = sent.json()?["followUp"]["credential"].take();
            let message =
                json!({ "access": { "credential": credential }, "answers": { "files": photos } });
            let reply = format!("{address}/follow-up/reply");
            let replied = post_json(&server.router, &reply, &message, &headers).await?;
            assert_eq!(
                replied.status,
                StatusCode::OK,
                "{address}: {}",
                replied.body
            );
        }
        let stored: Vec<i32> = sqlx::query_scalar(r#"SELECT octet_length("file") FROM "File""#)
            .fetch_all(&pool)
            .await?;
        assert_eq!(stored, [i32::try_from(FILE_BYTES)?; 6]);
        Ok(())
    })
}
