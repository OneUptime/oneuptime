//! What the insights of a project tell of its other services (#18873): all of them while nobody is
//! kept from one, and once a label sets a service, an SLO and a cloud account apart from somebody,
//! only what everybody who reads the insight may read.

use ou_db_ch::ClickHouseClient;

use super::*;

/// What takes the others out of the insights that were written before.
const LEAVE_OTHERS_OUT: &str = include_str!(
    "../../../../ou-db-pg/migrations/1809357790000-LeaveOthersOutOfStoredInsights.sql"
);

type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What a scan wrote about one of the services.
struct Written {
    id: Uuid,
    insight_type: String,
    service: String,
    /// Its title, its text and its evidence.
    text: String,
    evidence: Value,
}

async fn written(pool: &PgPool, project_id: Uuid) -> Result<Vec<Written>, sqlx::Error> {
    let rows = insights(pool, project_id).await?;
    rows.iter()
        .map(|row| {
            let title: String = row.try_get("title")?;
            let detail: String = row.try_get("detailMarkdown")?;
            let evidence: Value = row.try_get("evidence")?;
            Ok(Written {
                id: row.try_get("_id")?,
                insight_type: row.try_get("insightType")?,
                service: row.try_get("serviceName")?,
                text: format!("{title}\n{detail}\n{evidence}"),
                evidence,
            })
        })
        .collect()
}

fn find<'a>(
    insights: &'a [Written],
    insight_type: &str,
    service: &str,
) -> Result<&'a Written, String> {
    insights
        .iter()
        .find(|it| it.insight_type == insight_type && it.service == service)
        .ok_or_else(|| format!("no {insight_type} of {service}"))
}

/// The one that each of the insights waits behind, by its kind and its service.
fn behind<'a>(insights: &'a [Written], insight: &Written) -> Option<(&'a str, &'a str)> {
    let first = insight.evidence["relatedTo"].as_str()?;
    insights
        .iter()
        .find(|it| it.id.to_string() == first)
        .map(|it| (it.insight_type.as_str(), it.service.as_str()))
}

/// The shop calls payroll, has an SLO that burns and a cloud bill that grew. Answers the SLO and
/// the cloud account.
async fn seed_neighbours(
    pool: &PgPool,
    project_id: Uuid,
    shop: Uuid,
    payroll: Uuid,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityKey", "entityType",
               "resourceType", "resourceId")
           VALUES ($1, 1, $3, 'svc:shop', 'service', 'Service', $4),
                  ($2, 1, $3, 'svc:payroll', 'service', 'Service', $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(shop)
    .bind(payroll)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship" ("_id", "version", "projectId",
               "fromEntityKey", "toEntityKey", "relationshipType")
           VALUES ($1, 1, $2, 'svc:shop', 'svc:payroll', 'depends-on')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    let slo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "targetPercentage", "isEnabled", "isArchived", "currentBurnRate",
               "errorBudgetRemainingPercentage", "sloStatus")
           VALUES ($1, 1, $2, 'Shop SLO', $3, 99.9, TRUE, FALSE, 9.0, 0.0, 'Budget Exhausted')"#,
    )
    .bind(slo)
    .bind(project_id)
    .bind(format!("shop-slo-{slo}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ($1, $2)"#,
    )
    .bind(slo)
    .bind(shop)
    .execute(pool)
    .await?;
    let account = Uuid::new_v4();
    let anomaly = json!({
        "service": "shop", "day": Utc::now().format("%Y-%m-%d").to_string(),
        "amount": 1000.0, "usual": 400.0,
    });
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider",
               "accountId", "costSummary")
           VALUES ($1, 1, $2, 'Prod', 'AWS', '111122223333', $3)"#,
    )
    .bind(account)
    .bind(project_id)
    .bind(json!({ "currency": "USD", "anomalies": [anomaly] }))
    .execute(pool)
    .await?;
    Ok((slo, account))
}

/// Two services whose errors are logged more than usual, and requests of the shop that got slow:
/// the slowest loads each salary from payroll on its own.
fn telemetry(project_id: Uuid, shop: Uuid, payroll: Uuid) -> (Vec<Value>, Vec<Value>) {
    let now = Utc::now();
    let mut logs = Vec::new();
    for (service_id, count) in [(shop, 200), (payroll, 150)] {
        let ago = (0..count).map(|index| Duration::seconds(10 + index * 10));
        for ago in ago.chain((2..26).map(Duration::hours)) {
            let failed = "the request failed";
            let nothing = json!({});
            logs.push(log_row(
                project_id,
                service_id,
                "Error",
                failed,
                "",
                nothing,
                now - ago,
            ));
        }
    }

    let span = |trace_id: &str, parent: Option<&str>, name: &str, start, duration_ms| {
        let (service_id, kind, span_id) = match parent {
            Some(_) => (payroll, "SPAN_KIND_CLIENT", Uuid::new_v4().to_string()),
            None => (shop, "SPAN_KIND_SERVER", format!("root-{trace_id}")),
        };
        let attributes = match parent {
            Some(_) => json!({ "db.system": "postgresql", "db.statement": name }),
            None => json!({ "http.request.method": "GET" }),
        };
        span_row(SpanSeed {
            project_id,
            service_id,
            trace_id,
            span_id,
            parent_span_id: parent,
            name,
            kind,
            start,
            duration_ms,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes,
        })
    };
    let mut spans = Vec::new();
    for index in 0..200 {
        let start = now - Duration::hours(24) + Duration::minutes(index * 5);
        spans.push(span(
            &format!("{index:032x}"),
            None,
            "GET /orders",
            start,
            400,
        ));
    }
    for index in 0..120 {
        let start = now - Duration::minutes(50) + Duration::seconds(index * 20);
        let trace_id = format!("{:032x}", 20_000 + index);
        let duration_ms = if index == 119 { 2500 } else { 2400 };
        spans.push(span(&trace_id, None, "GET /orders", start, duration_ms));
        if index == 119 {
            let parent = format!("root-{trace_id}");
            for load in 0..30 {
                let start = start + Duration::milliseconds(10 + load * 80);
                spans.push(span(&trace_id, Some(&parent), "SELECT salary", start, 70));
            }
        }
    }
    (logs, spans)
}

const KINDS: [&str; 3] = ["NewException", "ErrorLogSpike", "TraceLatencyRegression"];

/// A project whose shop calls its payroll: both have an exception that is new and more errors in
/// their logs, and the shop's requests got slow.
struct Project {
    pool: PgPool,
    id: Uuid,
    payroll: Uuid,
    slo: Uuid,
    account: Uuid,
    scanner: InsightScanner,
}

impl Project {
    async fn open(pool: &PgPool, clickhouse: &ClickHouseClient) -> Outcome<Self> {
        let id = seed_project(pool, true, false).await?;
        let shop = seed_service(pool, id, "shop").await?;
        let payroll = seed_service(pool, id, "payroll").await?;
        let (slo, account) = seed_neighbours(pool, id, shop, payroll).await?;
        for (entity_id, message, fingerprint) in [
            (shop, "no such order", "fp-shop"),
            (payroll, "no such salary", "fp-payroll"),
        ] {
            let seed = ExceptionSeed {
                project_id: id,
                entity_id,
                message,
                fingerprint,
                count: 9,
                first_seen_at: Utc::now() - Duration::hours(1),
                error_class: "code-fault",
                merged_into: None,
            };
            seed_exception(pool, seed).await?;
        }
        let (logs, spans) = telemetry(id, shop, payroll);
        for (table, rows) in [("LogItemV3", logs), ("SpanItemV3", spans)] {
            clickhouse
                .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
                .await?;
        }
        Ok(Self {
            pool: pool.clone(),
            id,
            payroll,
            slo,
            account,
            scanner: InsightScanner::new(
                pool.clone(),
                Some(clickhouse.clone()),
                products(pool, ""),
                None,
            ),
        })
    }

    /// The five insights after a scan that filed `created` of them, and found the others again.
    async fn scan(&self, created: u64) -> Outcome<Vec<Written>> {
        let summary = self.scanner.scan_all_projects(&never_out_of_time).await;
        assert_eq!(
            (summary.created, summary.refreshed),
            (created, 5 - created),
            "{summary:?}"
        );
        Ok(written(&self.pool, self.id).await?)
    }

    /// From now on a team reads nothing that carries a label; payroll, the SLO and the cloud
    /// account carry one.
    async fn set_apart(&self) -> TestResult {
        let (label, team, reads) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, 'Confidential', 'confidential', '#000000')"#,
        )
        .bind(label)
        .bind(self.id)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Support', 'support')"#,
        )
        .bind(team)
        .bind(self.id)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
                   "scope", "isBlockPermission")
               VALUES ($1, 1, $2, $3, 'ProjectMember', 'All', TRUE)"#,
        )
        .bind(reads)
        .bind(self.id)
        .bind(team)
        .execute(&self.pool)
        .await?;
        for (table, column, id) in [
            ("TeamPermissionLabel", "teamPermissionId", reads),
            ("ServiceLabel", "serviceId", self.payroll),
            (
                "ServiceLevelObjectiveLabel",
                "serviceLevelObjectiveId",
                self.slo,
            ),
            ("CloudAccountLabel", "cloudAccountId", self.account),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("{column}", "labelId") VALUES ($1, $2)"#
            )))
            .bind(id)
            .bind(label)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// That an insight of the shop tells of nothing that is set apart.
    fn assert_tells_of_the_shop_alone(&self, insight: &Written) {
        let id = self.payroll.to_string();
        for word in ["payroll", "salary", &id] {
            assert!(!insight.text.contains(word), "{word}: {}", insight.text);
        }
        let priority = &insight.evidence["impactPriority"];
        for key in ["sloBurnRate", "dailyCostIncreaseUsd", "costIncreasePercent"] {
            assert!(priority.get(key).is_none(), "{key}: {priority}");
        }
        assert_eq!(priority["connectedServiceCount"], 0, "{priority}");
        assert!(priority["score"].is_number(), "{priority}");
    }
}

#[tokio::test]
async fn an_insight_tells_what_everybody_who_reads_it_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project = Project::open(&pool, &clickhouse).await?;

    let open = project.scan(5).await?;
    for kind in KINDS {
        let insight = find(&open, kind, "shop")?;
        let priority = &insight.evidence["impactPriority"];
        assert_eq!(priority["sloBurnRate"], 9.0, "{priority}");
        assert_eq!(priority["dailyCostIncreaseUsd"], 600.0, "{priority}");
        assert_eq!(priority["connectedServiceCount"], 1, "{priority}");
    }
    // A spike is that of a service's own lines, whoever reads it.
    for (service, lines) in [("shop", 200), ("payroll", 150)] {
        let spike = &find(&open, "ErrorLogSpike", service)?.evidence["logSpike"];
        assert_eq!(spike["recentErrorCount"], lines);
    }
    let slow = find(&open, "TraceLatencyRegression", "shop")?;
    assert!(slow.text.contains("SELECT salary"), "{}", slow.text);
    // The five have one cause, in the service that is called.
    for insight in &open {
        let first = ("NewException", "payroll");
        let is_first = (insight.insight_type.as_str(), insight.service.as_str()) == first;
        assert_eq!(behind(&open, insight), (!is_first).then_some(first));
    }

    // What an insight says is brought to it by the next scan that finds it again.
    project.set_apart().await?;
    let narrowed = project.scan(0).await?;
    for kind in KINDS {
        project.assert_tells_of_the_shop_alone(find(&narrowed, kind, "shop")?);
    }
    // Whoever reads what waits behind an insight may read that one.
    for insight in &narrowed {
        let first = ("NewException", insight.service.as_str());
        let is_first = insight.insight_type == first.0;
        assert_eq!(behind(&narrowed, insight), (!is_first).then_some(first));
    }
    Ok(())
}

#[tokio::test]
async fn what_was_written_before_leaves_the_others_out_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project = Project::open(&pool, &clickhouse).await?;
    project.scan(5).await?;
    // Each named what was found with it then, and a log spike the services with the most lines.
    sqlx::query(r#"UPDATE "AIInsight" SET "evidence" = "evidence" || $1"#)
        .bind(json!({ "correlation": {
            "episodeKey": "ep-1",
            "isPrimary": false,
            "suppressDuplicateFixDispatch": true,
            "correlatedAt": "2026-12-01T08:00:00.000Z",
            "primaryFingerprint": "fp-payroll",
            "correlatedCount": 5,
            "correlatedTypes": KINDS,
            "correlatedServices": ["payroll", "shop"],
            "correlatedSummaries": [{ "title": "New exception in payroll" }],
            "unifiedSummary": "payroll and shop have problems",
        } }))
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "AIInsight" SET "evidence" = jsonb_set("evidence", '{logSpike,topServices}', $1)
            WHERE "insightType" = 'ErrorLogSpike'"#,
    )
    .bind(json!([
        { "serviceName": "shop", "count": 200 },
        { "serviceName": "payroll", "count": 150 },
    ]))
    .execute(&pool)
    .await?;
    let open = written(&pool, project.id).await?;

    // Where nobody is kept from anything, the insights stay as they are.
    sqlx::raw_sql(LEAVE_OTHERS_OUT).execute(&pool).await?;
    let same = written(&pool, project.id).await?;
    let texts = |insights: &[Written]| -> Vec<String> {
        insights.iter().map(|it| it.text.clone()).collect()
    };
    assert_eq!(texts(&same), texts(&open));

    project.set_apart().await?;
    sqlx::raw_sql(LEAVE_OTHERS_OUT).execute(&pool).await?;
    let kept = written(&pool, project.id).await?;
    for insight in &kept {
        assert_eq!(insight.evidence.get("impactPriority"), None);
        // Which fix belongs to which insight stays.
        let mut correlation = insight.evidence["correlation"].clone();
        let own = correlation["primaryFingerprint"].take();
        assert!(own.is_string() && own != "fp-payroll", "{own}");
        assert_eq!(
            correlation,
            json!({
                "episodeKey": "ep-1",
                "isPrimary": false,
                "suppressDuplicateFixDispatch": true,
                "correlatedAt": "2026-12-01T08:00:00.000Z",
                "primaryFingerprint": null,
                "correlatedCount": 1,
                "correlatedTypes": [insight.insight_type],
                "correlatedSummaries": [],
                "unifiedSummary": "",
            })
        );
    }
    let exception = find(&kept, "NewException", "shop")?;
    assert!(!exception.text.contains("payroll"), "{}", exception.text);
    assert_eq!(
        exception.evidence["exception"],
        find(&open, "NewException", "shop")?.evidence["exception"]
    );
    let spike = find(&kept, "ErrorLogSpike", "shop")?;
    assert!(
        spike.text.starts_with(
            "Error-log spike in shop\n**Error-log spike detected**\n\n- Error/Fatal logs of the service in the last 60 minutes: 200\n{"
        ),
        "{}",
        spike.text
    );
    assert_eq!(
        spike.evidence["logSpike"],
        json!({ "windowMinutes": 60, "topServices": [{ "serviceName": "shop", "count": 200 }] })
    );

    // The next scan writes what may be told of the others.
    let found = project.scan(0).await?;
    for kind in KINDS {
        project.assert_tells_of_the_shop_alone(find(&found, kind, "shop")?);
    }
    Ok(())
}
