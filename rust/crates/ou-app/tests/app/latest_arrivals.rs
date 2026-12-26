//! When a monitor was last heard from, as its page, the lists and the API say it (#18249).

use std::time::Duration;

use axum::http::StatusCode;
use chrono::{TimeDelta, Utc};
use ou_db_pg::{find_table, InteractionProps};
use ou_monitor::heartbeat_state::MonitorHeartbeatState;
use ou_monitor::incoming_request::iso_time;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    composition, on_a_stack_of_its_own, post_json, signed_in_owner, Services, TestResult,
};

const SECRET: &str = concat!("latest-arrivals-", "encryption-0123456789");

/// What was heard since the row was written is shown with it, on a server with Valkey and on one
/// without. The server itself reads the row as it is.
#[test]
fn a_monitor_is_shown_with_the_last_report_and_request_that_came() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let settings = [
            ("APP_ROLE", "api"),
            ("ENCRYPTION_SECRET", SECRET),
            ("VALKEY_HOST", ""),
        ];
        for settings in [&settings[..2], &settings[..]] {
            let server = composition(&services, settings).await?;
            let (routes, _) = server.mount().await?;
            let pool = &server.datastores.postgres;
            let (project, monitor) = (Uuid::new_v4(), Uuid::new_v4());
            let cookie = signed_in_owner(pool, &server.env, Uuid::new_v4(), project).await?;
            let now = Utc::now();
            let [written, asked, reported] =
                [110, 20, 5].map(|seconds| now - TimeDelta::seconds(seconds));
            let request =
                |at| json!({ "incomingRequestReceivedAt": iso_time(at), "requestMethod": "POST" });
            sqlx::query(
                r#"WITH "status" AS (
                     INSERT INTO "MonitorStatus"
                       ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
                     VALUES (1, $1, 'Operational', $1::text, '#22c55e', 1, TRUE)
                     RETURNING "_id"
                   )
                   INSERT INTO "Monitor"
                     ("_id", "version", "projectId", "name", "slug", "monitorType",
                      "currentMonitorStatusId", "incomingMonitorRequest")
                   SELECT $2, 1, $1, 'Shop', $2::text, 'Incoming Request', "_id", $3
                   FROM "status""#,
            )
            .bind(project)
            .bind(monitor)
            .bind(request(written))
            .execute(pool)
            .await?;
            let heard = MonitorHeartbeatState::with_cache(server.datastores.cache_backend());
            heard.record_incoming_request(monitor, asked).await;
            heard.record_server_report(monitor, reported).await;

            let project = project.to_string();
            let headers = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
            let select = json!({
                "serverMonitorRequestReceivedAt": true,
                "incomingMonitorRequest": true,
            });
            for path in [&format!("{monitor}/get-item"), "get-list"] {
                let path = format!("/api/monitor/{path}");
                let body = json!({ "select": select });
                let answer = post_json(&routes, &path, &body, &headers).await?;
                assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
                let answer = answer.json()?;
                let shown = answer.pointer("/data/0").unwrap_or(&answer);
                assert_eq!(
                    shown["serverMonitorRequestReceivedAt"],
                    json!({ "_type": "DateTime", "value": iso_time(reported) }),
                    "{path}"
                );
                assert_eq!(shown["incomingMonitorRequest"], request(asked), "{path}");
            }

            let table = find_table("Monitor").ok_or("no table")?;
            let own = server.database.service();
            let props = InteractionProps::root();
            let row = own
                .find_one_by_id(table, monitor, select.as_object(), &props)
                .await?
                .ok_or("the monitor is gone")?;
            assert_eq!(row["serverMonitorRequestReceivedAt"], Value::Null);
            assert_eq!(row["incomingMonitorRequest"], request(written));
            server.gate.begin_shutdown();
            server.drain_background_tasks(Duration::from_secs(5)).await;
        }
        Ok(())
    })
}
