use std::time::Instant;

use super::*;
use crate::production_review::diff::{read_changed_code, PullRequestFileInput};
use crate::production_review::repository_profile::{CodeLocation, ProfiledFunction};

const CHECKOUT: Uuid = Uuid::from_u128(0x1a2b3c4d_aaaa_4222_8333_444455556666);
const WORKER: Uuid = Uuid::from_u128(0x1a2b3c4d_bbbb_4222_8333_444455556666);
const OTHER: Uuid = Uuid::from_u128(0x1a2b3c4d_cccc_4222_8333_444455556666);

const CHARGE_PATCH: &str = "@@ -40,5 +40,8 @@ export function chargeCard(card) {\n   const amount = card.amount;\n-  const id = card.id;\n+  if (!card) {\n+    throw new Error('no card');\n+  }\n+  const id = card.id;\n   return pay(id, amount);\n@@ -90,2 +93,3 @@ export function refundCard(order) {\n   const total = order.total;\n+  audit(order);";

const ROUTES_PATCH: &str =
    "@@ -1,2 +1,2 @@\n-router.get(\"/api/orders/:id\", show);\n+router.get(\"/api/orders/:id\", showOrder);";

fn file(path: &str, patch: &str) -> PullRequestFileInput {
    PullRequestFileInput {
        filename: path.to_string(),
        previous_filename: None,
        status: "modified".to_string(),
        patch: Some(patch.to_string()),
    }
}

fn changed() -> ChangedCode {
    read_changed_code(
        &[
            file("services/checkout/src/billing/charge.ts", CHARGE_PATCH),
            file("services/checkout/src/routes/orders.ts", ROUTES_PATCH),
        ],
        false,
    )
}

fn scoped(id: Uuid, name: &str, path: Option<&str>) -> ScopedService {
    ScopedService {
        id,
        name: name.to_string(),
        method: "stack-trace",
        evidence: String::new(),
        path_in_repository: path.map(ToString::to_string),
    }
}

fn services() -> Vec<ScopedService> {
    vec![
        scoped(CHECKOUT, "checkout-api", Some("services/checkout")),
        scoped(WORKER, "billing-worker", None),
    ]
}

fn by_id(services: &[ScopedService]) -> HashMap<Uuid, &ScopedService> {
    services
        .iter()
        .map(|service| (service.id, service))
        .collect()
}

fn operation(service_id: Uuid, name: &str, count: u64, errors: u64, p95: f64) -> ServiceOperation {
    ServiceOperation {
        service_id,
        name: name.to_string(),
        count,
        error_count: errors,
        p95_ms: p95,
    }
}

fn function(name: &str, file: &str, total: f64, own: f64) -> ProfiledFunction {
    ProfiledFunction {
        service_id: CHECKOUT,
        function_name: name.to_string(),
        file_name: file.to_string(),
        total_percent: total,
        self_percent: own,
        kind: "CPU time".to_string(),
    }
}

fn profile() -> RepositoryProductionProfile {
    RepositoryProductionProfile {
        read_at: "2026-10-22T10:00:00.000Z".to_string(),
        traffic: vec![ServiceTraffic {
            service_id: CHECKOUT,
            count: 12_431,
            p99_ms: 840.0,
        }],
        operations: vec![
            operation(CHECKOUT, "GET /api/orders/:id", 3200, 13, 840.0),
            operation(CHECKOUT, "POST /charge", 900, 2, 300.0),
            operation(CHECKOUT, "BillingService.refundCard", 120, 0, 40.0),
            operation(CHECKOUT, "GET /api/orders/:id/items", 5000, 0, 20.0),
        ],
        code_locations: vec![CodeLocation {
            service_id: CHECKOUT,
            name: "POST /charge".to_string(),
            file_path: "/app/src/billing/charge.ts".to_string(),
            function_name: "chargeCard".to_string(),
            count: 40,
        }],
        functions: vec![
            function(
                "Billing.chargeCard",
                "/app/src/billing/charge.ts",
                12.34,
                4.06,
            ),
            function("tinyHelper", "/app/src/billing/charge.ts", 0.4, 0.4),
            function("elsewhere", "/app/src/other.ts", 30.0, 30.0),
        ],
        suspect_deploys: vec![
            SuspectDeploy {
                service_id: CHECKOUT,
                at: "2026-10-22T08:00:00.000Z".to_string(),
                version: Some("v1.4.2".to_string()),
                impact: "error rate rose from 0.2% to 2.1%".to_string(),
            },
            SuspectDeploy {
                service_id: OTHER,
                at: "2026-10-22T08:00:00.000Z".to_string(),
                version: None,
                impact: "not this repository's".to_string(),
            },
        ],
        unread: Vec::new(),
    }
}

fn matched(
    stack_trace: &str,
    changed: &ChangedCode,
) -> Option<(String, Option<u32>, Option<String>, ProductionReviewWhere)> {
    match_exception_frames(stack_trace, changed, None)
        .map(|found| (found.path, found.line, found.function_name, found.where_))
}

#[test]
fn a_frame_is_placed_at_a_changed_line_in_a_changed_function_or_in_a_changed_file() {
    let changed = changed();
    assert_eq!(
        matched(
            "TypeError: Cannot read properties of undefined (reading 'id')\n    at chargeCard (/app/src/billing/charge.ts:41:20)\n    at handler (/app/src/server.ts:10:3)",
            &changed
        ),
        Some((
            "services/checkout/src/billing/charge.ts".to_string(),
            Some(41),
            Some("chargeCard".to_string()),
            ProductionReviewWhere::ChangedLine
        ))
    );
    let refund = matched(
        "Error: x\n    at refundCard (/app/src/billing/charge.ts:120:5)",
        &changed,
    );
    assert_eq!(
        refund.map(|(_, _, function, where_)| (function, where_)),
        Some((
            Some("refundCard".to_string()),
            ProductionReviewWhere::ChangedFunction
        ))
    );
    let other = matched(
        "Error: x\n    at other (/app/src/billing/charge.ts:7:5)",
        &changed,
    );
    assert_eq!(
        other.map(|(_, _, function, where_)| (function, where_)),
        Some((None, ProductionReviewWhere::ChangedFile))
    );
    // The closest wins, even below another of a changed file.
    let closest = matched(
        "Error: x\n    at other (/app/src/billing/charge.ts:7:5)\n    at chargeCard (/app/src/billing/charge.ts:41:5)",
        &changed,
    );
    assert_eq!(
        closest.map(|(_, _, _, where_)| where_),
        Some(ProductionReviewWhere::ChangedLine)
    );
    // A trace through no changed file, or a dependency's copy of one, matches nothing.
    assert_eq!(
        matched("Error\n    at x (/app/src/server.ts:1:1)", &changed),
        None
    );
    assert_eq!(
        matched(
            "Error\n    at x (/app/node_modules/lib/src/billing/charge.ts:41:1)",
            &changed
        ),
        None
    );
}

#[test]
fn python_go_and_java_frames_are_read_in_their_own_shapes() {
    let python = read_changed_code(
        &[file(
            "app/billing.py",
            "@@ -10,1 +10,2 @@ def charge_card(card):\n-    x = card.id\n+    x = card and card.id",
        )],
        false,
    );
    assert_eq!(
        matched(
            "Traceback (most recent call last):\n  File \"/usr/src/app/app/billing.py\", line 10, in charge_card\n    x = card.id\nAttributeError: 'NoneType' object has no attribute 'id'",
            &python
        )
        .map(|(_, line, function, where_)| (line, function, where_)),
        Some((Some(10), Some("charge_card".to_string()), ProductionReviewWhere::ChangedLine))
    );
    let go = read_changed_code(
        &[file(
            "pkg/server/server.go",
            "@@ -1,1 +1,1 @@\n-func (s *Server) Charge(ctx context.Context) error {\n+func (s *Server) Charge(ctx context.Context, id string) error {",
        )],
        false,
    );
    assert_eq!(
        matched(
            "goroutine 1 [running]:\nmain.(*Server).Charge(0xc000010000)\n\t/app/pkg/server/server.go:80 +0x1b",
            &go
        )
        .map(|(_, _, function, where_)| (function, where_)),
        Some((Some("Charge".to_string()), ProductionReviewWhere::ChangedFunction))
    );
    let go_line = read_changed_code(
        &[file(
            "pkg/server/server.go",
            "@@ -80,1 +80,1 @@\n-\treturn s.charge(ctx)\n+\treturn s.chargeOnce(ctx)",
        )],
        false,
    );
    assert_eq!(
        matched("\t/app/pkg/server/server.go:80 +0x1b", &go_line)
            .map(|(_, line, _, where_)| (line, where_)),
        Some((Some(80), ProductionReviewWhere::ChangedLine))
    );
    let java = read_changed_code(
        &[file(
            "src/main/java/com/acme/Billing.java",
            "@@ -20,1 +20,1 @@\n-  public Receipt charge(Card card) {\n+  public Receipt charge(Card card, Money m) {",
        )],
        false,
    );
    assert_eq!(
        matched(
            "java.lang.NullPointerException\n\tat com.acme.Billing.charge(Billing.java:20)\n\tat com.acme.Api.post(Api.java:9)",
            &java
        )
        .map(|(_, _, function, where_)| (function, where_)),
        Some((Some("charge".to_string()), ProductionReviewWhere::ChangedLine))
    );
    for (rest, expected) in [
        (":80 +0x1b", true),
        (":80", true),
        ("", true),
        ("   ", true),
        (" +0x1b", true),
        (":80 +0x1b extra", true),
        (":12:5)", false),
        (", line 10, in charge_card", false),
        (":20)", false),
        (":80 in Charge", false),
        ("Charge", false),
    ] {
        assert_eq!(is_file_and_offset_only(rest), expected, "{rest:?}");
    }
}

#[test]
fn a_huge_trace_is_read_a_few_hundred_lines_in_time_in_line_with_it() {
    let huge = format!(
        "{}{}",
        "    at x (/app/src/a.ts:1:1)\n".repeat(100_000),
        "(".repeat(400_000)
    );
    let started = Instant::now();
    assert_eq!(matched(&huge, &changed()), None);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_frame_names_its_line_after_its_path_or_as_python_writes_it() {
    assert_eq!(
        read_frame_line("at f (/app/a.ts:42:7)", "/app/a.ts"),
        Some(42)
    );
    assert_eq!(
        read_frame_line("File \"/app/a.py\", line 7, in f", "/app/a.py"),
        Some(7)
    );
    assert_eq!(read_frame_line("at f (/app/a.ts)", "/app/a.ts"), None);
    assert_eq!(read_frame_line("at f (/app/a.ts:0)", "/app/a.ts"), None);
    assert_eq!(read_frame_line("nothing here", "/app/a.ts"), None);
}

#[test]
fn an_operation_serves_a_route_it_names_as_a_whole_path() {
    assert!(operation_serves_route(
        "GET /api/orders/:id",
        "/api/orders/:id"
    ));
    assert!(operation_serves_route("/api/orders/:id", "/api/orders/:id"));
    assert!(operation_serves_route(
        "GET /api/orders/:id?x=1",
        "/api/orders/:id"
    ));
    assert!(!operation_serves_route(
        "GET /api/orders/:id/items",
        "/api/orders/:id"
    ));
    assert!(!operation_serves_route(
        "GET /v2/api/orders/:id",
        "/api/orders/:id"
    ));
    assert!(!operation_serves_route("POST /charge", "/api/orders/:id"));
}

#[test]
fn a_qualified_name_ends_in_its_function_and_an_operation_keeps_its_shape_without_ids() {
    assert_eq!(last_name_segment("Billing.chargeCard"), "chargeCard");
    assert_eq!(last_name_segment("com.acme.Billing::charge()"), "charge");
    assert_eq!(last_name_segment("chargeCard"), "chargeCard");
    assert_eq!(last_name_segment("GET /x"), "x");
    assert_eq!(last_name_segment(""), "");
    assert_eq!(
        mask_operation_name("SELECT * FROM users WHERE email = 'bob@example.com' AND id = 550e8400-e29b-41d4-a716-446655440000"),
        "SELECT * FROM users WHERE email = '<EMAIL>' AND id = <UUID>"
    );
    assert!(!mask_operation_name(&format!("GET /x\n{}", "y".repeat(500))).contains('\n'));
    assert!(contains_identifier("at chargeCard (", "chargeCard"));
    assert!(!contains_identifier("at chargeCards (", "chargeCard"));
    assert!(!contains_identifier("anything", ""));
    assert_eq!(
        without_file_locations("  File \"/app/a.py\", line 3, in charge at /app/b.ts:4:5"),
        "  File  , line 3, in charge at  :4:5"
    );
}

#[test]
fn the_operations_that_run_the_change_are_found_once_each_busiest_first() {
    let services = services();
    let operations = match_operations(&changed(), &profile(), &by_id(&services));
    assert_eq!(
        operations
            .iter()
            .map(|operation| (operation.name.as_str(), operation.matched_by))
            .collect::<Vec<_>>(),
        [
            ("GET /api/orders/:id", ProductionReviewOperationMatch::Route),
            (
                "POST /charge",
                ProductionReviewOperationMatch::CodeAttribute
            ),
            (
                "BillingService.refundCard",
                ProductionReviewOperationMatch::FunctionName
            ),
        ]
    );
    assert_eq!(
        operations.get(1),
        Some(&ProductionReviewOperationJson {
            name: "POST /charge".to_string(),
            service_id: CHECKOUT.to_string(),
            service_name: "checkout-api".to_string(),
            path: Some("services/checkout/src/billing/charge.ts".to_string()),
            function_name: Some("chargeCard".to_string()),
            matched_by: ProductionReviewOperationMatch::CodeAttribute,
            request_count: 900,
            error_count: 2,
            p95_ms: 300.0,
        })
    );
    // Another service's operation, or a function name too short to mean one, is none.
    let mut outside = profile();
    outside.operations = vec![operation(
        Uuid::from_u128(9),
        "GET /api/orders/:id",
        1,
        0,
        1.0,
    )];
    outside.code_locations.clear();
    assert!(match_operations(&changed(), &outside, &by_id(&services)).is_empty());
    let short = read_changed_code(
        &[file(
            "src/a.ts",
            "@@ -1,1 +1,1 @@\n-function run() {\n+function run(x) {",
        )],
        false,
    );
    let mut named = profile();
    named.operations = vec![operation(CHECKOUT, "run", 9, 0, 1.0)];
    named.code_locations.clear();
    assert!(match_operations(&short, &named, &by_id(&services)).is_empty());
}

#[test]
fn hot_functions_deploys_and_services_are_held_to_the_services_the_change_runs_in() {
    let services = services();
    let services_by_id = by_id(&services);
    assert_eq!(
        match_hot_functions(&changed(), &profile(), &services_by_id),
        [ProductionReviewHotFunctionJson {
            function_name: "Billing.chargeCard".to_string(),
            path: "services/checkout/src/billing/charge.ts".to_string(),
            service_id: CHECKOUT.to_string(),
            service_name: "checkout-api".to_string(),
            total_percent: 12.3,
            self_percent: 4.1,
            is_changed_function: true,
            profile_kind: "CPU time".to_string(),
        }]
    );
    assert_eq!(
        pick_deploys(&profile().suspect_deploys, &[CHECKOUT], &services_by_id),
        [ProductionReviewDeployJson {
            service_id: CHECKOUT.to_string(),
            service_name: "checkout-api".to_string(),
            at: "2026-10-22T08:00:00.000Z".to_string(),
            version: Some("v1.4.2".to_string()),
            impact: "error rate rose from 0.2% to 2.1%".to_string(),
        }]
    );
    assert_eq!(
        describe_services(&[CHECKOUT, WORKER], &services_by_id, &profile().traffic),
        [
            ProductionReviewServiceJson {
                id: CHECKOUT.to_string(),
                name: "checkout-api".to_string(),
                request_count: Some(12_431),
                p99_ms: Some(840.0),
            },
            ProductionReviewServiceJson {
                id: WORKER.to_string(),
                name: "billing-worker".to_string(),
                request_count: None,
                p99_ms: None,
            },
        ]
    );
}

#[test]
fn an_incident_mentions_a_changed_file_or_function_as_a_whole_word() {
    let changed = changed();
    assert_eq!(
        find_mention(
            &[
                None,
                Some("Root cause: a null card in services/checkout/src/billing/charge.ts")
            ],
            &changed
        ),
        Some("services/checkout/src/billing/charge.ts".to_string())
    );
    assert_eq!(
        find_mention(&[Some("The bug was in CHARGE.TS, line 41")], &changed),
        Some("services/checkout/src/billing/charge.ts".to_string())
    );
    assert_eq!(
        find_mention(&[Some("refundCard double-refunded orders")], &changed),
        Some("refundCard()".to_string())
    );
    assert_eq!(
        find_mention(&[Some("refundCards were late")], &changed),
        None
    );
    assert_eq!(
        find_mention(&[Some("A DNS outage"), Some(""), None], &changed),
        None
    );
}

const PROJECT: Uuid = Uuid::from_u128(0x1a2b3c4d_1111_4222_8333_444455556666);
const GROUP: Uuid = Uuid::from_u128(0x2b3c4d5e_0000_4000_8000_000000000001);

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

/// `count` occurrences of the exception with `fingerprint` of `service`, at `at`.
fn occurrences(
    service: Uuid,
    fingerprint: &str,
    at: DateTime<Utc>,
    count: i64,
) -> Vec<serde_json::Value> {
    (0..count)
        .map(|index| {
            let time = at + chrono::Duration::seconds(index);
            serde_json::json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": PROJECT.to_string(),
                "primaryEntityId": service.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(time),
                "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                "exceptionType": "TypeError",
                "fingerprint": fingerprint,
                "retentionDate": (time + chrono::Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
                "createdAt": time.format("%Y-%m-%d %H:%M:%S").to_string()
            })
        })
        .collect()
}

#[tokio::test]
async fn exceptions_and_incidents_are_read_from_the_projects_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let trace = "TypeError: Cannot read properties of undefined (reading 'id') for bob@example.com\n    at chargeCard (/app/src/billing/charge.ts:41:20)";
    let server_trace = "RangeError\n    at x (/app/src/server.ts:1:1)";
    let (resolved, investigating) = (Uuid::new_v4(), Uuid::new_v4());
    let severity = Uuid::new_v4();
    let incident = |number: i32, state: Uuid, private: bool, root_cause: &str, service: Uuid| {
        let id = Uuid::new_v4();
        format!(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "isPrivate", "rootCause", "createdAt")
               VALUES ('{id}', 1, '{PROJECT}', 'Checkout down for Acme Corp', 'incident-{number}', '{state}', '{severity}', {number}, 'INC-{number}', {private}, '{root_cause}', now() - interval '{number} hours');
               INSERT INTO "IncidentService" ("incidentId", "serviceId") VALUES ('{id}', '{service}');"#
        )
    };
    let sql = [
        format!(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ('{PROJECT}', 'Findings Co', 'findings-co', 1, now(), now());
               INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{CHECKOUT}', 1, '{PROJECT}', 'checkout-api', 'checkout-api'),
                      ('{WORKER}', 1, '{PROJECT}', 'billing-worker', 'billing-worker'),
                      ('{OTHER}', 1, '{PROJECT}', 'elsewhere', 'elsewhere');
               INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ('{investigating}', 1, '{PROJECT}', 'Investigating', 'investigating', '#f00', 2, false, false),
                      ('{resolved}', 1, '{PROJECT}', 'Resolved', 'resolved', '#0f0', 3, false, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{PROJECT}', 'Critical', 'critical', '#f00', 1);
               INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "exceptionType", "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt", "unhandled", "isArchived", "mergedIntoTelemetryExceptionId")
               VALUES ('{GROUP}', 1, '{PROJECT}', '{CHECKOUT}', 'TypeError', $${trace}$$, 'fp-1', 52000, now() - interval '2 days', now() - interval '2 hours', true, false, NULL),
                      ('{}', 1, '{PROJECT}', '{CHECKOUT}', 'RangeError', $${server_trace}$$, 'fp-2', 9, now() - interval '2 days', now() - interval '2 hours', false, false, NULL),
                      ('{}', 1, '{PROJECT}', '{CHECKOUT}', 'TypeError', $${trace}$$, 'fp-3', 99999, now() - interval '2 days', now() - interval '2 hours', false, true, NULL),
                      ('{}', 1, '{PROJECT}', '{CHECKOUT}', 'TypeError', $${trace}$$, 'fp-merged', 5, now() - interval '20 days', now() - interval '2 hours', false, false, '{GROUP}'),
                      ('{}', 1, '{PROJECT}', '{OTHER}', 'TypeError', $${trace}$$, 'fp-4', 77777, now() - interval '2 days', now() - interval '2 hours', false, false, NULL);"#,
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        ),
        incident(1, investigating, false, "", CHECKOUT),
        incident(2, resolved, false, "a null card in services/checkout/src/billing/charge.ts", CHECKOUT),
        incident(3, investigating, true, "", CHECKOUT),
        incident(4, resolved, false, "A DNS outage", CHECKOUT),
        incident(5, investigating, false, "", OTHER),
    ]
    .join("\n");
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await?;
    let mut rows = occurrences(CHECKOUT, "fp-1", now - chrono::Duration::days(1), 7);
    rows.extend(occurrences(
        CHECKOUT,
        "fp-merged",
        now - chrono::Duration::hours(5),
        5,
    ));
    rows.extend(occurrences(
        CHECKOUT,
        "fp-1",
        now - chrono::Duration::days(10),
        3,
    ));
    let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3Local", lines.as_bytes())
        .await?;

    let reads = FindingsReads::new(pool.clone(), Some(clickhouse));
    let services = services();
    let changed = changed();
    let profile = profile();
    let touched = [services[0].clone()];
    let findings = reads
        .find(FindingsInput {
            project_id: PROJECT,
            changed: &changed,
            services: &services,
            touched: &touched,
            profile: &profile,
            now,
            commit_reader: None,
            base_commit_sha: None,
            base_ref_name: None,
            pull_request: None,
            slo_freeze_check_enforcement: None,
        })
        .await;
    assert_eq!(findings.exceptions.len(), 1, "{:?}", findings.exceptions);
    let exception = &findings.exceptions[0];
    assert_eq!(
        (
            exception.exception_id.as_str(),
            exception.exception_type.as_str(),
            exception.path.as_str(),
            exception.line,
            exception.function_name.as_deref(),
            exception.where_,
            exception.occurrences,
            exception.is_window_count,
            exception.is_unhandled,
            exception.is_new,
        ),
        (
            GROUP.to_string().as_str(),
            "TypeError",
            "services/checkout/src/billing/charge.ts",
            Some(41),
            Some("chargeCard"),
            ProductionReviewWhere::ChangedLine,
            12,
            true,
            true,
            true,
        )
    );
    let written = serde_json::to_string(&findings.exceptions)?;
    assert!(!written.contains("bob@example.com") && !written.contains("Cannot read"));
    assert_eq!(
        findings
            .incidents
            .items
            .iter()
            .map(|item| (
                item.label.as_str(),
                item.is_open,
                item.mentions.as_deref(),
                item.state.as_deref(),
                item.severity.as_deref()
            ))
            .collect::<Vec<_>>(),
        [
            ("INC-1", true, None, Some("Investigating"), Some("Critical")),
            (
                "INC-2",
                false,
                Some("services/checkout/src/billing/charge.ts"),
                Some("Resolved"),
                Some("Critical")
            ),
        ]
    );
    assert_eq!((findings.incidents.total, findings.incidents.open), (3, 1));
    assert_eq!(
        findings
            .services
            .iter()
            .map(|service| service.id.clone())
            .collect::<Vec<_>>(),
        [CHECKOUT.to_string()]
    );
    assert_eq!(findings.operations.len(), 3);
    assert_eq!(findings.hot_functions.len(), 1);
    assert_eq!(findings.suspect_deploys.len(), 1);
    assert!(findings.unread_sections.is_empty());

    // Without a ClickHouse to count in, each group's total is shown, and says so.
    let totals = FindingsReads::new(pool.clone(), None)
        .find(FindingsInput {
            project_id: PROJECT,
            changed: &changed,
            services: &services,
            touched: &touched,
            profile: &profile,
            now,
            commit_reader: None,
            base_commit_sha: None,
            base_ref_name: None,
            pull_request: None,
            slo_freeze_check_enforcement: None,
        })
        .await;
    assert_eq!(
        totals
            .exceptions
            .first()
            .map(|exception| (exception.occurrences, exception.is_window_count)),
        Some((52000, false))
    );
    // Of a service with source maps every exception is read, but for the archived ones and those
    // merged into another.
    sqlx::query(
        r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId",
               "serviceVersion", "bundlePath")
           VALUES ($1, 1, $2, $3, '1.0.0', 'app.js')"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(CHECKOUT)
    .execute(&pool)
    .await?;
    let month_ago = now - chrono::Duration::days(30);
    let groups = reads
        .read_groups(PROJECT, &changed, &[], &[CHECKOUT], month_ago)
        .await?;
    assert_eq!(
        groups
            .iter()
            .map(|group| group.fingerprint.as_deref())
            .collect::<Vec<_>>(),
        [Some("fp-1"), Some("fp-2")]
    );
    // A read that fails is no list at all, and says the part is unread.
    pool.close().await;
    let failed = FindingsReads::new(pool, None)
        .find(FindingsInput {
            project_id: PROJECT,
            changed: &changed,
            services: &services,
            touched: &touched,
            profile: &profile,
            now,
            commit_reader: None,
            base_commit_sha: None,
            base_ref_name: None,
            pull_request: None,
            slo_freeze_check_enforcement: None,
        })
        .await;
    assert_eq!(
        failed.unread_sections,
        [
            ProductionReviewSection::Exceptions,
            ProductionReviewSection::Incidents
        ]
    );
    Ok(())
}

/// A history of the test's own: one commit that changed charge.ts's line 41.
struct History;

#[async_trait::async_trait]
impl CommitReader for History {
    async fn compare(
        &self,
        _base: &str,
        _head: &str,
    ) -> Result<crate::suspect_commits::CommitRange, crate::suspect_commits::CommitReadError> {
        Ok(crate::suspect_commits::CommitRange::default())
    }

    async fn commit(
        &self,
        sha: &str,
    ) -> Result<
        (
            crate::suspect_commits::CommitSummary,
            Vec<crate::suspect_commits::CommitFile>,
        ),
        crate::suspect_commits::CommitReadError,
    > {
        Err(crate::suspect_commits::CommitReadError::Failed(format!(
            "no {sha}"
        )))
    }

    async fn pull_requests_of_commit(
        &self,
        _sha: &str,
    ) -> Result<
        Vec<crate::suspect_commits::PullRequestSummary>,
        crate::suspect_commits::CommitReadError,
    > {
        Ok(Vec::new())
    }

    fn lists_commits_of_file(&self) -> bool {
        true
    }

    async fn commits_of_file(
        &self,
        _file_path: &str,
        _reference: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<crate::suspect_commits::CommitSummary>, crate::suspect_commits::CommitReadError>
    {
        Ok(vec![crate::suspect_commits::CommitSummary {
            sha: "4444444444444444444444444444444444444444".to_string(),
            message: "feat: read card.id directly (#421)".to_string(),
            author_name: "Alice".to_string(),
            author_login: Some("alice".to_string()),
            date: Some("2026-10-22T11:00:00.000Z".to_string()),
            pull_request_numbers: Vec::new(),
        }])
    }

    fn reads_patches(&self) -> bool {
        true
    }

    async fn commit_with_patches(
        &self,
        sha: &str,
    ) -> Result<
        (
            crate::suspect_commits::CommitSummary,
            Vec<crate::suspect_commits::ChangedFile>,
        ),
        crate::suspect_commits::CommitReadError,
    > {
        Ok((
            crate::suspect_commits::CommitSummary {
                sha: sha.to_string(),
                ..crate::suspect_commits::CommitSummary::default()
            },
            vec![crate::suspect_commits::ChangedFile {
                filename: "services/checkout/src/billing/charge.ts".to_string(),
                previous_filename: None,
                status: "modified".to_string(),
                patch: Some(
                    "@@ -40,2 +40,3 @@\n   const amount = card.amount;\n+  const id = card.id;"
                        .to_string(),
                ),
            }],
        ))
    }
}

#[tokio::test]
async fn the_commits_that_touched_an_exceptions_line_are_named_on_it() {
    let mut exceptions = vec![ProductionReviewExceptionJson {
        exception_id: GROUP.to_string(),
        exception_type: "TypeError".to_string(),
        service_id: CHECKOUT.to_string(),
        service_name: "checkout-api".to_string(),
        path: "services/checkout/src/billing/charge.ts".to_string(),
        line: Some(41),
        function_name: Some("chargeCard".to_string()),
        where_: ProductionReviewWhere::ChangedLine,
        occurrences: 12,
        is_window_count: true,
        first_seen_at: None,
        last_seen_at: None,
        is_unhandled: true,
        is_new: true,
        suspect_commit: None,
    }];
    let commits = attribute_suspect_commits(
        &History,
        &mut exceptions,
        &[],
        None,
        Some("main"),
        Utc::now(),
    )
    .await;
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].pull_request_numbers, [421]);
    assert_eq!(commits[0].best_precision, "exact-hunk-line");
    assert_eq!(
        commits[0].matched_files,
        ["services/checkout/src/billing/charge.ts:41"]
    );
    let marked = exceptions[0].suspect_commit.as_ref();
    assert_eq!(
        marked.map(|commit| (
            commit.short_sha.as_str(),
            commit.pull_request_number,
            commit.precision.as_str()
        )),
        Some(("4444444", Some(421), "exact-hunk-line"))
    );
    // Nothing to attribute, nothing asked.
    assert!(
        attribute_suspect_commits(&History, &mut [], &[], None, None, Utc::now())
            .await
            .is_empty()
    );
}
