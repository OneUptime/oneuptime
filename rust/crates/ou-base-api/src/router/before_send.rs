//! What the read routes put over the records of a table before they send them (Node's
//! `BaseAPI.onBeforeSendRecords`).

use super::BaseApiState;
use async_trait::async_trait;
use ou_db_pg::PgRow;
use ou_schema_ir::PgTableDescriptor;

/// Knows of a table's records what is newer than their rows.
#[async_trait]
pub trait BeforeSend: Send + Sync {
    /// Puts it over `records` of `table`, as they were read: with the columns the caller asked
    /// for and may read, which are all it may change.
    async fn before_send(&self, table: &'static PgTableDescriptor, records: &mut [PgRow]);
}

impl BaseApiState {
    pub(super) async fn before_send(
        &self,
        table: &'static PgTableDescriptor,
        records: &mut [PgRow],
    ) {
        if let Some(before_send) = &self.before_send {
            before_send.before_send(table, records).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::InMemoryAuthResolver;
    use crate::router::BaseApiRouter;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::Router;
    use http_body_util::BodyExt as _;
    use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tower::ServiceExt as _;
    use uuid::Uuid;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
    const PRINTER: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222222);
    const MASTER_KEY: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555555);

    /// Says of each incident that was read with its title that it is over by now.
    struct Over;

    #[async_trait]
    impl BeforeSend for Over {
        async fn before_send(&self, table: &'static PgTableDescriptor, records: &mut [PgRow]) {
            if table.table_name != "Incident" {
                return;
            }
            for title in records.iter_mut().filter_map(|row| row.get_mut("title")) {
                if let Some(text) = title.as_str() {
                    *title = json!(format!("{text}, over by now"));
                }
            }
        }
    }

    async fn ask(app: &Router, path: &str, select: Value) -> TestResult<String> {
        let request = Request::post(format!("/api/incident/{path}"))
            .header("content-type", "application/json")
            .header("apikey", MASTER_KEY.to_string())
            .body(Body::from(json!({ "select": select }).to_string()))?;
        let answer = app.clone().oneshot(request).await?;
        let status = answer.status();
        let body = answer.into_body().collect().await?.to_bytes();
        let body = String::from_utf8(body.to_vec())?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        Ok(body)
    }

    #[tokio::test]
    async fn a_list_a_record_and_an_export_are_sent_with_what_is_put_over_them() -> TestResult {
        let database = Arc::new(InMemoryPgExecutor::new());
        for id in [PRINTER, Uuid::new_v4()] {
            let row = json!({ "_id": id, "projectId": PROJECT, "title": "Printer broken" });
            let row = row.as_object().cloned().unwrap_or_default();
            database.seed_row("Incident", row);
        }
        let callers = Arc::new(InMemoryAuthResolver::new("test-secret"));
        callers.set_master_api_key(MASTER_KEY, Some(Uuid::nil().to_string()));
        let service = Arc::new(PgService::new(database, PgServiceConfig::default()));
        let state = BaseApiState::new(service, callers);
        let item = format!("{PRINTER}/get-item");
        for (state, title) in [
            (state.clone(), "Printer broken"),
            (
                state.with_before_send(Arc::new(Over)),
                "Printer broken, over by now",
            ),
        ] {
            let app = BaseApiRouter::build_on(state, "/api");
            let select = json!({ "title": true });
            let list: Value = serde_json::from_str(&ask(&app, "get-list", select.clone()).await?)?;
            let titles: Vec<&Value> = list["data"]
                .as_array()
                .ok_or("no list")?
                .iter()
                .map(|incident| &incident["title"])
                .collect();
            assert_eq!(titles, [&json!(title), &json!(title)]);
            let one: Value = serde_json::from_str(&ask(&app, &item, select.clone()).await?)?;
            assert_eq!(one["title"], json!(title));
            let export = ask(&app, "get-list?output-type=csv", select).await?;
            assert_eq!(export.matches(title).count(), 2, "{export}");

            // A column that was not asked for is not there to be changed.
            let without: Value =
                serde_json::from_str(&ask(&app, &item, json!({ "description": true })).await?)?;
            assert_eq!(without.get("title"), None);
        }
        Ok(())
    }

    #[tokio::test]
    async fn base_api_rejects_cross_origin_and_text_plain_cookie_csrf_writes() -> TestResult {
        let database = Arc::new(InMemoryPgExecutor::new());
        let callers = Arc::new(InMemoryAuthResolver::new("test-secret"));
        let service = Arc::new(PgService::new(database, PgServiceConfig::default()));
        let app = BaseApiRouter::build_on(BaseApiState::new(service, callers), "/api");

        // 1. Sibling-subdomain same-site POST with user-token cookie is rejected with 403.
        let req = Request::post(format!("/api/incident?tenantid={PROJECT}"))
            .header("host", "oneuptime.example.com")
            .header("origin", "https://status.example.com")
            .header("sec-fetch-site", "same-site")
            .header("cookie", "user-token=sess-jwt")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "data": { "title": "x" } }).to_string()))?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // 2. Same-origin text/plain simple POST with user-token cookie is rejected with 400.
        let req = Request::post(format!("/api/incident?tenantid={PROJECT}"))
            .header("host", "oneuptime.example.com")
            .header("origin", "https://oneuptime.example.com")
            .header("sec-fetch-site", "same-origin")
            .header("cookie", "user-token=sess-jwt")
            .header("content-type", "text/plain")
            .body(Body::from(json!({ "data": { "title": "x" } }).to_string()))?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }
}
