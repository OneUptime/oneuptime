//! `POST /cloud-cost/export` and `POST /cloud-cost/breakdown` on a real
//! ClickHouse and Postgres (#14468 finding 5): the FOCUS 1.2 file holds the
//! rows the caller may read, each named by its account and the billing
//! account its connection reads through, over a window of at most 93
//! days, and one row for a cost however often it was corrected (#18766);
//! the breakdown sums the same rows as the Costs page does, in the
//! project's basis and its accounts' currency, with the period before.
//! `POST /cloud-cost/aggregate` sums them by a tag for the Spend card
//! (#18111).
use crate::common::{send_json, send_json_with_headers, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use axum::Router;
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
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OTHER_PROJECT: &str = "33333333-3333-4000-8000-000000000001";
const CONNECTION: &str = "c0000000-0000-4000-8000-000000000001";
const PROD: &str = "a0000000-0000-4000-8000-000000000001";
const PAYER: &str = "a0000000-0000-4000-8000-000000000002";
const LABEL_PROD: &str = "1abe1000-0000-4000-8000-000000000001";
const LABEL_PAYER: &str = "1abe1000-0000-4000-8000-000000000002";
const LABEL_EMPTY: &str = "1abe1000-0000-4000-8000-000000000003";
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

    // #14600: A grant limited to labels reads the costs of the accounts
    // carrying those labels, and none of the other accounts. Because this
    // reader cannot read the payer account, BillingAccountName falls back
    // to the connection name.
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
    let rows = read_csv(&csv);
    assert_eq!(rows.len(), 3, "{csv}");
    assert!(
        rows.iter()
            .all(|row| row.get("SubAccountId").map(String::as_str) == Some("111111111111")),
        "{csv}"
    );
    assert!(!csv.contains("bucket-logs"), "{csv}");
    let vm = find(
        &rows,
        &[("ResourceId", "i-0abc"), ("ChargeCategory", "Usage")],
    )?;
    assert_eq!(
        vm.get("SubAccountName").map(String::as_str),
        Some("prod-workloads")
    );
    assert_eq!(
        vm.get("BillingAccountName").map(String::as_str),
        Some("AWS organization")
    );

    // A label carried by no account still yields an empty FOCUS file (header alone).
    let empty_label_reader = bearer(&resolver, vec![grant("CloudViewer", &[LABEL_EMPTY])])?;
    let (status, csv) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &[
            ("authorization", empty_label_reader.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({"startDate": "2026-11-01", "endDate": "2026-11-30"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    assert!(read_csv(&csv).is_empty(), "{csv}");
    assert!(csv.starts_with("BilledCost,BillingAccountId,"), "{csv}");

    // A reader who may not read the payer account (a block on its label)
    // sees only the unblocked account's costs and names the billing account
    // by the connection it is read through.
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
    assert_eq!(rows.len(), 3, "{csv}");
    assert!(!csv.contains("bucket-logs"), "{csv}");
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

/// The figures a file's rows have in `column`, added up.
fn sum_of_column(rows: &[HashMap<String, String>], column: &str) -> f64 {
    rows.iter()
        .filter_map(|row| row.get(column)?.parse::<f64>().ok())
        .sum()
}

/// #18766: a day is read again and again, and the table keeps what each read
/// changed. The file has one row for each cost, with the sums of its figures,
/// one Credit row beside it, and none for what was taken back; it adds up to
/// what Costs shows for the same days.
#[tokio::test]
async fn live_focus_export_has_one_row_for_a_cost_that_was_corrected() -> TestResult {
    let Some((_pg_db, pool, _ch_db, ch_client)) = seed().await? else {
        return Ok(());
    };
    let reads = [
        // Corrected once, and then credited in two parts.
        ("2026-11-20", "i-0re", (40.12, 40.12, 40.12), "core"),
        ("2026-11-20", "i-0re", (-2.22, -2.22, -2.22), "core"),
        ("2026-11-20", "i-0re", (0.0, 0.0, -1.25), "core"),
        ("2026-11-20", "i-0re", (0.0, 0.0, -0.25), "core"),
        // Tagged anew: taken back under its former tags.
        ("2026-11-21", "vol-1", (3.0, 3.0, 3.0), "web"),
        ("2026-11-21", "vol-1", (-3.0, -3.0, -3.0), "web"),
        ("2026-11-21", "vol-1", (3.1, 3.1, 3.1), "core"),
        // Corrected to nothing, but for the rounding.
        ("2026-11-22", "eip-1", (0.1, 0.1, 0.1), "core"),
        ("2026-11-22", "eip-1", (0.2, 0.2, 0.2), "core"),
        ("2026-11-22", "eip-1", (-0.3, -0.3, -0.3), "core"),
    ];
    let ndjson = reads
        .iter()
        .map(|(day, resource, figures, team)| {
            cost_row(
                TEST_TENANT_ID,
                PROD,
                "111111111111",
                day,
                "Amazon Elastic Compute Cloud",
                "us-east-1",
                resource,
                *figures,
                json!({"team": team}),
            )
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    ch_client
        .insert_json_each_row_bytes("CloudCostV1", ndjson.as_bytes())
        .await?;
    let resolver = resolver();
    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let owner = bearer(&resolver, vec![grant("ProjectOwner", &[])])?;
    let headers = [
        ("authorization", owner.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];

    let (status, csv) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &headers,
        Some(json!({"startDate": "2026-11-20", "endDate": "2026-11-22"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    let rows = read_csv(&csv);
    assert_eq!(rows.len(), 3, "{csv}");
    for (resource, category, billed, effective) in [
        ("i-0re", "Usage", "37.9", "37.9"),
        ("i-0re", "Credit", "-1.5", "-1.5"),
        ("vol-1", "Usage", "3.1", "3.1"),
    ] {
        find(
            &rows,
            &[
                ("ResourceId", resource),
                ("ChargeCategory", category),
                ("BilledCost", billed),
                ("EffectiveCost", effective),
                ("SubAccountName", "prod-workloads"),
                ("ProviderName", "AWS"),
                ("Tags", "{\"team\":\"core\"}"),
            ],
        )?;
    }

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &headers,
        Some(
            json!({"by": "service", "basis": "net", "startDate": "2026-11-20",
            "endDate": "2026-11-22", "compareWithPrevious": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = serde_json::from_str::<Value>(&body)?["total"]
        .as_f64()
        .ok_or("the breakdown has a total")?;
    let effective = sum_of_column(&rows, "EffectiveCost");
    assert!((effective - shown).abs() < 1e-4, "{effective} and {shown}");
    // What the stored rows' own usage and credits come to.
    let billed = sum_of_column(&rows, "BilledCost");
    assert!((billed - 39.5).abs() < 1e-6, "{billed}");

    // The whole month, day after day.
    let (status, csv) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &headers,
        Some(json!({"startDate": "2026-11-01", "endDate": "2026-11-30"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    let days: Vec<String> = read_csv(&csv)
        .iter()
        .filter_map(|row| row.get("ChargePeriodStart"))
        .map(|day| day.chars().take(10).collect())
        .collect();
    assert_eq!(
        days,
        [
            "2026-11-02",
            "2026-11-02",
            "2026-11-02",
            "2026-11-03",
            "2026-11-20",
            "2026-11-20",
            "2026-11-21",
        ],
        "{csv}"
    );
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

    // #14600: A grant limited to labels reads the costs of the accounts carrying those labels
    // on both the breakdown and the Costs page (`POST /cloud-cost/get-list`), excluding accounts
    // without the label.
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
    assert_eq!(answer["total"], json!(16.0), "{body}");
    assert_eq!(
        answer["shares"],
        json!([
            {"key": "Amazon Elastic Compute Cloud", "name": "Amazon Elastic Compute Cloud", "amount": 10.0},
            {"key": "Amazon Elastic Container Service", "name": "Amazon Elastic Container Service", "amount": 6.0}
        ]),
        "{body}"
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/get-list",
        &[
            ("authorization", prod_reader.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(json!({
            "query": {},
            "select": { "cloudAccountId": true, "resourceId": true, "cost": true },
            "limit": 50,
            "skip": 0
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body)?;
    let items = list["data"].as_array().ok_or("get-list data array")?;
    assert_eq!(items.len(), 3, "{body}");
    assert!(
        items
            .iter()
            .all(|row| row["cloudAccountId"]["value"].as_str() == Some(PROD)),
        "expected only PROD rows, got {body}"
    );
    assert!(!body.contains("bucket-logs"), "{body}");

    // A grant limited to a label carried by no account sums to 0, written as 0 rather than -0.
    let empty_label_reader = bearer(&resolver, vec![grant("CloudViewer", &[LABEL_EMPTY])])?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &[
            ("authorization", empty_label_reader.as_str()),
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
    Ok(())
}

/// What the server answers when the Spend card asks for November's costs by their `team`
/// (`readCloudCostTagRows`), with `asked` over its question.
async fn november_by_team(
    router: &Router,
    token: &str,
    asked: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut aggregate_by = json!({
        "query": {
            "projectId": { "_type": "ObjectID", "value": TEST_TENANT_ID },
            "day": {
                "_type": "InBetween",
                "startValue": "2026-11-01T00:00:00.000Z",
                "endValue": "2026-11-30T00:00:00.000Z"
            }
        },
        "aggregationType": "Sum",
        "aggregateColumnName": "costInUsd",
        "aggregationTimestampColumnName": "day",
        "aggregationInterval": "Total",
        "timezone": "UTC",
        "startTimestamp": { "_type": "DateTime", "value": "2026-11-01T00:00:00.000Z" },
        "endTimestamp": { "_type": "DateTime", "value": "2026-11-30T00:00:00.000Z" },
        "limit": 10_000,
        "skip": 0,
        "sort": { "day": "ASC" },
        "groupByAttributeKeys": ["team"]
    });
    if let (Some(question), Value::Object(asked)) = (aggregate_by.as_object_mut(), asked) {
        question.extend(asked);
    }
    let (status, answer) = send_json(
        router,
        Method::POST,
        "/cloud-cost/aggregate",
        &[("authorization", token), ("tenantid", TEST_TENANT_ID)],
        Some(json!({ "aggregateBy": aggregate_by })),
    )
    .await?;
    Ok((status, serde_json::from_str(&answer)?))
}

/// Each row's team, "" for the costs without one, and what they came to, in the answer's order.
fn teams_of(answer: &Value) -> Vec<(&str, f64)> {
    let rows = answer["data"].as_array().into_iter().flatten();
    rows.map(|row| {
        (
            row["attributes"]["team"].as_str().unwrap_or("no team"),
            row["value"].as_f64().unwrap_or(f64::NAN),
        )
    })
    .collect()
}

#[tokio::test]
async fn live_the_spend_card_breaks_the_costs_down_by_a_tag() -> TestResult {
    let Some((_pg_db, pool, _ch_db, ch_client)) = seed().await? else {
        return Ok(());
    };
    let resolver = resolver();
    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let owner = bearer(&resolver, vec![grant("ProjectOwner", &[])])?;

    let (status, card) = november_by_team(&router, &owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(
        teams_of(&card).into_iter().collect::<BTreeMap<_, _>>(),
        BTreeMap::from([("", 5.0), ("core", 10.0), ("payments", 6.0)]),
        "{card}"
    );

    // The figures of `POST /cloud-cost/breakdown` for the same days, on every basis; without a
    // sort, the costliest first.
    for (basis, column, core) in [
        ("billed", "costInUsd", 10.0),
        ("amortized", "amortizedCostInUsd", 8.0),
        ("net", "netCostInUsd", 7.5),
    ] {
        let asked = json!({ "aggregateColumnName": column, "sort": null });
        let (status, card) = november_by_team(&router, &owner, asked).await?;
        assert_eq!(status, StatusCode::OK, "{card}");
        assert_eq!(
            teams_of(&card),
            [("core", core), ("payments", 6.0), ("", 5.0)],
            "{card}"
        );
        let (status, body) = send_json(
            &router,
            Method::POST,
            "/cloud-cost/breakdown",
            &[
                ("authorization", owner.as_str()),
                ("tenantid", TEST_TENANT_ID),
            ],
            Some(
                json!({"by": "tag", "tagKey": "team", "basis": basis, "startDate": "2026-11-01",
                "endDate": "2026-11-30", "compareWithPrevious": false}),
            ),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let breakdown: Value = serde_json::from_str(&body)?;
        let shares = breakdown["shares"].as_array().into_iter().flatten();
        let mut answered: Vec<(&str, f64)> = shares
            .map(|share| {
                (
                    share["key"].as_str().unwrap_or("no key"),
                    share["amount"].as_f64().unwrap_or(f64::NAN),
                )
            })
            .collect();
        answered.push((
            "",
            breakdown["rest"][0]["amount"].as_f64().unwrap_or(f64::NAN),
        ));
        assert_eq!(answered, teams_of(&card), "{body}");
    }

    // With the account and the Region beside it, as the environments and apps ask.
    let places = json!({ "groupBy": { "accountId": true, "region": true }, "sort": null });
    let (status, by_place) = november_by_team(&router, &owner, places).await?;
    assert_eq!(status, StatusCode::OK, "{by_place}");
    assert_eq!(
        teams_of(&by_place),
        [("core", 10.0), ("payments", 6.0), ("", 5.0)],
        "{by_place}"
    );
    for (row, account, region) in [
        (0, "111111111111", "us-east-1"),
        (1, "111111111111", "us-east-1"),
        (2, "999999999999", "eu-west-1"),
    ] {
        assert_eq!(by_place["data"][row]["accountId"], account, "{by_place}");
        assert_eq!(by_place["data"][row]["region"], region, "{by_place}");
    }

    // Day by day, sorted and cut off as asked.
    let newest = json!({ "aggregationInterval": "Day", "sort": { "day": "DESC" }, "limit": 1 });
    let (status, by_day) = november_by_team(&router, &owner, newest).await?;
    assert_eq!(status, StatusCode::OK, "{by_day}");
    assert_eq!(teams_of(&by_day), [("payments", 6.0)], "{by_day}");
    assert_eq!(by_day["data"][0]["timestamp"], "2026-11-03T00:00:00.000Z");

    // A key is only ever read as a key: no cost has this tag.
    let key = "team'] OR tags['team";
    let asked = json!({ "groupByAttributeKeys": [key] });
    let (status, none) = november_by_team(&router, &owner, asked).await?;
    assert_eq!(status, StatusCode::OK, "{none}");
    assert_eq!(none["data"][0]["attributes"], json!({ key: "" }), "{none}");
    assert_eq!(none["data"][0]["value"].as_f64(), Some(21.0), "{none}");

    for (keys, refusal) in [
        (
            json!(["team", "Name"]),
            "Cloud costs are broken down by one tag at a time.",
        ),
        (
            json!(["k".repeat(129)]),
            "A tag's key is at most 128 characters.",
        ),
    ] {
        let asked = json!({ "groupByAttributeKeys": keys });
        let (status, refused) = november_by_team(&router, &owner, asked).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(refused["error"], refusal);
    }
    Ok(())
}

#[tokio::test]
async fn live_a_reader_of_some_accounts_sums_only_their_costs_by_a_tag() -> TestResult {
    let Some((_pg_db, pool, _ch_db, ch_client)) = seed().await? else {
        return Ok(());
    };
    let resolver = resolver();
    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let sums: [(&str, &[(&str, f64)]); 3] = [
        (LABEL_PROD, &[("core", 10.0), ("payments", 6.0)]),
        (LABEL_PAYER, &[("", 5.0)]),
        (LABEL_EMPTY, &[]),
    ];
    for (label, sums) in sums {
        let reader = bearer(&resolver, vec![grant("CloudViewer", &[label])])?;
        let (status, card) = november_by_team(&router, &reader, json!({ "sort": null })).await?;
        assert_eq!(status, StatusCode::OK, "{card}");
        assert_eq!(teams_of(&card), sums, "{card}");
    }
    Ok(())
}

const DEV: &str = "a0000000-0000-4000-8000-000000000003";
const CORE_TEAM: &str = "7ea30000-0000-4000-8000-000000000001";
const DATA_TEAM: &str = "7ea30000-0000-4000-8000-000000000002";
const VIEW: &str = "51e30000-0000-4000-8000-000000000001";
const PAYMENTS: &str = "96000000-0000-4000-8000-000000000001";
const CORE: &str = "96000000-0000-4000-8000-000000000002";
const SUPPORT: &str = "96000000-0000-4000-8000-000000000003";
const NEVER: &str = "96000000-0000-4000-8000-000000000004";
const CLUSTER: &str = "c1050000-0000-4000-8000-000000000001";
const CLUSTER_VIEW: &str = "51e30000-0000-4000-8000-000000000002";
const CHECKOUT: &str = "96000000-0000-4000-8000-000000000005";
const NODES: &str = "96000000-0000-4000-8000-000000000006";

/// A project's cost views: "By team", whose groups take a tag, an owner team and a service
/// shared in proportion, with a group an earlier one leaves nothing; and "By cluster", whose
/// nodes are split by what each namespace cost.
async fn seed_views(pool: &PgPool, client: &ClickHouseClient) -> TestResult {
    let p = TEST_TENANT_ID;
    let summary = json!({"state": "reading", "currency": "USD"}).to_string();
    let payments_rule = json!([{"conditions": [
        {"field": "tag", "operator": "is", "key": "team", "values": ["Payments"]}
    ]}]);
    let core_rule = json!([{"conditions": [
        {"field": "ownerTeam", "operator": "is", "values": [CORE_TEAM]}
    ]}]);
    let support_rule = json!([{"conditions": [
        {"field": "service", "operator": "contains", "values": ["support"]}
    ]}]);
    let never_rule = json!([{"conditions": [
        {"field": "tag", "operator": "is", "key": "team", "values": ["payments"]},
        {"field": "region", "operator": "is", "values": ["us-east-1"]}
    ]}]);
    let checkout_rule = json!([{"conditions": [
        {"field": "tag", "operator": "is", "key": "app", "values": ["checkout"]}
    ]}]);
    let nodes_rule = json!([{"conditions": [
        {"field": "service", "operator": "is", "values": ["Amazon Elastic Compute Cloud"]}
    ]}]);
    let statements = [
        format!(
            r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES
               ('{CORE_TEAM}', 1, '{p}', 'Core', 'core'), ('{DATA_TEAM}', 1, '{p}', 'Data', 'data')"#
        ),
        format!(
            r#"INSERT INTO "CloudAccount" (_id, version, "projectId", name, "accountId", provider, "costSummary") VALUES
               ('{PROD}', 1, '{p}', 'Prod', '111111111111', 'aws', '{summary}'::jsonb),
               ('{DEV}', 1, '{p}', 'Dev', '222222222222', 'aws', '{summary}'::jsonb)"#
        ),
        format!(
            r#"INSERT INTO "CloudCostSetting" (_id, version, "projectId", "costBasis") VALUES
               ('{}', 1, '{p}', 'billed')"#,
            Uuid::new_v4()
        ),
        // A resource two teams own: each has half of what it costs.
        format!(
            r#"INSERT INTO "CloudResource" (_id, version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "cloudProvider", "cloudAccountId", "providerResourceId") VALUES
               ('{ENVIRONMENT}', 1, '{p}', 'shared-db', 'shared-db', 'i-shared', 'resource', 'aws', '111111111111', 'i-shared')"#
        ),
        format!(
            r#"INSERT INTO "CloudResourceOwnerTeam" (_id, version, "projectId", "cloudResourceId", "teamId") VALUES
               ('{}', 1, '{p}', '{ENVIRONMENT}', '{CORE_TEAM}'),
               ('{}', 1, '{p}', '{ENVIRONMENT}', '{DATA_TEAM}')"#,
            Uuid::new_v4(),
            Uuid::new_v4()
        ),
        format!(
            r#"INSERT INTO "KubernetesCluster" (_id, version, "projectId", name, slug, "clusterIdentifier") VALUES
               ('{CLUSTER}', 1, '{p}', 'prod', 'prod', 'prod')"#
        ),
        format!(
            r#"INSERT INTO "CloudCostView" (_id, version, "projectId", name, "grouping") VALUES
               ('{VIEW}', 1, '{p}', 'By team', 'Rules'),
               ('{CLUSTER_VIEW}', 1, '{p}', 'By cluster', 'Rules')"#
        ),
        format!(
            r#"INSERT INTO "CloudCostGroup" (_id, version, "projectId", "cloudCostViewId", name, "order", rules, "isShared", "sharedSplit", "teamId", "kubernetesClusterId") VALUES
               ('{PAYMENTS}', 1, '{p}', '{VIEW}', 'Payments', 1, '{payments_rule}'::jsonb, false, 'Proportional', NULL, NULL),
               ('{CORE}', 1, '{p}', '{VIEW}', 'Core', 2, '{core_rule}'::jsonb, false, 'Proportional', '{CORE_TEAM}', NULL),
               ('{SUPPORT}', 1, '{p}', '{VIEW}', 'Support', 3, '{support_rule}'::jsonb, true, 'Proportional', NULL, NULL),
               ('{NEVER}', 1, '{p}', '{VIEW}', 'Payments in Virginia', 4, '{never_rule}'::jsonb, false, 'Proportional', NULL, NULL),
               ('{CHECKOUT}', 1, '{p}', '{CLUSTER_VIEW}', 'Checkout', 1, '{checkout_rule}'::jsonb, false, 'Proportional', NULL, NULL),
               ('{NODES}', 1, '{p}', '{CLUSTER_VIEW}', 'Nodes', 2, '{nodes_rule}'::jsonb, true, 'Kubernetes', NULL, '{CLUSTER}')"#
        ),
        // 300 a month on a group from November on, and a one-off credit on an account no group
        // takes.
        format!(
            r#"INSERT INTO "CloudCostLineItem" (_id, version, "projectId", name, kind, amount, currency, recurrence, "startDate", "cloudCostGroupId", "cloudAccountId") VALUES
               ('{}', 1, '{p}', 'Support contract', 'Charge', 300, 'USD', 'Monthly', '2026-11-01T00:00:00Z', '{PAYMENTS}', NULL),
               ('{}', 1, '{p}', 'Enterprise credit', 'Credit', 50, 'USD', 'Once', '2026-11-15T00:00:00Z', NULL, '{DEV}')"#,
            Uuid::new_v4(),
            Uuid::new_v4()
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

    let ec2 = "Amazon Elastic Compute Cloud";
    let cost =
        |account: &str, day: &str, service: &str, resource: &str, billed: f64, tags: Value| {
            let cloud_id = if account == PROD {
                "111111111111"
            } else {
                "222222222222"
            };
            let figures = (billed, billed, billed);
            cost_row(
                p,
                account,
                cloud_id,
                day,
                service,
                "us-east-1",
                resource,
                figures,
                tags,
            )
        };
    let rows = [
        cost(
            PROD,
            "2026-11-02",
            ec2,
            "i-pay",
            60.0,
            json!({"team": "payments"}),
        ),
        cost(
            PROD,
            "2026-11-03",
            ec2,
            "i-shared",
            40.0,
            json!({"Name": "db"}),
        ),
        cost(
            PROD,
            "2026-11-05",
            "AWS Support (Business)",
            "",
            100.0,
            json!({}),
        ),
        cost(
            DEV,
            "2026-11-20",
            "Amazon Simple Storage Service",
            "logs",
            30.0,
            json!({}),
        ),
        cost(
            PROD,
            "2026-10-10",
            ec2,
            "i-pay",
            50.0,
            json!({"team": "payments"}),
        ),
        cost(
            PROD,
            "2026-10-12",
            "AWS Support (Business)",
            "",
            10.0,
            json!({}),
        ),
        cost_row(
            OTHER_PROJECT,
            PROD,
            "111111111111",
            "2026-11-02",
            ec2,
            "us-east-1",
            "i-other",
            (99.0, 99.0, 99.0),
            json!({"team": "payments"}),
        ),
    ];
    let ndjson: String = rows.iter().map(|row| format!("{row}\n")).collect();
    client
        .insert_json_each_row_bytes("CloudCostV1", ndjson.as_bytes())
        .await?;

    // What the cluster's namespaces cost in November: half of it one app's, a quarter nobody's,
    // a quarter idle.
    let share = |namespace: &str, app: &str, amount: f64| {
        json!({
            "projectId": p, "kubernetesClusterId": CLUSTER, "clusterName": "prod",
            "windowStart": "2026-11-04 00:00:00", "windowEnd": "2026-11-05 00:00:00",
            "namespace": namespace, "podName": format!("{namespace}-1"),
            "labels": {"app": app, "pod-template-hash": "5d9f"}, "totalCost": amount,
            "currency": "USD", "_id": Uuid::new_v4().to_string(),
            "createdAt": "2026-11-05 00:00:00", "retentionDate": "2036-01-01 00:00:00",
        })
    };
    let rows = [
        share("checkout", "Checkout", 2.0),
        share("tools", "wiki", 1.0),
        share("__idle__", "", 1.0),
    ];
    let ndjson: String = rows.iter().map(|row| format!("{row}\n")).collect();
    client
        .insert_json_each_row_bytes("KubernetesCostAllocationV1", ndjson.as_bytes())
        .await?;
    Ok(())
}

/// A group of an allocation's answer, by its ID.
fn group_of<'a>(answer: &'a Value, id: &str) -> Result<&'a Value, Box<dyn std::error::Error>> {
    answer["groups"]
        .as_array()
        .and_then(|groups| groups.iter().find(|group| group["id"] == id))
        .ok_or_else(|| format!("no group {id} in {answer}").into())
}

/// A cost view sorts each cost once: into the first group that matches it, a resource two
/// teams own split between them, a shared group's costs split across the others, line items
/// added and the rest unallocated - so the groups and the unallocated add up to the spend.
/// The breakdown by group and a group's own page answer the same figures, as the caller may
/// read them.
#[tokio::test]
async fn live_a_views_groups_take_each_cost_once_and_share_the_shared_ones() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    seed_views(&pool, &ch_client).await?;
    let resolver = resolver();
    let router = router_for(ch_client, Arc::clone(&resolver), pool);
    let owner = bearer(&resolver, vec![grant("ProjectOwner", &[])])?;
    let owner_headers = [
        ("authorization", owner.as_str()),
        ("tenantid", TEST_TENANT_ID),
    ];
    let november = json!({"startDate": "2026-11-01", "endDate": "2026-11-30"});

    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("/cloud-cost-view/{VIEW}/allocation"),
        &owner_headers,
        Some(november.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    assert_eq!(answer["viewName"], "By team");
    assert_eq!(answer["currency"], "USD");
    assert_eq!(answer["basis"], "billed", "the project's basis");
    assert_eq!(answer["interval"], "day");
    assert_eq!(answer["buckets"].as_array().map(Vec::len), Some(30));
    assert_eq!(answer["previousStart"], "2026-10-01");
    assert_eq!(answer["previousLastDay"], "2026-10-31");
    assert_eq!(
        [
            &answer["cloud"],
            &answer["lineItems"],
            &answer["total"],
            &answer["previousTotal"]
        ],
        [&json!(230.0), &json!(250.0), &json!(480.0), &json!(60.0)]
    );

    // Support's 100 goes to Payments and Core by what each spent in the month: 60 and 20.
    let payments = group_of(&answer, PAYMENTS)?;
    assert_eq!(payments["cloud"], json!(60.0));
    assert_eq!(payments["lineItems"], json!(300.0));
    assert_eq!(payments["sharedIn"], json!(75.0));
    assert_eq!(payments["total"], json!(435.0));
    assert_eq!(payments["previousTotal"], json!(60.0));
    assert_eq!(payments["wouldMatch"], json!(60.0));
    assert_eq!(
        payments["sharedFrom"],
        json!([{"key": SUPPORT, "amount": 75.0}])
    );
    assert_eq!(payments["series"][1], json!(70.0));
    assert_eq!(payments["series"][4], json!(85.0));
    let core = group_of(&answer, CORE)?;
    assert_eq!(core["teamId"], CORE_TEAM);
    assert_eq!(core["cloud"], json!(20.0), "half of what two teams own");
    assert_eq!(core["total"], json!(45.0));
    let support = group_of(&answer, SUPPORT)?;
    assert_eq!(support["split"], "Proportional");
    assert_eq!(support["sharedOut"], json!(100.0));
    assert_eq!(support["total"], json!(0.0));
    assert_eq!(
        support["sharedTo"],
        json!([{"key": PAYMENTS, "amount": 75.0}, {"key": CORE, "amount": 25.0}])
    );
    let never = group_of(&answer, NEVER)?;
    assert_eq!(never["total"], json!(0.0));
    assert_eq!(never["wouldMatch"], json!(60.0));
    assert_eq!(never["coveredByGroupId"], PAYMENTS);

    let unallocated = &answer["unallocated"];
    assert_eq!(unallocated["cloud"], json!(50.0));
    assert_eq!(unallocated["lineItems"], json!(-50.0));
    assert_eq!(unallocated["total"], json!(0.0));
    assert_eq!(
        unallocated["topServices"],
        json!([
            {"key": "Amazon Simple Storage Service", "amount": 30.0},
            {"key": "Amazon Elastic Compute Cloud", "amount": 20.0}
        ])
    );
    assert_eq!(
        unallocated["topAccounts"],
        json!([{"key": DEV, "amount": 30.0}, {"key": PROD, "amount": 20.0}])
    );
    assert_eq!(
        unallocated["topTagValues"],
        json!([{"key": "Name", "value": "db", "amount": 20.0}])
    );
    assert_eq!(
        unallocated["topOwnerTeams"],
        json!([{"key": DATA_TEAM, "amount": 20.0}])
    );

    // Some accounts' costs alone, with those accounts' line items and no group's.
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("/cloud-cost-view/{VIEW}/allocation"),
        &owner_headers,
        Some(
            json!({"startDate": "2026-11-01", "endDate": "2026-11-30", "interval": "month",
            "cloudAccountIds": [DEV], "compareWithPrevious": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    assert_eq!(answer["buckets"], json!(["2026-11-01"]));
    assert_eq!(answer["total"], json!(-20.0));
    assert!(answer.get("previousTotal").is_none(), "{answer}");
    assert_eq!(group_of(&answer, PAYMENTS)?["total"], json!(0.0));

    // A group's own page: its figures and its tops, and no other group's.
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("/cloud-cost-group/{PAYMENTS}/spend"),
        &owner_headers,
        Some(november.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let page: Value = serde_json::from_str(&body)?;
    assert_eq!(page["viewId"], VIEW);
    assert_eq!(page["group"]["total"], json!(435.0));
    assert_eq!(
        page["group"]["topServices"],
        json!([{"key": "Amazon Elastic Compute Cloud", "amount": 60.0}])
    );
    assert_eq!(
        page["group"]["topResources"],
        json!([{"key": "i-pay", "amount": 60.0}])
    );
    assert_eq!(
        page["group"]["topAccounts"],
        json!([{"key": PROD, "amount": 60.0}])
    );
    assert!(!body.contains("\"Core\""), "{body}");

    // The breakdown by the view's groups, as the page and the CLI read it, and as a CSV.
    let by_group = json!({"by": "group", "cloudCostViewId": VIEW, "startDate": "2026-11-01",
        "endDate": "2026-11-30"});
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &owner_headers,
        Some(by_group.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    assert_eq!(answer["viewName"], "By team");
    assert_eq!(
        answer["shares"],
        json!([
            {"key": PAYMENTS, "name": "Payments", "amount": 435.0, "previousAmount": 60.0},
            {"key": CORE, "name": "Core", "amount": 45.0, "previousAmount": 0.0}
        ])
    );
    assert_eq!(answer["total"], json!(480.0));
    let mut as_csv = by_group;
    as_csv["format"] = json!("csv");
    let (status, headers, csv) = send_json_with_headers(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &owner_headers,
        Some(as_csv),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    assert!(
        headers
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|name| name.contains("cloud-costs-by-cost-group-by-team-billed-")),
        "{headers:?}"
    );
    assert!(csv.contains("\"Payments\""), "{csv}");

    // A shared group holding a cluster's nodes, split by what its namespaces cost: the app's
    // half goes to its group, the idle capacity and what no group takes stay with the nodes.
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("/cloud-cost-view/{CLUSTER_VIEW}/allocation"),
        &owner_headers,
        Some(november.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body)?;
    let nodes = group_of(&answer, NODES)?;
    assert_eq!(nodes["cloud"], json!(100.0));
    assert_eq!(nodes["sharedOut"], json!(50.0));
    assert_eq!(nodes["total"], json!(50.0));
    assert_eq!(group_of(&answer, CHECKOUT)?["total"], json!(50.0));

    // Someone who may not read costs reads no view; a view that is not the project's is none.
    let stranger = bearer(&resolver, vec![grant("ReadIncident", &[])])?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("/cloud-cost-view/{VIEW}/allocation"),
        &[
            ("authorization", stranger.as_str()),
            ("tenantid", TEST_TENANT_ID),
        ],
        Some(november.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(!body.contains("By team"), "{body}");
    for path in [
        format!("/cloud-cost-view/{}/allocation", Uuid::new_v4()),
        format!("/cloud-cost-group/{}/spend", Uuid::new_v4()),
    ] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            &path,
            &owner_headers,
            Some(november.clone()),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
    }
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost-view/by-team/allocation",
        &owner_headers,
        Some(november.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Additional allocation read edge branches: invalid 3-letter currency -> 400, non-USD currency,
    // single & multiple cloudAccountIds, monthly interval, compareWithPrevious = false.
    let (st_cur, body_cur) = send_json(
        &router,
        Method::POST,
        &format!("/cloud-cost-view/{VIEW}/allocation"),
        &owner_headers,
        Some(json!({ "startDate": "2026-11-01", "endDate": "2026-11-30", "currency": "US" })),
    )
    .await?;
    assert_eq!(st_cur, StatusCode::BAD_REQUEST, "{body_cur}");

    for payload in [
        json!({
            "startDate": "2026-11-01",
            "endDate": "2026-11-30",
            "currency": "EUR",
            "interval": "month",
            "compareWithPrevious": false,
            "cloudAccountIds": [PROD]
        }),
        json!({
            "startDate": "2026-11-01",
            "endDate": "2026-11-30",
            "cloudAccountIds": [PROD, PAYER]
        }),
    ] {
        let (st_alloc, body_alloc) = send_json(
            &router,
            Method::POST,
            &format!("/cloud-cost-view/{VIEW}/allocation"),
            &owner_headers,
            Some(payload),
        )
        .await?;
        assert_eq!(st_alloc, StatusCode::OK, "{body_alloc}");
    }

    Ok(())
}
