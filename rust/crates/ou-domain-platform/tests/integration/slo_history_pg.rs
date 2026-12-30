//! What the feed of an SLO says people did to it (#17150), over a PostgreSQL database and with the
//! hooks the server writes SLOs with: a line for each change, by the person who made it, and by
//! nobody for an API key. And what no update takes from an SLO (#19596).

use crate::common::TestResult;
use chrono::{DateTime, Utc};
use ou_db_pg::{
    DbError, InteractionProps, ListChange, ListChanges, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::{
    register_model_hooks as register_platform_hooks, SecurityDataHookDeps,
};
use ou_domain_platform::testing::ensure_project;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const SLO: &str = "ServiceLevelObjective";
const RULE: &str = "ServiceLevelObjectiveBurnRateRule";
const DASHBOARD: &str = "http://localhost/dashboard";

/// A line of the feed: its event type, what it says, its details, and who did it.
type Line = (String, String, String, Option<Uuid>);

/// A project with Ada in it, and the service its SLOs are written through.
struct Team {
    pool: PgPool,
    service: PgService,
    project: Uuid,
    ada: Uuid,
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

impl Team {
    async fn over(pool: PgPool) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_platform_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(pool.clone()), None),
        )?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let team = Self {
            service: PgService::new(executor, config),
            pool,
            project: Uuid::new_v4(),
            ada: Uuid::new_v4(),
        };
        ensure_project(&team.pool, team.project).await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, 'ada@example.com', 'Ada', 'ada')"#,
        )
        .bind(team.ada)
        .execute(&team.pool)
        .await?;
        Ok(team)
    }

    /// `props`, allowed all in the project.
    fn owning(&self, mut props: InteractionProps) -> InteractionProps {
        let project = self.project.to_string();
        props.current_plan = Some(PlanType::Enterprise);
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: Vec::new(),
        });
        props.user_tenant_access_permission.insert(
            project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn ada(&self) -> InteractionProps {
        self.owning(InteractionProps::for_user(
            self.ada.to_string(),
            Some(self.project.to_string()),
        ))
    }

    fn api_key(&self) -> InteractionProps {
        self.owning(InteractionProps::for_api_key(
            self.project.to_string(),
            Uuid::new_v4().to_string(),
            Some("Terraform"),
        ))
    }

    async fn add(&self, table: &str, data: Value, by: &InteractionProps) -> TestResult<Uuid> {
        let table = ou_db_pg::find_table(table).ok_or("no such table")?;
        let mut data = row(data);
        data.insert("projectId".to_string(), json!(self.project));
        let created = self.service.create(table, data, by, Vec::new()).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("a row without an id")?)?)
    }

    async fn change(
        &self,
        (table, id): (&str, Uuid),
        data: Value,
        by: &InteractionProps,
    ) -> TestResult {
        let table = ou_db_pg::find_table(table).ok_or("no such table")?;
        let written = self
            .service
            .update_one_by_id(table, id, row(data), None, by)
            .await?;
        assert_eq!(written, 1);
        Ok(())
    }

    /// An SLO as the form makes one.
    async fn slo(&self, name: &str, by: &InteractionProps) -> TestResult<Uuid> {
        self.add(
            SLO,
            json!({
                "name": name,
                "targetPercentage": 99.9,
                "windowType": "Rolling",
                "windowDays": 30,
                "sliType": "Monitor Uptime",
            }),
            by,
        )
        .await
    }

    async fn monitor(&self, name: &str) -> TestResult<Uuid> {
        let (status, monitor) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug",
                       "color", "isOperationalState", "priority")
                VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', true, 1)"##,
        )
        .bind(status)
        .bind(self.project)
        .bind(status.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug",
                      "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'Manual', $5)"#,
        )
        .bind(monitor)
        .bind(self.project)
        .bind(name)
        .bind(monitor.to_string())
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(monitor)
    }

    /// The lines of the feed of `slo` about the SLO itself, in the order they were written.
    async fn feed(&self, slo: Uuid) -> TestResult<Vec<Line>> {
        let lines = sqlx::query_as(
            r#"SELECT "serviceLevelObjectiveFeedEventType", "feedInfoInMarkdown",
                      COALESCE("moreInformationInMarkdown", ''), "userId"
               FROM "ServiceLevelObjectiveFeed"
               WHERE "serviceLevelObjectiveId" = $1
                 AND "serviceLevelObjectiveFeedEventType" NOT LIKE 'Owner%'
               ORDER BY "createdAt""#,
        )
        .bind(slo)
        .fetch_all(&self.pool)
        .await?;
        Ok(lines)
    }

    /// The lines of `slo` past the first `known`, which is moved to the end.
    async fn news(&self, slo: Uuid, known: &mut usize) -> TestResult<Vec<Line>> {
        let mut lines = self.feed(slo).await?;
        let news = lines.split_off(*known);
        *known += news.len();
        Ok(news)
    }

    /// No line of `slo` follows the first `known`.
    async fn nothing_new(&self, slo: Uuid, known: usize) -> TestResult {
        let news = self.feed(slo).await?.split_off(known);
        assert!(news.is_empty(), "{news:?}");
        Ok(())
    }

    fn page(&self, of: &str, name: &str, id: Uuid) -> String {
        format!("[{name}]({DASHBOARD}/{}/{of}/{id})", self.project)
    }
}

fn line(event: &str, says: String, more: &str, by: Option<Uuid>) -> Line {
    (event.to_string(), says, more.to_string(), by)
}

#[tokio::test]
async fn each_change_of_an_slo_is_a_line_with_who_made_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let team = Team::over(pool).await?;
    let mail = team.monitor("Mail").await?;
    for (caller, by) in [(team.ada(), Some(team.ada)), (team.api_key(), None)] {
        let slo = team.slo("Shop up", &caller).await?;
        let mut known = 0;
        let named = team.page("slos", "SLO Shop up", slo);
        let ada = team.page("users", "Ada", team.ada);
        let (said, made_by) = match by {
            Some(_) => (
                format!("🎯 {named} was created by **{ada}**."),
                ada.as_str(),
            ),
            None => (
                format!("🎯 {named} was created."),
                "No user - it was created through the OneUptime API or by an automation.",
            ),
        };
        let more = format!(
            "**Created by**: {made_by}\n\n**Target**: 99.9%\n\n**Compliance window**: Rolling 30 days\n\n**SLI**: Monitor Uptime\n\n**At-risk threshold**: 20% of the error budget remaining\n\n**Default burn rate rules**: Fast burn (burn rate above 14.4x over 1 hour, confirmed over 5 minutes); Slow burn (burn rate above 6x over 6 hours, confirmed over 30 minutes); Slow leak (burn rate above 1x over 3 days, confirmed over 6 hours)"
        );
        // The rules every SLO is made with are named in this line, and have none of their own.
        assert_eq!(
            team.news(slo, &mut known).await?,
            [line("ServiceLevelObjectiveCreated", said, &more, by)]
        );

        let form = json!({
            "name": "Shop is up", "targetPercentage": 99.5, "windowDays": 30, "isEnabled": true,
        });
        team.change((SLO, slo), form.clone(), &caller).await?;
        let named = team.page("slos", "SLO Shop is up", slo);
        assert_eq!(
            team.news(slo, &mut known).await?,
            [line(
                "ServiceLevelObjectiveUpdated",
                format!("📝 {named} was updated: **Name** and **Target** changed."),
                "**Name**: Shop up → Shop is up\n\n**Target**: 99.9% → 99.5%",
                by,
            )]
        );
        // The same form once more.
        team.change((SLO, slo), form, &caller).await?;
        team.nothing_new(slo, known).await?;

        for (change, event, says) in [
            (
                json!({ "isEnabled": false }),
                "Disabled",
                "⏸️ {} was disabled.",
            ),
            (
                json!({ "isEnabled": true }),
                "Enabled",
                "▶️ {} was enabled.",
            ),
            (
                json!({ "isArchived": true }),
                "Archived",
                "🗄️ {} was archived.",
            ),
            (
                json!({ "isArchived": false }),
                "Restored",
                "♻️ {} was restored from the archive.",
            ),
        ] {
            team.change((SLO, slo), change, &caller).await?;
            let news = team.news(slo, &mut known).await?;
            let [(told, said, more, user)] = news.as_slice() else {
                return Err(format!("{event}: {news:?}").into());
            };
            assert_eq!(*told, format!("ServiceLevelObjective{event}"));
            assert_eq!(*said, says.replace("{}", &named));
            assert!(!more.is_empty());
            assert_eq!(*user, by);
        }

        let monitor = team.page("monitors", "Mail", mail);
        for (monitors, event, says, title) in [
            (
                json!([mail]),
                "MonitorsAttached",
                format!("🔗 Monitor {monitor} was attached to {named}."),
                "attached",
            ),
            (
                json!([]),
                "MonitorsDetached",
                format!("✂️ Monitor {monitor} was detached from {named}."),
                "detached",
            ),
        ] {
            let change = json!({ "monitors": monitors });
            team.change((SLO, slo), change, &caller).await?;
            let more = format!("**Monitors {title}**:\n\n- {monitor}\n\nThe SLO is measured against its new monitor set from the next worker tick.");
            assert_eq!(
                team.news(slo, &mut known).await?,
                [line(event, says, &more, by)]
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn each_change_of_a_burn_rate_rule_is_a_line_of_its_slo() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let team = Team::over(pool).await?;
    for (caller, by) in [(team.ada(), Some(team.ada)), (team.api_key(), None)] {
        let slo = team.slo("Shop", &caller).await?;
        let named = team.page("slos", "SLO Shop", slo);
        let mut known = team.feed(slo).await?.len();
        let rule = team
            .add(
                RULE,
                json!({
                    "serviceLevelObjectiveId": slo,
                    "name": "Checkout burns",
                    "burnRateThreshold": 14.4,
                    "longWindowInMinutes": 60,
                    "shortWindowInMinutes": 5,
                }),
                &caller,
            )
            .await?;
        let about = "🔥 Burn rate rule **Checkout burns**";
        let fires = "**Fires on**: burn rate above";
        assert_eq!(
            team.news(slo, &mut known).await?,
            [line(
                "BurnRateRuleAdded",
                format!("{about} was added to {named}."),
                &format!("{fires} 14.4x over 1 hour, confirmed over 5 minutes\n\n**When it fires**: it raises an alert\n\n**Enabled**: Yes"),
                by,
            )]
        );

        let form = json!({ "name": "Checkout burns", "isEnabled": false, "burnRateThreshold": 5 });
        team.change((RULE, rule), form.clone(), &caller).await?;
        assert_eq!(
            team.news(slo, &mut known).await?,
            [line(
                "BurnRateRuleChanged",
                format!("{about} on {named} was updated: **Enabled** and **Burn rate threshold** changed."),
                "**Enabled**: On → Off\n\n**Burn rate threshold**: 14.4x → 5x",
                by,
            )]
        );
        team.change((RULE, rule), form, &caller).await?;
        team.nothing_new(slo, known).await?;

        team.change((RULE, rule), json!({ "isEnabled": true }), &caller)
            .await?;
        assert_eq!(
            team.news(slo, &mut known).await?,
            [line(
                "BurnRateRuleChanged",
                format!("{about} on {named} was enabled."),
                "The rule is evaluated again on the next worker tick.",
                by,
            )]
        );

        let rules = ou_db_pg::find_table(RULE).ok_or("no such table")?;
        let deleted = team
            .service
            .delete_one_by_id(rules, rule, false, &caller)
            .await?;
        assert_eq!(deleted, 1);
        assert_eq!(
            team.news(slo, &mut known).await?,
            [line(
                "BurnRateRuleRemoved",
                format!("{about} was removed from {named}."),
                &format!("{fires} 5x over 1 hour, confirmed over 5 minutes\n\nAny alerts and incidents the rule had open were resolved."),
                by,
            )]
        );
    }
    Ok(())
}

/// An edit of many SLOs tells of those it changed, entries added to a list are told as a list
/// sent whole is, and what OneUptime writes for itself is not told.
#[tokio::test]
async fn only_what_a_write_changed_is_told() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let team = Team::over(pool).await?;
    let ada = team.ada();
    let slos = ou_db_pg::find_table(SLO).ok_or("no such table")?;
    let (shop, mail) = (team.slo("Shop", &ada).await?, team.slo("Mail", &ada).await?);
    team.change((SLO, mail), json!({ "targetPercentage": 95 }), &ada)
        .await?;
    let mut of_shop = team.feed(shop).await?.len();
    let of_mail = team.feed(mail).await?.len();

    let both = row(json!({ "_id": { "_type": "Includes", "value": [shop, mail] } }));
    let target = row(json!({ "targetPercentage": 95 }));
    let update = UpdateBy::new(both, target, ada.clone());
    assert_eq!(team.service.update_by(slos, update).await?, 2);
    let updated = "ServiceLevelObjectiveUpdated";
    let named = team.page("slos", "SLO Shop", shop);
    assert_eq!(
        team.news(shop, &mut of_shop).await?,
        [line(
            updated,
            format!("📝 {named} was updated: **Target** changed from 99.9% to 95%."),
            "**Target**: 99.9% → 95%",
            Some(team.ada),
        )]
    );
    team.nothing_new(mail, of_mail).await?;

    let colors = json!({ "name": "production", "color": "#22c55e" });
    let label = team.add("Label", colors, &ada).await?;
    let added = ListChange {
        add: vec![label],
        remove: Vec::new(),
    };
    let lists = ListChanges::from([("labels".to_string(), added)]);
    team.service
        .update_one_by_id(slos, shop, PgRow::new(), Some(lists), &ada)
        .await?;
    assert_eq!(
        team.news(shop, &mut of_shop).await?,
        [line(
            updated,
            format!("📝 {named} was updated: **Labels** changed from _none_ to production."),
            "**Labels**: _none_ → production",
            Some(team.ada),
        )]
    );

    // An evaluation's columns, and the monitors a monitor rule moves.
    let root = InteractionProps::root();
    let monitor = team.monitor("Checkout").await?;
    let measured = json!({ "currentBurnRate": 2, "sloStatus": "Healthy", "monitors": [monitor] });
    team.change((SLO, shop), measured, &root).await?;
    team.nothing_new(shop, of_shop).await?;

    // A feed that cannot be written fails no write, and has its line once it can be (#19147).
    sqlx::query(r#"ALTER TABLE "ServiceLevelObjectiveFeed" RENAME TO "FeedThatIsAway""#)
        .execute(&team.pool)
        .await?;
    team.change((SLO, shop), json!({ "isEnabled": false }), &ada)
        .await?;
    let written_by = Utc::now();
    sqlx::query(r#"ALTER TABLE "FeedThatIsAway" RENAME TO "ServiceLevelObjectiveFeed""#)
        .execute(&team.pool)
        .await?;
    let mut news = Vec::new();
    for _ in 0..200 {
        news = team.news(shop, &mut of_shop).await?;
        if !news.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let told: Vec<(&str, &str)> = (news.iter())
        .map(|(event, said, ..)| (event.as_str(), said.as_str()))
        .collect();
    let said = format!("⏸️ {named} was disabled.");
    assert_eq!(told, [("ServiceLevelObjectiveDisabled", said.as_str())]);
    let posted_at: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "postedAt" FROM "ServiceLevelObjectiveFeed"
           WHERE "serviceLevelObjectiveId" = $1 AND "feedInfoInMarkdown" = $2"#,
    )
    .bind(shop)
    .bind(&said)
    .fetch_one(&team.pool)
    .await?;
    assert!(posted_at < written_by, "{posted_at}, before {written_by}");
    Ok(())
}

/// An update holds only what changes. One that would leave an SLO without the threshold or the
/// metric that its type needs is refused, as a create without it is, and one that names the type
/// again is saved.
#[tokio::test]
async fn an_update_leaves_an_slo_what_its_type_needs() -> TestResult {
    const NO_THRESHOLD: &str = "A Request Latency SLO needs a latency threshold: the milliseconds within which a request counts as good. Set latencyThresholdInMilliseconds, such as 300.";
    const NO_METRIC: &str =
        "A Metric SLO requires metricQueryConfig specifying the metric name and good-event rule.";
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let team = Team::over(pool).await?;
    let terraform = team.api_key();
    let mut made = Vec::new();
    for (name, measures) in [
        ("Answers", json!({ "sliType": "Request Success" })),
        (
            "Fast answers",
            json!({ "sliType": "Request Latency", "latencyThresholdInMilliseconds": 300 }),
        ),
        (
            "Orders",
            json!({ "sliType": "Metric", "metricQueryConfig": {
                "metricName": "shop.orders", "kind": "Counter", "goodFilter": "@outcome:paid",
            } }),
        ),
    ] {
        let mut slo = row(json!({ "name": name, "targetPercentage": 99 }));
        slo.extend(row(measures));
        made.push(team.add(SLO, Value::Object(slo), &terraform).await?);
    }
    let [answers, fast, orders] = made[..] else {
        return Err("not three SLOs".into());
    };
    let table = ou_db_pg::find_table(SLO).ok_or("no such table")?;
    let change = |slo: Uuid, data: Value| {
        (team.service).update_one_by_id(table, slo, row(data), None, &terraform)
    };

    for (slo, data, why) in [
        (
            fast,
            json!({ "latencyThresholdInMilliseconds": null }),
            NO_THRESHOLD,
        ),
        (
            fast,
            json!({ "sliType": "Request Latency", "latencyThresholdInMilliseconds": null }),
            NO_THRESHOLD,
        ),
        (
            answers,
            json!({ "sliType": "Request Latency" }),
            NO_THRESHOLD,
        ),
        (orders, json!({ "metricQueryConfig": null }), NO_METRIC),
        (answers, json!({ "sliType": "Metric" }), NO_METRIC),
    ] {
        let refused = change(slo, data.clone()).await;
        assert!(
            matches!(&refused, Err(DbError::BadData(words)) if words == why),
            "{data}: {refused:?}"
        );
    }

    for (slo, data) in [
        (
            fast,
            json!({ "name": "Quick answers", "sliType": "Request Latency" }),
        ),
        (
            orders,
            json!({ "name": "Paid orders", "sliType": "Metric" }),
        ),
        (
            answers,
            json!({ "latencyThresholdInMilliseconds": null, "metricQueryConfig": null }),
        ),
        (
            fast,
            json!({ "sliType": "Request Success", "latencyThresholdInMilliseconds": null }),
        ),
    ] {
        assert_eq!(change(slo, data.clone()).await?, 1, "{data}");
    }
    let kept: Vec<(String, String, Option<i32>, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "sliType", "latencyThresholdInMilliseconds",
                  "metricQueryConfig"->>'metricName'
           FROM "ServiceLevelObjective" WHERE "_id" = ANY($1) ORDER BY "name""#,
    )
    .bind(&made)
    .fetch_all(&team.pool)
    .await?;
    let requests = "Request Success".to_string();
    assert_eq!(
        kept,
        [
            ("Answers".to_string(), requests.clone(), None, None),
            (
                "Paid orders".to_string(),
                "Metric".to_string(),
                None,
                Some("shop.orders".to_string())
            ),
            ("Quick answers".to_string(), requests, None, None),
        ]
    );
    Ok(())
}
