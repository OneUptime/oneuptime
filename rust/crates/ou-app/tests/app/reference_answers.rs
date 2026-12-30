//! What the API reference says of the API, asked of the server as `ou_app::compose` builds it
//! (#16979): the statuses of its Errors guide that one request shows, where the reason is, and
//! what a list answers.

use std::path::Path;

use axum::http::StatusCode;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    compose, get, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, write,
    Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("reference-", "encryption-0123456789");

/// The headers a request is sent with.
type Headers<'a> = &'a [(&'a str, &'a str)];

/// The reference's words in `language`, as the repository has them.
fn words(language: &str) -> TestResult<String> {
    let locales = "../../../packages/App/FeatureSet/APIReference/Locales";
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(locales);
    Ok(std::fs::read_to_string(
        folder.join(format!("{language}.json")),
    )?)
}

/// A new API key of `project` with `permissions`, made by the one `headers` are of.
pub(crate) async fn key_with(
    router: &axum::Router,
    headers: &[(&str, &str)],
    project: &str,
    permissions: &[&str],
) -> TestResult<String> {
    let expires = json!({ "_type": "DateTime", "value": "2099-01-01T00:00:00.000Z" });
    let key = json!({
        "data": { "projectId": project, "name": permissions.join(", "), "expiresAt": expires }
    });
    let key = post_json(router, "/api/api-key", &key, headers).await?;
    assert_eq!(key.status, StatusCode::OK, "{}", key.body);
    let key = key.json()?;
    for permission in permissions {
        let given = json!({ "data": {
            "projectId": project, "apiKeyId": key["_id"], "permission": permission
        } });
        let given = post_json(router, "/api/api-key-permission", &given, headers).await?;
        assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    }
    let secret = &key["apiKey"];
    let secret = secret["value"].as_str().or(secret.as_str());
    Ok(secret.ok_or("the create answers no key")?.to_string())
}

#[test]
fn the_api_answers_as_its_reference_says() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((database, _clickhouse)) = fresh_clickhouse_tables(&["LogItemV3"]).await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ]);
        let files = image()?;
        let reference = "app/FeatureSet/APIReference";
        for language in ["en", "de"] {
            let path = format!("{reference}/Locales/{language}.json");
            write(files.path(), &path, words(language)?)?;
        }
        let stylesheet = "tailwind/tailwind.0123456789ab.css";
        write(
            files.path(),
            &format!("{reference}/build/{stylesheet}"),
            "a{}",
        )?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let router = &server.router;

        // The guide is in the reader's language and has the build's stylesheet.
        let guide = get(router, "/reference/de/errors", &[]).await?;
        assert_eq!(guide.status, StatusCode::OK, "{}", guide.body);
        let german: Value = serde_json::from_str(&words("de")?)?;
        let title = german["pages"]["errors"]["title"].as_str();
        assert!(title.is_some_and(|title| guide.body.contains(title)));
        assert!(guide.body.contains(&format!("/reference/{stylesheet}")));

        // A key that may read and make labels, and read logs.
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let project = project.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let permissions = [
            "CreateProjectLabel",
            "ReadProjectLabel",
            "ReadTelemetryServiceLog",
        ];
        let secret = key_with(router, &as_owner, &project, &permissions).await?;
        let with_key = [("apikey", secret.as_str())];

        // What it is asked rightly.
        let label = |name: &str| json!({ "data": { "name": name, "color": "#1d4ed8" } });
        for name in ["Paging", "Billing"] {
            let made = post_json(router, "/api/label", &label(name), &with_key).await?;
            assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        }
        let all = json!({});
        for (limit, listed) in [(1, 1), (LIMIT_MAX, 2)] {
            let address = format!("/api/label/get-list?skip=0&limit={limit}");
            let list = post_json(router, &address, &all, &with_key).await?;
            assert_eq!(list.status, StatusCode::OK, "{}", list.body);
            let list = list.json()?;
            assert_eq!(list["data"].as_array().map(Vec::len), Some(listed));
            assert_eq!(
                [&list["count"], &list["skip"], &list["limit"]],
                [&json!(2), &json!(0), &json!(limit)]
            );
            assert_eq!(list.get("hasMore"), None);
        }
        let logs = post_json(router, "/api/logs/get-list", &all, &with_key).await?;
        assert_eq!(logs.status, StatusCode::OK, "{}", logs.body);
        assert_eq!(logs.json()?["hasMore"], false, "{}", logs.body);

        // What it is not: the status the guide gives it, and why in `error`.
        let missing = format!("/api/label/{}/get-item", Uuid::new_v4());
        let too_many = format!("/api/label/get-list?limit={}", LIMIT_MAX + 1);
        let too_large = label(&"x".repeat(1024 * 1024));
        let wrong_key = [("apikey", "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d")];
        let nameless = json!({ "data": {} });
        let refused: [(&str, &Value, Headers<'_>, u16); 11] = [
            ("/api/label/get-list", &all, &[], 401),
            ("/api/logs/get-list", &all, &[], 401),
            ("/api/label/get-list", &all, &wrong_key, 400),
            ("/api/logs/get-list", &all, &wrong_key, 400),
            ("/api/monitor/get-list", &all, &with_key, 422),
            ("/api/metrics/get-list", &all, &with_key, 422),
            (&too_many, &all, &with_key, 400),
            ("/api/label", &nameless, &with_key, 400),
            ("/api/label", &label("Paging"), &with_key, 400),
            (&missing, &all, &with_key, 404),
            ("/api/label", &too_large, &with_key, 413),
        ];
        for (address, body, headers, status) in refused {
            let answer = post_json(router, address, body, headers).await?;
            assert_eq!(answer.status.as_u16(), status, "{address}: {}", answer.body);
            assert!(guide.body.contains(&format!(">{status}<")), "{status}");
            // A body too large is not read at all.
            if status != 413 {
                let said = answer.json()?;
                let reason = said["error"].as_str().unwrap_or_default();
                assert!(!reason.is_empty(), "{address}: {said}");
            }
        }
        let again = post_json(router, "/api/label", &label("Paging"), &with_key).await?;
        assert_eq!(again.json()?["refusalCode"], "name_taken", "{}", again.body);
        Ok(())
    })
}
