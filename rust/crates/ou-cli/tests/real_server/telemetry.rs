//! `logs`, `deploy`, `dbt upload`, `dsym upload`, `cloud-cost` and `data-checks apply`
//! against the real server: what the CLI sent, what OneUptime answered, and what it keeps
//! of it in Postgres and ClickHouse.

use crate::support::*;
use chrono::{DateTime, Datelike, Duration, SubsecRound, Utc};
use ou_cli::commands::LiveStderr;
use ou_cli::{CliExitCode, CliOutput};
use serde_json::{json, Value};
use std::fs;

#[allow(dead_code)]
#[path = "../../src/dsym/fixtures.rs"]
mod dsym_fixtures;

use dsym_fixtures::{MachO, APP_UUID, FRAMEWORK_UUID};

/// The UUID of the app's binary [`app_binary`] builds.
pub const APP_DEBUG_ID: &str = APP_UUID;

/// An app's arm64 binary, with the symbols of its functions.
pub fn app_binary() -> Vec<u8> {
    MachO::app().build()
}

/// The project's Checkout service, which its logs name.
const CHECKOUT: &str = "d0000000-0000-4000-8000-000000000001";
/// A service of no name the project has: its logs name it by ID.
const UNNAMED_SERVICE: &str = "d0000000-0000-4000-8000-000000000002";

/// `time` as ClickHouse is given a log's time, and as the API writes it back.
fn log_times(time: DateTime<Utc>) -> (String, String) {
    (
        time.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        time.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    )
}

/// Adds a log line of `service` at `time`; gives the time as the API writes it.
async fn add_log(
    server: &RealServer,
    id: &str,
    service: &str,
    time: DateTime<Utc>,
    severity: (&str, u8),
    body: &str,
) -> TestResult<String> {
    let (stored, written) = log_times(time);
    let nanos = time
        .timestamp_nanos_opt()
        .ok_or("a time ClickHouse holds")?;
    let (severity_text, severity_number) = severity;
    server
        .clickhouse()?
        .execute(&format!(
            "INSERT INTO LogItemV3 (projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, retentionDate, _id, createdAt) VALUES \
             ('{PROJECT_ID}', '{service}', 'Service', toDateTime64('{stored}', 9, 'UTC'), {nanos}, '{severity_text}', {severity_number}, '{body}', now() + INTERVAL 30 DAY, '{id}', now())"
        ))
        .await?;
    Ok(written)
}

/// The commands over what ClickHouse holds, against one server: a ClickHouse database of the
/// test's own is most of what such a test costs, so they share one, each forgetting what the
/// server was sent before it.
#[tokio::test(flavor = "multi_thread")]
async fn commands_over_what_clickhouse_holds() -> TestResult {
    let Some(server) = RealServer::start_with_clickhouse().await? else {
        return Ok(());
    };
    logs_name_the_service_paint_the_line_and_print_the_page_oldest_first(&server).await?;
    deploy_summaries_leave_out_what_was_not_given(&server).await?;
    dbt_upload_sends_run_results_alone_when_there_is_no_manifest(&server).await?;
    cloud_cost_breakdown_and_export_say_what_clickhouse_holds(&server).await
}

/// REGRESSION (#14472, finding 12): a log line named its service by ID and was never
/// painted, a service name no service has exited 3 with "API error (404)", and
/// `--interval 0.5` was refused. A page is printed oldest first.
async fn logs_name_the_service_paint_the_line_and_print_the_page_oldest_first(
    server: &RealServer,
) -> TestResult {
    server.forget_sent();
    server
        .run_sql(&format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{CHECKOUT}', 1, '{PROJECT_ID}', 'Checkout', 'checkout')"#
        ))
        .await?;
    let now = Utc::now().trunc_subsecs(3);
    let declined = add_log(
        server,
        "l1",
        CHECKOUT,
        now - Duration::minutes(5),
        ("Error", 17),
        "card declined",
    )
    .await?;
    let started = add_log(
        server,
        "l2",
        UNNAMED_SERVICE,
        now - Duration::minutes(6),
        ("Information", 9),
        "started",
    )
    .await?;
    add_log(
        server,
        "l3",
        CHECKOUT,
        now - Duration::minutes(4),
        ("Error", 17),
        "card declined again",
    )
    .await?;

    let plain = server
        .cli(&[
            "logs",
            "--service",
            "checkout",
            "--search",
            "card declined",
            "-o",
            "table",
        ])
        .await;
    assert_eq!(plain.exit_code, CliExitCode::Success, "{plain:?}");
    let lines: Vec<&str> = plain.stdout.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some(format!("{declined} [ERROR] [Checkout] card declined").as_str())
    );
    assert_eq!(lines.len(), 2, "{lines:?}");

    let everything = server.cli(&["logs", "-o", "table"]).await;
    assert_eq!(everything.exit_code, CliExitCode::Success, "{everything:?}");
    assert_eq!(
        everything.stdout.lines().next(),
        Some(format!("{started} [INFORMATION] [{UNNAMED_SERVICE}] started").as_str())
    );

    let painted_rt = server.runtime_with(&[("FORCE_COLOR", "1")]);
    let painted = server
        .cli_with(
            &[
                "logs",
                "--service",
                "checkout",
                "--search",
                "declined again",
                "-o",
                "table",
                "--url",
                &server.url,
                "--api-key",
                API_KEY,
            ],
            &painted_rt,
        )
        .await;
    let (_, again) = log_times(now - Duration::minutes(4));
    assert_eq!(
        painted.stdout,
        format!("\x1b[90m{again}\x1b[39m [\x1b[31mERROR\x1b[39m] [\x1b[36mCheckout\x1b[39m] card declined again")
    );

    // A page, oldest first, as OneUptime answered it newest first.
    server.forget_sent();
    let out = server
        .cli(&["logs", "--json", "--search", "declined", "--limit", "2"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    // The rows OneUptime sent, oldest first, each as the server wrote it.
    let answered = server.answers("POST", "/api/logs/get-list");
    let mut rows = raw_items(raw_field(
        answered.first().ok_or("the logs were listed")?,
        "data",
    )?)?;
    rows.reverse();
    assert_eq!(out.stdout, pretty_json(&format!("[{}]", rows.join(","))));
    let printed: Value = serde_json::from_str(&out.stdout)?;
    let bodies = server.bodies("POST", "/api/logs/get-list");
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        bodies[0]["query"]["body"],
        json!({ "_type": "Search", "value": "declined" })
    );
    assert_eq!(bodies[0]["limit"], json!(2));
    assert_eq!(bodies[0]["sort"], json!({ "time": "DESC" }));
    let texts: Vec<&str> = printed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|line| line["body"].as_str())
        .collect();
    assert_eq!(texts, ["card declined", "card declined again"]);

    let unknown = server.cli(&["logs", "--service", "billing"]).await;
    assert_eq!(unknown.exit_code, CliExitCode::NotFound);
    assert!(
        unknown.stderr.starts_with(
            "Not found: Service \"billing\" not found. Run `oneuptime service list` to see available services."
        ),
        "{unknown:?}"
    );

    let mut follow_rt = server.runtime();
    follow_rt.follow_max_polls = Some(1);
    let fraction = server
        .cli_with(
            &[
                "logs",
                "--follow",
                "--interval",
                "0.5",
                "-o",
                "json",
                "--url",
                &server.url,
                "--api-key",
                API_KEY,
            ],
            &follow_rt,
        )
        .await;
    assert_eq!(fraction.exit_code, CliExitCode::Success, "{fraction:?}");
    let streamed: Vec<Value> = fraction
        .stdout
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(streamed.len(), 3, "{streamed:?}");
    let refused = server.cli(&["logs", "--follow", "--interval", "0"]).await;
    assert_eq!(refused.exit_code, CliExitCode::GeneralError);
    assert!(
        refused
            .stderr
            .contains("Invalid --interval value \"0\". Provide a positive number of seconds."),
        "{refused:?}"
    );
    Ok(())
}

/// The change events ClickHouse holds for the project, as `title eventType`, in order.
async fn change_events(server: &RealServer) -> TestResult<Vec<String>> {
    let rows: Vec<Value> = server
        .clickhouse()?
        .query_json_rows(&format!(
            "SELECT title, eventType FROM ChangeEventV1 WHERE projectId = '{PROJECT_ID}' ORDER BY time, title"
        ))
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            format!(
                "{} {}",
                row["title"].as_str().unwrap_or_default(),
                row["eventType"].as_str().unwrap_or_default()
            )
        })
        .collect())
}

async fn deploy_summaries_leave_out_what_was_not_given(server: &RealServer) -> TestResult {
    server.forget_sent();
    let rt = server.pipeline();
    // Each summary leaves out what was not given.
    let cases: [(&[&str], &str); 4] = [
        (&["deploy"], "Recorded the deploy."),
        (
            &["deploy", "--type", "config", "--title", "Flip"],
            "Recorded the config change \"Flip\".",
        ),
        (
            &["deploy", "--service", "api", "--service-version", "2.0.0"],
            "Recorded the deploy of api 2.0.0.",
        ),
        (
            &[
                "deploy",
                "--type",
                "config",
                "--title",
                "Flip flag",
                "--service",
                "api",
                "--attribute",
                "k=v",
            ],
            "Recorded the config change \"Flip flag\" of api.",
        ),
    ];
    for (line, said) in cases {
        let mut line = line.to_vec();
        line.extend(["--url", server.url.as_str()]);
        let out = server.cli_with(&line, &rt).await;
        assert_eq!(
            (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
            (CliExitCode::Success, said, ""),
            "{line:?}"
        );
    }
    // As JSON: the event sent, and how many OneUptime took.
    let as_json = server
        .cli_with(
            &["deploy", "--title", "Ship", "--json", "--url", &server.url],
            &rt,
        )
        .await;
    assert_eq!(as_json.exit_code, CliExitCode::Success, "{as_json:?}");
    assert_eq!(
        as_json.stdout,
        [
            "{",
            "  \"ingested\": 1,",
            "  \"event\": {",
            "    \"title\": \"Ship\",",
            "    \"eventType\": \"deployment\"",
            "  }",
            "}",
        ]
        .join("\n")
    );
    assert_eq!(
        server.bodies("POST", "/telemetry/change-events/v1/ingest"),
        [
            json!({ "events": [{ "title": "Deploy", "eventType": "deployment" }] }),
            json!({ "events": [{ "title": "Flip", "eventType": "config" }] }),
            json!({ "events": [{
                "title": "Deploy 2.0.0",
                "eventType": "deployment",
                "serviceName": "api",
                "version": "2.0.0",
            }] }),
            json!({ "events": [{
                "title": "Flip flag",
                "eventType": "config",
                "serviceName": "api",
                "attributes": { "k": "v" },
            }] }),
            json!({ "events": [{ "title": "Ship", "eventType": "deployment" }] }),
        ]
    );
    let tokens: Vec<Option<String>> = server.sent().into_iter().map(|sent| sent.token).collect();
    assert_eq!(tokens, vec![Some(INGESTION_KEY.to_string()); 5]);

    // A key OneUptime does not take: its refusal, and the hint to find the key.
    let wrong = server.runtime_with(&[(
        "ONEUPTIME_TELEMETRY_INGESTION_KEY",
        "6e000000-0000-4000-8000-0000000000ff",
    )]);
    let refused = server
        .cli_with(&["deploy", "--url", &server.url], &wrong)
        .await;
    assert_eq!(refused.exit_code, CliExitCode::AuthError, "{refused:?}");
    assert!(
        refused
            .stderr
            .starts_with("Authentication error: API error (401): Invalid ingestion token."),
        "{refused:?}"
    );

    // What was recorded, and nothing of the refused one.
    let mut expected = vec![
        "Deploy deployment".to_string(),
        "Flip config".to_string(),
        "Deploy 2.0.0 deployment".to_string(),
        "Flip flag config".to_string(),
        "Ship deployment".to_string(),
    ];
    let mut held = Vec::new();
    for _ in 0..50 {
        held = change_events(server).await?;
        if held.len() >= expected.len() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    held.sort();
    expected.sort();
    assert_eq!(held, expected);
    Ok(())
}

async fn dbt_upload_sends_run_results_alone_when_there_is_no_manifest(
    server: &RealServer,
) -> TestResult {
    server.forget_sent();
    let rt = server.pipeline();
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("target");
    fs::create_dir_all(&target)?;
    fs::write(
        target.join("run_results.json"),
        json!({
            "elapsed_time": 1.5,
            "results": [{ "unique_id": "model.shop.orders", "status": "success" }],
        })
        .to_string(),
    )?;
    let target = target.display().to_string();
    let upload = |project: Option<&'static str>| -> Vec<String> {
        let mut line = vec![
            "dbt",
            "upload",
            "--target-path",
            &target,
            "--url",
            &server.url,
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        if let Some(name) = project {
            line.extend(["--project".to_string(), name.to_string()]);
        }
        line
    };

    // Run results alone name no project: OneUptime asks for one.
    let out = server.cli_with(&words(&upload(None)), &rt).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::GeneralError,
            "",
            "API error (400): Name the dbt project: send its manifest, or the project's name."
        )
    );
    // A project named with spaces around it is sent trimmed; one of spaces is not sent.
    let out = server.cli_with(&words(&upload(Some(" shop "))), &rt).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (CliExitCode::Success, "Uploaded dbt project shop.")
    );
    let out = server.cli_with(&words(&upload(Some("  "))), &rt).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");

    let bodies = server.bodies("POST", "/telemetry/dbt/v1/artifacts");
    assert_eq!(bodies.len(), 3);
    assert_eq!(
        bodies[0]["run_results"]["results"],
        json!([{ "unique_id": "model.shop.orders", "status": "success" }])
    );
    let projects: Vec<Option<&Value>> = bodies.iter().map(|body| body.get("project")).collect();
    assert_eq!(projects, [None, Some(&json!("shop")), None]);
    assert!(
        bodies.iter().all(|body| body.get("manifest").is_none()),
        "{bodies:?}"
    );
    let tokens: Vec<Option<String>> = server.sent().into_iter().map(|sent| sent.token).collect();
    assert_eq!(tokens, vec![Some(INGESTION_KEY.to_string()); 3]);
    server.forget_sent();

    // A manifest beside them names the project.
    fs::write(
        dir.path().join("target").join("manifest.json"),
        json!({ "metadata": { "project_name": "warehouse" }, "nodes": {} }).to_string(),
    )?;
    let out = server
        .cli_with(
            &[
                "dbt",
                "upload",
                "--target-path",
                &target,
                "--url",
                &server.url,
            ],
            &rt,
        )
        .await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str()),
        (CliExitCode::Success, "Uploaded dbt project warehouse."),
        "{out:?}"
    );
    // Files named with their flags, and what OneUptime made of them as JSON.
    let manifest = dir.path().join("m.json");
    let run_results = dir.path().join("r.json");
    fs::write(&manifest, r#"{"nodes":{}}"#)?;
    fs::write(&run_results, r#"{"results":[]}"#)?;
    let (manifest, run_results) = (
        manifest.display().to_string(),
        run_results.display().to_string(),
    );
    let out = server
        .cli_with(
            &[
                "dbt",
                "upload",
                "--manifest",
                &manifest,
                "--run-results",
                &run_results,
                "--project",
                "bi",
                "--json",
                "--url",
                &server.url,
            ],
            &rt,
        )
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        serde_json::from_str::<Value>(&out.stdout)?["projectName"],
        json!("bi")
    );
    let bodies = server.bodies("POST", "/telemetry/dbt/v1/artifacts");
    assert_eq!(bodies.len(), 2);
    assert_eq!(
        bodies[0]["manifest"]["metadata"],
        json!({ "project_name": "warehouse" })
    );
    // Each artifact trimmed to what Data Observability reads, as Node's buildDbtUpload trims it.
    assert_eq!(
        bodies[1],
        json!({
            "manifest": { "metadata": {}, "nodes": {}, "sources": {} },
            "run_results": { "args": {}, "metadata": {}, "results": [] },
            "project": "bi",
        })
    );
    Ok(())
}

/// `line` as the words a command line is given.
fn words(line: &[String]) -> Vec<&str> {
    line.iter().map(String::as_str).collect()
}

/// Writes `bytes` as the DWARF file of a bundle `<name>.dSYM` in `dir`; returns the bundle.
fn dsym_bundle(dir: &std::path::Path, name: &str, bytes: &[u8]) -> TestResult<String> {
    let bundle = dir.join(format!("{name}.dSYM"));
    let dwarf = bundle.join("Contents/Resources/DWARF");
    fs::create_dir_all(&dwarf)?;
    fs::write(dwarf.join(name), bytes)?;
    Ok(bundle.display().to_string())
}

/// What OneUptime keeps of each upload: `debugId binaryName architecture appName symbolCount`.
async fn stored_dsyms(server: &RealServer) -> TestResult<Vec<String>> {
    server
        .texts(
            r#"SELECT "debugId" || ' ' || "binaryName" || ' ' || "architecture" || ' ' || coalesce("appName", '-') || ' ' || "symbolCount"::text
               FROM "TelemetryDsym" WHERE "projectId" = $1::uuid ORDER BY "debugId""#,
            PROJECT_ID,
        )
        .await
}

/// REGRESSION: an upload sent a random debugId, "arch" for "architecture" and one made-up
/// symbol a file, so OneUptime named no frame by it and refused it. A stripped binary is left
/// out, saying so; and a refusal at the first attempt is OneUptime's message alone.
#[tokio::test(flavor = "multi_thread")]
async fn dsym_upload_sends_each_binarys_uuid_architecture_and_functions() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let binary = dsym_bundle(dir.path(), "MyApp", &MachO::app().build())?;
    let mut stripped = MachO::with_uuid(FRAMEWORK_UUID);
    stripped.symbols = None;
    let kit = dsym_bundle(dir.path(), "CartKit", &stripped.build())?;
    let mut rt = server.pipeline();
    let (live_stderr, live_lines) = LiveStderr::kept();
    rt.live_stderr = live_stderr;

    for app in ["MyApp-iOS", ""] {
        let out = server
            .cli_with(
                &[
                    "dsym",
                    "upload",
                    &binary,
                    "--app",
                    app,
                    "--url",
                    &server.url,
                ],
                &rt,
            )
            .await;
        assert_eq!(
            (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
            (
                CliExitCode::Success,
                format!("Uploaded 1 dSYM: MyApp (arm64, {APP_UUID}).").as_str(),
                ""
            )
        );
    }
    let file = json!({
        "debugId": APP_UUID,
        "architecture": "arm64",
        "binaryName": "MyApp",
        "symbols": "oneuptime-apple-symbols 1\n4100\n4000 main\n20 helper\n20 $s5MyApp4mainyyF",
    });
    assert_eq!(
        server.bodies("POST", "/dsyms/v1/upload"),
        [
            json!({ "appName": "MyApp-iOS", "symbolFiles": [file.clone()] }),
            // An empty --app is no app, as in Node.
            json!({ "symbolFiles": [file] }),
        ]
    );
    // The second upload replaced the first.
    assert_eq!(
        stored_dsyms(&server).await?,
        [format!("{APP_UUID} MyApp arm64 - 3")]
    );
    server.forget_sent();

    // A stripped binary beside the app is left out, saying so.
    let out = server
        .cli_with(
            &["dsym", "upload", &binary, &kit, "--url", &server.url],
            &rt,
        )
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        live_lines.lock().as_deref().cloned().unwrap_or_default(),
        [format!("Left out CartKit (arm64, {FRAMEWORK_UUID}), with no function symbols: a binary stripped before its dSYM is made leaves none.")]
    );
    let bodies = server.bodies("POST", "/dsyms/v1/upload");
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["symbolFiles"].as_array().map(Vec::len), Some(1));
    assert_eq!(bodies[0]["symbolFiles"][0]["binaryName"], json!("MyApp"));

    // Alone, a stripped binary is nothing to upload.
    let out = server
        .cli_with(&["dsym", "upload", &kit, "--url", &server.url], &rt)
        .await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (
            CliExitCode::GeneralError,
            format!("Error: There are no function symbols in CartKit (arm64, {FRAMEWORK_UUID}): a binary stripped before its dSYM is made leaves none.").as_str()
        )
    );
    assert_eq!(server.bodies("POST", "/dsyms/v1/upload").len(), 1);
    server.forget_sent();

    // Refused at once: what OneUptime said, and no second attempt.
    let wrong = server.runtime_with(&[(
        "ONEUPTIME_TELEMETRY_INGESTION_KEY",
        "6e000000-0000-4000-8000-0000000000ff",
    )]);
    let out = server
        .cli_with(&["dsym", "upload", &binary, "--url", &server.url], &wrong)
        .await;
    assert_eq!(out.exit_code, CliExitCode::AuthError, "{out:?}");
    assert!(
        out.stderr
            .starts_with("Authentication error: API error (401): Invalid ingestion token."),
        "{out:?}"
    );
    assert_eq!(server.bodies("POST", "/dsyms/v1/upload").len(), 1);
    assert_eq!(stored_dsyms(&server).await?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn data_checks_apply_summarises_a_reply_without_warnings_or_errors() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("checks.yaml");
    fs::write(&manifest, "checks: []\n")?;
    let manifest = manifest.display().to_string();
    let out = server.cli(&["data-checks", "apply", &manifest]).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::Success,
            "Applied: 0 to create, 0 to update, 0 to remove, 0 unchanged.",
            ""
        )
    );
    assert_eq!(
        server.bodies("POST", "/api/data-observability/checks/apply"),
        [json!({ "manifest": "checks: []\n", "isDryRun": false, "shouldPrune": false })]
    );
    Ok(())
}

/// The cloud account the costs are read of, and the connection it came by.
const ACCOUNT: &str = "e0000000-0000-4000-8000-000000000001";
const CONNECTION: &str = "e1000000-0000-4000-8000-000000000001";

/// Adds the account, and its costs: this month, EC2 and S3; last month, EC2.
async fn add_costs(server: &RealServer) -> TestResult {
    server
        .run_sql(&format!(
            r#"INSERT INTO "CloudConnection" (_id, version, "projectId", name, provider, secrets, config) VALUES
                 ('{CONNECTION}', 1, '{PROJECT_ID}', 'AWS organization', 'aws', '', '{{}}'::jsonb);
               INSERT INTO "CloudAccount" (_id, version, "projectId", name, "accountId", provider, "providerAccountName", "cloudConnectionId") VALUES
                 ('{ACCOUNT}', 1, '{PROJECT_ID}', 'Prod', '111111111111', 'aws', 'prod-workloads', '{CONNECTION}');"#
        ))
        .await?;
    let row = |day: &str, service: &str, resource: &str, cost: f64| {
        format!(
            "('{PROJECT_ID}', '{ACCOUNT}', '{CONNECTION}', 'aws', '111111111111', {day}, '{service}', 'us-east-1', '{resource}', {cost}, {cost}, {cost}, 'USD', {cost}, {cost}, {cost}, now(), generateUUIDv4(), now())"
        )
    };
    let rows = [
        row(
            "toStartOfMonth(now())",
            "Amazon Elastic Compute Cloud",
            "i-1",
            100.456,
        ),
        row(
            "toStartOfMonth(now())",
            "Amazon Simple Storage Service",
            "b-1",
            20.044,
        ),
        row(
            "toStartOfMonth(now()) - INTERVAL 1 MONTH",
            "Amazon Elastic Compute Cloud",
            "i-1",
            80.0,
        ),
    ];
    server
        .clickhouse()?
        .execute(&format!(
            "INSERT INTO CloudCostV1 (projectId, cloudAccountId, cloudConnectionId, provider, accountId, day, service, region, resourceId, cost, amortizedCost, netCost, currency, costInUsd, amortizedCostInUsd, netCostInUsd, readAt, _id, createdAt) VALUES {}",
            rows.join(", ")
        ))
        .await?;
    Ok(())
}

/// A number as JavaScript's `String(number)` writes these: whole ones without a fraction.
fn js_number(value: &Value) -> String {
    match value.as_f64() {
        Some(number) if number.fract() == 0.0 => format!("{number:.0}"),
        Some(number) => number.to_string(),
        None => value.to_string(),
    }
}

/// The line under a breakdown, as Node's CLI wrote it of OneUptime's answer.
fn total_line(answer: &Value) -> String {
    let before = if answer["previousTotal"].is_number() {
        format!(" (before: {})", js_number(&answer["previousTotal"]))
    } else {
        String::new()
    };
    format!(
        "{} to {}, {}: {} {}{before}",
        answer["start"].as_str().unwrap_or_default(),
        answer["lastDay"].as_str().unwrap_or_default(),
        answer["basis"].as_str().unwrap_or_default(),
        js_number(&answer["total"]),
        answer["currency"].as_str().unwrap_or_default(),
    )
}

/// Splits a breakdown's output into its rows (JSON) and the total line under them.
fn rows_and_total(out: &CliOutput) -> TestResult<(String, String)> {
    let (rows, total) = out
        .stdout
        .rsplit_once('\n')
        .ok_or("a breakdown prints its rows and a total")?;
    Ok((rows.to_string(), total.to_string()))
}

/// REGRESSION (#14472, finding 6): the breakdown sent `startDate` and `endDate` as null,
/// `accountIds`, `viewId` and `compare` the server does not read, and no `format`; and it
/// printed only `shares`, never the rest or the total. An export is the file OneUptime made.
async fn cloud_cost_breakdown_and_export_say_what_clickhouse_holds(
    server: &RealServer,
) -> TestResult {
    server.forget_sent();
    add_costs(server).await?;

    let shares = server.cli(&["cloud-cost", "breakdown"]).await;
    assert_eq!(shares.exit_code, CliExitCode::Success, "{shares:?}");
    let sent = server.bodies("POST", "/api/cloud-cost/breakdown");
    assert_eq!(
        sent,
        [json!({ "by": "service", "compareWithPrevious": true, "period": "this-month" })]
    );
    let (_, answer) = server
        .ask(
            reqwest::Method::POST,
            "/api/cloud-cost/breakdown",
            API_KEY,
            Some(sent[0].clone()),
        )
        .await?;
    let (rows, total) = rows_and_total(&shares)?;
    // `toBreakdownRows`, each row's keys in the order Node's CLI wrote them.
    assert_eq!(
        rows,
        [
            "[",
            "  {",
            "    \"name\": \"Amazon Elastic Compute Cloud\",",
            "    \"key\": \"Amazon Elastic Compute Cloud\",",
            "    \"amount\": 100.46,",
            "    \"previousAmount\": 80,",
            "    \"change\": \"25.6%\"",
            "  },",
            "  {",
            "    \"name\": \"Amazon Simple Storage Service\",",
            "    \"key\": \"Amazon Simple Storage Service\",",
            "    \"amount\": 20.04,",
            "    \"previousAmount\": 0,",
            "    \"change\": \"\"",
            "  }",
            "]",
        ]
        .join("\n")
    );
    assert_eq!(total, total_line(&answer));
    assert!(total.ends_with(": 120.5 USD (before: 80)"), "{total}");
    server.forget_sent();

    // Every flag, as the server reads it.
    let today = Utc::now().date_naive();
    let first = today.with_day(1).ok_or("the month's first day")?;
    let (start, end) = (first.to_string(), today.to_string());
    let items = server
        .cli(&[
            "cloud-cost",
            "breakdown",
            "--by",
            "account",
            "--start-date",
            &start,
            "--end-date",
            &end,
            "--account",
            ACCOUNT,
            "--currency",
            "USD",
            "--basis",
            "net",
            "--no-compare",
        ])
        .await;
    assert_eq!(items.exit_code, CliExitCode::Success, "{items:?}");
    let sent = server.bodies("POST", "/api/cloud-cost/breakdown");
    assert_eq!(
        sent,
        [json!({
            "by": "account",
            "compareWithPrevious": false,
            "startDate": start,
            "endDate": end,
            "cloudAccountIds": [ACCOUNT],
            "currency": "USD",
            "basis": "net",
        })]
    );
    let (_, answer) = server
        .ask(
            reqwest::Method::POST,
            "/api/cloud-cost/breakdown",
            API_KEY,
            Some(sent[0].clone()),
        )
        .await?;
    let (rows, total) = rows_and_total(&items)?;
    assert_eq!(
        rows,
        format!(
            "[\n  {{\n    \"name\": \"Prod\",\n    \"key\": \"{ACCOUNT}\",\n    \"amount\": 120.5\n  }}\n]"
        )
    );
    assert_eq!(total, total_line(&answer));
    assert_eq!(total, format!("{start} to {end}, net: 120.5 USD"));
    server.forget_sent();

    // A breakdown by a view's cost groups: each group's share of what ClickHouse holds, and
    // what no group takes. Compute takes EC2; S3 is in no group.
    let view = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6d";
    let compute = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6e";
    let ec2_rule = json!([{
        "conditions": [{
            "field": "service",
            "operator": "is",
            "values": ["Amazon Elastic Compute Cloud"],
        }],
    }]);
    server
        .run_sql(&format!(
            r#"INSERT INTO "CloudCostView" (_id, version, "projectId", name, "grouping") VALUES
                 ('{view}', 1, '{PROJECT_ID}', 'By workload', 'Rules');
               INSERT INTO "CloudCostGroup" (_id, version, "projectId", "cloudCostViewId", name, "order", rules, "isShared", "sharedSplit") VALUES
                 ('{compute}', 1, '{PROJECT_ID}', '{view}', 'Compute', 1, '{ec2_rule}'::jsonb, false, 'Proportional');"#
        ))
        .await?;
    let groups = server
        .cli(&["cloud-cost", "breakdown", "--by", "group", "--view", view])
        .await;
    assert_eq!(groups.exit_code, CliExitCode::Success, "{groups:?}");
    let sent = server.bodies("POST", "/api/cloud-cost/breakdown");
    assert_eq!(
        (&sent[0]["by"], &sent[0]["cloudCostViewId"]),
        (&json!("group"), &json!(view))
    );
    let (_, answer) = server
        .ask(
            reqwest::Method::POST,
            "/api/cloud-cost/breakdown",
            API_KEY,
            Some(sent[0].clone()),
        )
        .await?;
    let (rows, total) = rows_and_total(&groups)?;
    assert_eq!(
        rows,
        format!(
            "[\n  {{\n    \"name\": \"Compute\",\n    \"key\": \"{compute}\",\n    \"amount\": 100.46,\n    \"previousAmount\": 80,\n    \"change\": \"25.6%\"\n  }},\n  {{\n    \"name\": \"Unallocated\",\n    \"key\": \"not-in-group\",\n    \"amount\": 20.04,\n    \"previousAmount\": 0,\n    \"change\": \"\"\n  }}\n]"
        )
    );
    assert_eq!(total, total_line(&answer));
    server.forget_sent();

    // A view the project does not have: OneUptime's 404, and the CLI's exit for it.
    let missing_view = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6f";
    let missing = server
        .cli(&[
            "cloud-cost",
            "breakdown",
            "--by",
            "group",
            "--view",
            missing_view,
        ])
        .await;
    assert_eq!(missing.exit_code, CliExitCode::NotFound, "{missing:?}");
    assert!(
        missing
            .stderr
            .contains("API error (404): This cost view was not found."),
        "{missing:?}"
    );
    server.forget_sent();

    // As CSV, the file OneUptime wrote.
    let csv = server.cli(&["cloud-cost", "breakdown", "--csv"]).await;
    assert_eq!(csv.exit_code, CliExitCode::Success, "{csv:?}");
    let sent = server.bodies("POST", "/api/cloud-cost/breakdown");
    assert_eq!(sent[0]["format"], json!("csv"));
    let (_, written) = server
        .ask(
            reqwest::Method::POST,
            "/api/cloud-cost/breakdown",
            API_KEY,
            Some(sent[0].clone()),
        )
        .await?;
    let written = written.as_str().ok_or("a CSV")?;
    assert!(written.starts_with("\"service\",\"key\","), "{written}");
    assert_eq!(csv.stdout.trim_end(), written.trim_end());
    server.forget_sent();

    // The FOCUS export: on standard output, or to a file.
    let exported = server
        .cli(&["cloud-cost", "export", "--period", "this-month"])
        .await;
    assert_eq!(exported.exit_code, CliExitCode::Success, "{exported:?}");
    let sent = server.bodies("POST", "/api/cloud-cost/export");
    assert_eq!(sent, [json!({ "period": "this-month" })]);
    let (_, focus) = server
        .ask(
            reqwest::Method::POST,
            "/api/cloud-cost/export",
            API_KEY,
            Some(sent[0].clone()),
        )
        .await?;
    let focus = focus.as_str().ok_or("a FOCUS file")?.to_string();
    assert!(focus.starts_with("BilledCost,"), "{focus}");
    assert!(focus.contains("100.456"), "{focus}");
    assert_eq!(exported.stdout.trim_end(), focus.trim_end());
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("focus.csv");
    let file_text = file.display().to_string();
    let to_file = server
        .cli(&[
            "cloud-cost",
            "export",
            "--period",
            "this-month",
            "--file",
            &file_text,
            "--json",
        ])
        .await;
    assert_eq!(to_file.exit_code, CliExitCode::Success, "{to_file:?}");
    let written = fs::read_to_string(&file)?;
    assert_eq!(
        to_file.stdout,
        format!(
            "{{\n  \"file\": {},\n  \"focusVersion\": \"1.2\",\n  \"bytes\": {}\n}}",
            serde_json::to_string(&file_text)?,
            written.len()
        )
    );
    assert_eq!(written.trim_end(), focus.trim_end());
    let plain = server
        .cli(&[
            "cloud-cost",
            "export",
            "--period",
            "this-month",
            "--file",
            &file_text,
        ])
        .await;
    assert_eq!(
        plain.stdout,
        format!("Wrote the FOCUS 1.2 file to {file_text}.")
    );
    server.forget_sent();

    // A file it cannot write: said, after OneUptime answered.
    let out = server
        .cli(&["cloud-cost", "export", "--file", "no-such-dir/focus.csv"])
        .await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::GeneralError,
            "",
            "Error: Failed writing no-such-dir/focus.csv: No such file or directory (os error 2)"
        )
    );
    assert_eq!(server.bodies("POST", "/api/cloud-cost/export").len(), 1);
    server.forget_sent();

    // One date of two is refused before anything is sent.
    let one_date = server
        .cli(&["cloud-cost", "export", "--start-date", "2026-11-01"])
        .await;
    assert_eq!(one_date.exit_code, CliExitCode::GeneralError);
    assert!(one_date.stderr.starts_with(
        "Error: Give both --start-date and --end-date, such as --start-date 2026-11-01 --end-date 2026-11-30."
    ), "{one_date:?}");
    let one_date = server
        .cli(&["cloud-cost", "breakdown", "--start-date", "2026-01-01"])
        .await;
    assert_eq!(one_date.exit_code, CliExitCode::GeneralError);
    let one_date = server
        .cli(&["cloud-cost", "export", "--end-date", "2026-01-02"])
        .await;
    assert_eq!(one_date.exit_code, CliExitCode::GeneralError);
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // Node's cloud-cost is a resource too: its list reads the rows ClickHouse holds.
    let listed = server.cli(&["cloud-cost", "list", "-o", "json"]).await;
    assert_eq!(listed.exit_code, CliExitCode::Success, "{listed:?}");
    let rows: Value = serde_json::from_str(&listed.stdout)?;
    assert_eq!(rows.as_array().map(Vec::len), Some(3), "{rows}");
    assert_eq!(server.bodies("POST", "/api/cloud-cost/get-list").len(), 1);
    Ok(())
}
