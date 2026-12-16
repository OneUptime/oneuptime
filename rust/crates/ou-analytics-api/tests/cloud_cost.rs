//! `POST /cloud-cost/export` and `POST /cloud-cost/breakdown` on a real
//! ClickHouse and Postgres (#14468 finding 5): the FOCUS 1.2 file holds the
//! rows the caller may read, each named by its account and the billing
//! account its connection reads through, over a window of at most 93
//! days; the breakdown sums the same rows as the Costs page does, in the
//! project's basis and its accounts' currency, with the period before.

mod common;

use axum::http::{Method, StatusCode};
use axum::Router;
use common::{send_json, send_json_with_headers, TEST_TENANT_ID};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    PermissionScope, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OTHER_PROJECT: &str = "33333333-3333-4000-8000-000000000001";
const CONNECTION: &str = "c0000000-0000-4000-8000-000000000001";
const PROD: &str = "a0000000-0000-4000-8000-000000000001";
const PAYER: &str = "a0000000-0000-4000-8000-000000000002";
const LABEL_PROD: &str = "1abe1000-0000-4000-8000-000000000001";
const LABEL_PAYER: &str = "1abe1000-0000-4000-8000-000000000002";
const ENVIRONMENT: &str = "e0000000-0000-4000-8000-000000000001";

fn grant(permission: &str, label_ids: &[&str]) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: label_ids.iter().map(ToString::to_string).collect(),
        is_block_permission: false,
        scope: (!label_ids.is_empty()).then_some(PermissionScope::Labels),
        team_id: None,
        team_name: None,
    }
}

fn resolver() -> Arc<InMemoryAuthResolver> {
    let resolver = InMemoryAuthResolver::new(concat!("cloud-cost", "-routes-", "signing"));
    resolver.add_project(ProjectAuthState {
        project_id: TEST_TENANT_ID.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    Arc::new(resolver)
}

fn bearer(
    resolver: &InMemoryAuthResolver,
    rows: Vec<UserPermission>,
) -> Result<String, Box<dyn std::error::Error>> {
    let user_id = Uuid::new_v4().to_string();
    resolver.set_user_global_permissions(
        &user_id,
        UserGlobalAccessPermission {
            project_ids: vec![TEST_TENANT_ID.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        &user_id,
        TEST_TENANT_ID,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id,
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

/// One day's cost of a resource, as the cost reader writes it.
#[allow(clippy::too_many_arguments)]
fn cost_row(
    project: &str,
    account: &str,
    cloud_account_id: &str,
    day: &str,
    service: &str,
    region: &str,
    resource: &str,
    figures: (f64, f64, f64),
    tags: Value,
) -> Value {
    let (cost, amortized, net) = figures;
    json!({
        "projectId": project,
        "cloudAccountId": account,
        "cloudConnectionId": CONNECTION,
        "provider": "aws",
        "accountId": cloud_account_id,
        "day": format!("{day} 00:00:00"),
        "service": service,
        "region": region,
        "resourceId": resource,
        "cost": cost,
        "amortizedCost": amortized,
        "netCost": net,
        "currency": "USD",
        "costInUsd": cost,
        "amortizedCostInUsd": amortized,
        "netCostInUsd": net,
        "readAt": "2026-12-01 06:00:00",
        "tags": tags,
        "_id": Uuid::new_v4().to_string(),
        "createdAt": "2026-12-01 06:00:00",
    })
}

async fn seed() -> Result<
    Option<(
        ou_testkit::TestPgDatabase,
        PgPool,
        ou_testkit::TestClickHouseDatabase,
        ClickHouseClient,
    )>,
    Box<dyn std::error::Error>,
> {
    let Some((pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((ch_db, ch_client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(None);
    };

    let p = TEST_TENANT_ID;
    let summary = json!({"currency": "USD", "monthToDate": 10}).to_string();
    let statements = [
        format!(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color) VALUES
               ('{LABEL_PROD}', 1, '{p}', 'Prod', 'prod', '#00ff00'),
               ('{LABEL_PAYER}', 1, '{p}', 'Payer', 'payer', '#ff0000')"#
        ),
        format!(
            r#"INSERT INTO "CloudConnection" (_id, version, "projectId", name, provider, secrets, config) VALUES
               ('{CONNECTION}', 1, '{p}', 'AWS organization', 'aws', '',
                '{{"roleArn": "arn:aws:iam::999999999999:role/OneUptimeCost"}}'::jsonb)"#
        ),
        format!(
            r#"INSERT INTO "CloudAccount" (_id, version, "projectId", name, "accountId", provider, "providerAccountName", "cloudConnectionId", "costSummary") VALUES
               ('{PROD}', 1, '{p}', 'Prod', '111111111111', 'aws', 'prod-workloads', '{CONNECTION}', '{summary}'::jsonb),
               ('{PAYER}', 1, '{p}', 'Payer', '999999999999', 'aws', 'payer-root', '{CONNECTION}', '{summary}'::jsonb)"#
        ),
        format!(
            r#"INSERT INTO "CloudAccountLabel" ("cloudAccountId", "labelId") VALUES
               ('{PROD}', '{LABEL_PROD}'), ('{PAYER}', '{LABEL_PAYER}')"#
        ),
        format!(
            r#"INSERT INTO "CloudCostSetting" (_id, version, "projectId", "costBasis") VALUES
               ('{}', 1, '{p}', 'billed')"#,
            Uuid::new_v4()
        ),
        format!(
            r#"INSERT INTO "CloudResource" (_id, version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "cloudPlatform", "cloudProvider", "cloudAccountId", "cloudRegion") VALUES
               ('{ENVIRONMENT}', 1, '{p}', 'Checkout cluster', 'checkout-cluster', 'arn:aws:ecs:us-east-1:111111111111:cluster/checkout',
                'environment', 'aws_ecs', 'aws', '111111111111', 'us-east-1')"#
        ),
    ];
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    for statement in &statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    let rows = [
        // Prod's November: a VM with a saving that nets it down, and its cluster.
        cost_row(
            p,
            PROD,
            "111111111111",
            "2026-11-02",
            "Amazon Elastic Compute Cloud",
            "us-east-1",
            "i-0abc",
            (10.0, 8.0, 7.5),
            json!({"team": "core", "Name": "web-1"}),
        ),
        cost_row(
            p,
            PROD,
            "111111111111",
            "2026-11-03",
            "Amazon Elastic Container Service",
            "us-east-1",
            "",
            (6.0, 6.0, 6.0),
            json!({"team": "payments"}),
        ),
        // The payer's own November.
        cost_row(
            p,
            PAYER,
            "999999999999",
            "2026-11-02",
            "Amazon Simple Storage Service",
            "eu-west-1",
            "bucket-logs",
            (5.0, 5.0, 5.0),
            json!({}),
        ),
        // October, for the period before.
        cost_row(
            p,
            PROD,
            "111111111111",
            "2026-10-15",
            "Amazon Elastic Compute Cloud",
            "us-east-1",
            "i-0abc",
            (4.0, 4.0, 4.0),
            json!({"team": "core"}),
        ),
        // Another project's cost, which nobody here reads.
        cost_row(
            OTHER_PROJECT,
            PROD,
            "111111111111",
            "2026-11-02",
            "Amazon Elastic Compute Cloud",
            "us-east-1",
            "i-other",
            (99.0, 99.0, 99.0),
            json!({}),
        ),
    ];
    let ndjson = rows
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("CloudCostV1", ndjson.as_bytes())
        .await?;
    Ok(Some((pg_db, pool, ch_db, ch_client)))
}

fn router_for(
    ch_client: ClickHouseClient,
    resolver: Arc<InMemoryAuthResolver>,
    pool: PgPool,
) -> Router {
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(pool.clone())),
    ));
    analytics_router(Arc::new(
        AnalyticsApiState::new(ch_client, callers).with_pg_pool(pool),
    ))
}

/// A CSV file's rows, each by its header's names (the file quotes every cell).
fn read_csv(text: &str) -> Vec<HashMap<String, String>> {
    let parse_line = |line: &str| -> Vec<String> {
        let mut cells = Vec::new();
        let mut cell = String::new();
        let mut in_quotes = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if in_quotes && chars.peek() == Some(&'"') => {
                    cell.push('"');
                    chars.next();
                }
                '"' => in_quotes = !in_quotes,
                ',' if !in_quotes => cells.push(std::mem::take(&mut cell)),
                other => cell.push(other),
            }
        }
        cells.push(cell);
        cells
    };
    let mut lines = text.lines();
    let header = lines.next().map(parse_line).unwrap_or_default();
    lines
        .map(|line| header.iter().cloned().zip(parse_line(line)).collect())
        .collect()
}

fn find<'a>(
    rows: &'a [HashMap<String, String>],
    pairs: &[(&str, &str)],
) -> Result<&'a HashMap<String, String>, Box<dyn std::error::Error>> {
    rows.iter()
        .find(|row| {
            pairs
                .iter()
                .all(|(column, value)| row.get(*column).map(String::as_str) == Some(*value))
        })
        .ok_or_else(|| format!("no row with {pairs:?} in {rows:#?}").into())
}

#[tokio::test]
async fn live_focus_export_writes_the_rows_the_caller_may_read() -> TestResult {
    let Some((_pg_db, pool, _ch_db, ch_client)) = seed().await? else {
        return Ok(());
    };
    let resolver = resolver();
    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let owner = bearer(&resolver, vec![grant("ProjectOwner", &[])])?;
    let owner_headers = [
        ("authorization", owner.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // November, as the Dashboard asks for it.
    let (status, headers, csv) = send_json_with_headers(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &owner_headers,
        Some(
            json!({"startDate": "2026-11-01T00:00:00.000Z", "endDate": "2026-11-30T00:00:00.000Z"}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    for (name, value) in [
        ("content-type", "text/csv; charset=utf-8"),
        (
            "content-disposition",
            "attachment; filename=\"cloud-costs-focus-1.2-2026-11-01-to-2026-11-30.csv\"; filename*=UTF-8''cloud-costs-focus-1.2-2026-11-01-to-2026-11-30.csv",
        ),
        ("x-focus-version", "1.2"),
        ("cache-control", "no-store, no-cache, must-revalidate"),
    ] {
        assert_eq!(headers.get(name).and_then(|v| v.to_str().ok()), Some(value), "{name}");
    }
    assert!(
        csv.starts_with("BilledCost,BillingAccountId,BillingAccountName,BillingCurrency,"),
        "{csv}"
    );
    let rows = read_csv(&csv);
    // Prod's VM (with its credit row), its cluster, and the payer's bucket:
    // October's and the other project's costs are not November's or ours.
    assert_eq!(rows.len(), 4, "{csv}");

    let vm = find(
        &rows,
        &[("ResourceId", "i-0abc"), ("ChargeCategory", "Usage")],
    )?;
    for (column, value) in [
        ("BilledCost", "10"),
        ("EffectiveCost", "8"),
        ("BillingAccountId", "999999999999"),
        ("BillingAccountName", "payer-root"),
        ("SubAccountId", "111111111111"),
        ("SubAccountName", "prod-workloads"),
        ("BillingCurrency", "USD"),
        ("ChargePeriodStart", "2026-11-02T00:00:00Z"),
        ("ChargePeriodEnd", "2026-11-03T00:00:00Z"),
        ("BillingPeriodStart", "2026-11-01T00:00:00Z"),
        ("ProviderName", "AWS"),
        ("ServiceName", "Amazon Elastic Compute Cloud"),
        ("ServiceCategory", "Compute"),
        ("RegionId", "us-east-1"),
        ("ResourceName", "web-1"),
        ("Tags", "{\"Name\":\"web-1\",\"team\":\"core\"}"),
    ] {
        assert_eq!(
            vm.get(column).map(String::as_str),
            Some(value),
            "{column} in {vm:?}"
        );
    }
    let credit = find(
        &rows,
        &[("ResourceId", "i-0abc"), ("ChargeCategory", "Credit")],
    )?;
    assert_eq!(
        credit.get("EffectiveCost").map(String::as_str),
        Some("-0.5")
    );
    assert_eq!(credit.get("BilledCost").map(String::as_str), Some("-0.5"));
    let bucket = find(&rows, &[("ResourceId", "bucket-logs")])?;
    assert_eq!(
        bucket.get("SubAccountName").map(String::as_str),
        Some("payer-root")
    );
    assert_eq!(
        bucket.get("BillingAccountId").map(String::as_str),
        Some("999999999999")
    );
    assert!(!csv.contains("i-other"), "{csv}");

    // The accounts asked for alone, as the CLI names them.
    let (status, csv) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &owner_headers,
        Some(json!({"period": "last-month", "startDate": null, "endDate": null, "accountIds": [PAYER]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    let rows = read_csv(&csv);
    assert!(
        rows.iter()
            .all(|row| row.get("SubAccountId").map(String::as_str) == Some("999999999999")),
        "{csv}"
    );

    // A grant limited to labels reaches no account's costs: an account is
    // not one of the kinds a label grant resolves (OwnerTableRegistry), as
    // in Node. The file is its header alone.
    let prod_reader = bearer(&resolver, vec![grant("CloudViewer", &[LABEL_PROD])])?;
    let (status, csv) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &[
            ("authorization", prod_reader.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"startDate": "2026-11-01", "endDate": "2026-11-30"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    assert!(read_csv(&csv).is_empty(), "{csv}");
    assert!(csv.starts_with("BilledCost,BillingAccountId,"), "{csv}");

    // A reader who may not read the payer account (a block on its label)
    // names the billing account by the connection it is read through.
    let blocked_payer = bearer(
        &resolver,
        vec![
            grant("CloudViewer", &[]),
            UserPermission::block("CloudViewer").with_labels([LABEL_PAYER]),
        ],
    )?;
    let (status, csv) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &[
            ("authorization", blocked_payer.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"startDate": "2026-11-01", "endDate": "2026-11-30"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    let rows = read_csv(&csv);
    let vm = find(
        &rows,
        &[("ResourceId", "i-0abc"), ("ChargeCategory", "Usage")],
    )?;
    assert_eq!(
        vm.get("BillingAccountId").map(String::as_str),
        Some("999999999999")
    );
    assert_eq!(
        vm.get("BillingAccountName").map(String::as_str),
        Some("AWS organization")
    );
    assert_eq!(
        vm.get("SubAccountName").map(String::as_str),
        Some("prod-workloads")
    );

    // Who may not read costs is told so; a window longer than a quarter is refused.
    let incident_reader = bearer(&resolver, vec![grant("ReadIncident", &[])])?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &[
            ("authorization", incident_reader.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({})),
    )
    .await?;
    assert_eq!(status.as_u16(), 422, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body)?["error"],
        "You need a role that may read cloud costs, such as Cloud Viewer or Read Cloud Resource."
    );
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &owner_headers,
        Some(json!({"startDate": "2026-01-01", "endDate": "2026-11-30"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    Ok(())
}

#[tokio::test]
async fn live_breakdown_sums_the_costs_the_caller_may_read() -> TestResult {
    let Some((_pg_db, pool, _ch_db, ch_client)) = seed().await? else {
        return Ok(());
    };
    let resolver = resolver();
    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let owner = bearer(&resolver, vec![grant("ProjectOwner", &[])])?;
    let owner_headers = [
        ("authorization", owner.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    // By account, in the project's basis (billed) and its accounts'
    // currency, with October beside November.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &owner_headers,
        Some(json!({"by": "account", "startDate": "2026-11-01", "endDate": "2026-11-30"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    assert_eq!(answer["by"], "cloudAccountId");
    assert_eq!(answer["basis"], "billed");
    assert_eq!(answer["currency"], "USD");
    assert_eq!(answer["start"], "2026-11-01");
    assert_eq!(answer["lastDay"], "2026-11-30");
    assert_eq!(answer["previousStart"], "2026-10-01");
    assert_eq!(answer["previousLastDay"], "2026-10-31");
    assert_eq!(answer["total"], json!(21.0));
    assert_eq!(answer["previousTotal"], json!(4.0));
    assert_eq!(
        answer["shares"],
        json!([
            {"key": PROD, "name": "Prod", "amount": 16.0, "previousAmount": 4.0},
            {"key": PAYER, "name": "Payer", "amount": 5.0, "previousAmount": 0.0}
        ])
    );

    // By tag, net of savings, without the period before.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &owner_headers,
        Some(
            json!({"by": "tag", "tagKey": "team", "basis": "net", "startDate": "2026-11-01",
            "endDate": "2026-11-30", "compareWithPrevious": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    assert_eq!(
        answer["shares"],
        json!([
            {"key": "core", "name": "core", "amount": 7.5},
            {"key": "payments", "name": "payments", "amount": 6.0}
        ])
    );
    assert_eq!(
        answer["rest"],
        json!([{"kind": "without-tag", "name": "Without the tag", "amount": 5.0}])
    );
    assert_eq!(answer["total"], json!(18.5));

    // By App Platforms environment: the cluster's service in its account and Region.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &owner_headers,
        Some(
            json!({"by": "environment", "startDate": "2026-11-01", "endDate": "2026-11-30",
            "compareWithPrevious": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    assert_eq!(
        answer["shares"],
        json!([{"key": ENVIRONMENT, "name": "Checkout cluster", "amount": 6.0}])
    );
    assert_eq!(
        answer["rest"],
        json!([{"kind": "not-in-environment", "name": "Not in an App Platforms environment", "amount": 15.0}])
    );

    // The CLI's --csv: by service, the accounts it names, no comparison.
    let (status, headers, csv) = send_json_with_headers(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &[
            ("authorization", owner.as_str()),
            ("tenantid", TEST_TENANT_ID),
            ("accept", "text/csv"),
        ],
        Some(
            json!({"by": "service", "tagKey": null, "viewId": null, "period": "this-month",
            "startDate": "2026-11-01", "endDate": "2026-11-30", "accountIds": [PROD],
            "currency": null, "basis": "amortized", "compare": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/csv; charset=utf-8")
    );
    assert_eq!(
        csv,
        concat!(
            "\"service\",\"key\",\"period_start\",\"period_end\",\"currency\",\"cost_basis\",\"amount\"\n",
            "\"Amazon Elastic Compute Cloud\",\"Amazon Elastic Compute Cloud\",\"2026-11-01\",\"2026-11-30\",\"USD\",\"amortized\",\"8\"\n",
            "\"Amazon Elastic Container Service\",\"Amazon Elastic Container Service\",\"2026-11-01\",\"2026-11-30\",\"USD\",\"amortized\",\"6\"\n",
        )
    );

    // A grant limited to labels reaches no account's costs (as in Node):
    // it sums to 0, written as 0 rather than -0.
    let prod_reader = bearer(&resolver, vec![grant("CloudViewer", &[LABEL_PROD])])?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &[
            ("authorization", prod_reader.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(
            json!({"by": "service", "startDate": "2026-11-01", "endDate": "2026-11-30",
            "compareWithPrevious": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    assert_eq!(answer["total"], json!(0.0), "{body}");
    assert!(
        answer["total"].as_f64().is_some_and(f64::is_sign_positive),
        "{body}"
    );
    assert_eq!(answer["shares"], json!([]), "{body}");

    // A breakdown by cost group reads an allocation this server does not port yet: refused.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &owner_headers,
        Some(json!({"by": "group", "cloudCostViewId": Uuid::new_v4().to_string()})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    Ok(())
}
