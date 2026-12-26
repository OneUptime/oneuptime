//! A whole server that bills its projects, as OneUptime Cloud does (#19336): as long as a project
//! has no payment method, the preview of its import says that monitors which are checked need one,
//! and so does the report of the server's own worker.

use super::*;
use crate::support::{get, on_a_stack_of_its_own, post_json, signed_in_owner, LIMIT};
use crate::without_valkey::booted;

/// The setting that names the plan a new project is on.
const FREE_PLAN: &str = "SUBSCRIPTION_PLAN_FREE";

/// Somebody who brings Uptime Kuma over to their project, in their browser.
struct Importer {
    routes: Router,
    cookie: String,
    project: String,
}

impl Importer {
    /// What the server answers at `path`, to `body` where there is one.
    async fn ask(&self, path: &str, body: Option<&Value>) -> TestResult<Value> {
        let path = format!("/api/tool-import/{path}");
        let headers = [
            ("cookie", self.cookie.as_str()),
            ("tenantid", self.project.as_str()),
        ];
        let answer = match body {
            Some(body) => post_json(&self.routes, &path, body, &headers).await?,
            None => get(&self.routes, &path, &headers).await?,
        };
        assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
        answer.json()
    }

    /// Uploads a backup with a website and an office whose status somebody sets: the run, and
    /// the items of its preview.
    async fn upload(&self) -> TestResult<(String, Value)> {
        let backup = json!({ "version": "1.23.11", "notificationList": [], "monitorList": [
            { "id": 1, "name": "Shop", "type": "http", "url": "https://shop.example.com", "interval": 60 },
            { "id": 2, "name": "Office", "type": "manual", "interval": 60 },
        ] });
        let file = json!({
            "source": "UptimeKuma",
            "fileName": "kuma-backup.json",
            "content": backup.to_string(),
        });
        let kept = self.ask("upload", Some(&file)).await?;
        let run = kept["runId"].as_str().ok_or("the run's id")?.to_string();
        let page = self.ask(&format!("run/{run}"), None).await?;
        Ok((run, page["plan"]["items"].clone()))
    }

    /// The report of `run`, once the server's worker has written it.
    async fn report(&self, run: &str) -> TestResult<Value> {
        let started = std::time::Instant::now();
        loop {
            let page = self.ask(&format!("run/{run}"), None).await?;
            if page["report"].is_object() {
                return Ok(page["report"].clone());
            }
            if started.elapsed() > LIMIT {
                return Err(format!("no report after {LIMIT:?}: {page}").into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

#[test]
fn a_billed_server_says_before_and_after_an_import_that_monitors_need_a_payment_method(
) -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let billing = [
            ("APP_ROLE", "all"),
            ("BILLING_ENABLED", "true"),
            ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
            (FREE_PLAN, "Free,price_free_m,price_free_y,0,0,1,0"),
        ];
        let mut server = composition(&services, &billing).await?;
        server.env_names = vec![FREE_PLAN.to_string()];
        let pool = server.datastores.postgres.clone();
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &server.env, Uuid::new_v4(), project).await?;
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m' WHERE "_id" = $1"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let running = booted(&server).await?;
        let importer = Importer {
            routes: running.router(),
            cookie,
            project: project.to_string(),
        };

        let needs_one = json!({ "code": "MonitorNeedsPaymentMethod" });
        let (run, items) = importer.upload().await?;
        assert_eq!(item(&items, "Monitor:1")?["reason"], needs_one);
        assert_eq!(item(&items, "Monitor:2")?["action"], "Create");

        // Ticked all the same: the worker finds what the preview found.
        let ticked = json!({ "selectedKeys": ["Monitor:1"] });
        importer
            .ask(&format!("run/{run}/start"), Some(&ticked))
            .await?;
        let report = importer.report(&run).await?;
        assert_eq!(item(&report["items"], "Monitor:1")?["reason"], needs_one);

        // A payment method counts as soon as the project has it.
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderCustomerId" = 'cus_made_up',
                      "paymentProviderHasPaymentMethod" = TRUE,
                      "paymentProviderPaymentMethodReadAt" = now()
                WHERE "_id" = $1"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let (_, items) = importer.upload().await?;
        assert_eq!(item(&items, "Monitor:1")?["action"], "Create");

        server.gate.begin_shutdown();
        running
            .drain_background_tasks(std::time::Duration::from_secs(5))
            .await;
        Ok(())
    })
}
