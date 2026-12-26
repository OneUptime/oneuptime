//! A file that is set in a custom field over the API by its id is shown, downloaded, replaced and
//! deleted, as the guide says (#18602).

use axum::http::{Method, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::project_mail_server::{api_key, ask};
use crate::support::{
    compose, get, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("custom-field-files-", "encryption-0123456789");

/// Who asks: an API key, or a browser, and the project.
type Caller<'a> = [(&'a str, &'a str); 2];

/// Uploads a text file that holds `text`, and returns its id.
async fn upload(server: &Router, caller: Caller<'_>, text: &str) -> TestResult<String> {
    let file = json!({
        "name": "router.log", "fileType": "text/plain", "file": STANDARD.encode(text),
    });
    let uploaded = ask(server, caller, Method::POST, "/api/file", file).await?;
    assert_eq!(uploaded.status, StatusCode::OK, "{}", uploaded.body);
    let uploaded = uploaded.json()?;
    let id = uploaded["_id"].as_str().ok_or("the file has no id")?;
    Ok(id.to_string())
}

/// The custom fields of the incident at `path`, as the API reads them.
async fn custom_fields(server: &Router, caller: Caller<'_>, path: &str) -> TestResult<Value> {
    let path = format!("{path}/get-item");
    let select = json!({ "select": { "customFields": true } });
    let read = post_json(server, &path, &select, &caller).await?;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    Ok(read.json()?["customFields"].take())
}

#[test]
fn a_file_set_in_a_custom_field_over_the_api_is_shown_and_downloaded() -> TestResult {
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
        let (project, severity) = (Uuid::new_v4(), Uuid::new_v4());
        let owner = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            r##"INSERT INTO "IncidentState"
                  ("version", "projectId", "name", "slug", "color", "order", "isCreatedState")
                VALUES (1, '{project}', 'Identified', 'identified', '#ff0000', 1, TRUE);
                INSERT INTO "IncidentSeverity"
                  ("_id", "version", "projectId", "name", "slug", "color", "order")
                VALUES ('{severity}', 1, '{project}', 'Major', 'major', '#ff0000', 1);
                INSERT INTO "IncidentCustomField"
                  ("version", "projectId", "name", "customFieldType")
                VALUES (1, '{project}', 'Log', 'File')"##
        )))
        .execute(&pool)
        .await?;
        let project = project.to_string();
        let tenant = ("tenantid", project.as_str());
        let browser = [("cookie", owner.as_str()), tenant];
        let key = api_key(server, browser).await?;
        let key = [("apikey", key.as_str()), tenant];
        let texts = ["Link down", "Link up again"];
        let first = upload(server, key, texts[0]).await?;
        let second = upload(server, key, texts[1]).await?;

        let incident = json!({
            "title": "Router 1 is down", "incidentSeverityId": severity,
            "customFields": { "Log": first },
        });
        let declared = ask(server, key, Method::POST, "/api/incident", incident).await?;
        assert_eq!(declared.status, StatusCode::OK, "{}", declared.body);
        let declared = declared.json()?;
        let incident = declared["_id"].as_str().ok_or("the incident has no id")?;
        let path = format!("/api/incident/{incident}");
        let file_at =
            |file: &str| format!("/api/custom-field-file/{project}/incident/{incident}/{file}");
        let replace = json!({ "customFields": { "Log": { "fileId": second } } });
        for (file, text) in [(&first, texts[0]), (&second, texts[1])] {
            if file == &second {
                let replaced = ask(server, key, Method::PUT, &path, replace.clone()).await?;
                assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.body);
            }
            let held = json!({ "Log": {
                "fileId": file, "name": "router.log", "fileType": "text/plain", "size": text.len(),
            }});
            for caller in [key, browser] {
                assert_eq!(custom_fields(server, caller, &path).await?, held);
                let downloaded = get(server, &file_at(file), &caller).await?;
                assert_eq!(downloaded.status, StatusCode::OK, "{}", downloaded.body);
                assert_eq!(downloaded.body, text);
            }
        }

        // The file that was replaced is gone.
        let gone = get(server, &file_at(&first), &browser).await?;
        assert_eq!(gone.status, StatusCode::NOT_FOUND, "{}", gone.body);
        let left: Vec<String> =
            sqlx::query_scalar(r#"SELECT "_id"::text FROM "File" WHERE "projectId"::text = $1"#)
                .bind(&project)
                .fetch_all(&pool)
                .await?;
        assert_eq!(left, [second]);
        Ok(())
    })
}
