//! A resource's commands against the real server (`list`, `get`, `create`, `update`,
//! `delete`, `count-by-group`, `add-note` and friendly IDs): what the CLI sent, what OneUptime
//! answered it, and what OneUptime keeps afterwards.

use crate::support::*;
use ou_cli::client::ApiClient;
use ou_cli::resources::{build_resource_catalog, default_select_for, find_resource};
use ou_cli::{CliExitCode, CliOutput};
use serde_json::{json, Value};
use std::fs;

/// What `oneuptime incident fields` points at after OneUptime refuses what a command sent.
const FIELDS_HINT: &str =
    "`oneuptime incident fields` lists every field, and the flag that sets it.";

/// A second team of the project, for people to be added to.
const SUPPORT_TEAM: &str = "c0000000-0000-4000-8000-000000000002";

/// The live incidents' IDs, as the database holds them.
const LIVE_INCIDENT_IDS: &str = r#"SELECT "_id"::text FROM "Incident" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "_id""#;

/// Asserts the command failed with `exit_code`, printing nothing on standard output and
/// exactly `stderr`.
fn assert_refused(out: &CliOutput, exit_code: CliExitCode, stderr: &str) {
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (exit_code, "", stderr),
        "{out:?}"
    );
}

/// What commander lets by, Node's commands take as they find it: operands past a
/// command's arguments; every word after a `--`, as an operand; an option's last value.
#[tokio::test(flavor = "multi_thread")]
async fn command_lines_commander_lets_by_run_as_node_runs_them() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    // The URL and key from the environment: after a `--`, flags are operands.
    let rt = server.runtime_with(&[
        ("ONEUPTIME_URL", server.url.as_str()),
        ("ONEUPTIME_API_KEY", API_KEY),
    ]);
    for argv in [
        vec!["incident", "get", INCIDENT_1, INCIDENT_2],
        vec!["incident", "list", "--", "--limit", "5"],
        vec!["--", "incident", "list", "--limit", "5"],
        vec!["incident", "list", "--limit", " 7 ", "--skip=2"],
        vec!["incident", "list", "--limit", "5", "--limit", "7"],
        vec!["incident", "list", "--query", "0", "--sort", "null"],
        vec!["incident", "list", "--query", "", "--fields", ""],
        // An option of the root program's, wherever it stands before a `--`.
        vec!["incident", "list", "--skip", "1", "-q"],
    ] {
        let out = server.cli_with(&argv, &rt).await;
        assert_eq!(
            (out.exit_code, out.stderr.as_str()),
            (CliExitCode::Success, ""),
            "{argv:?}"
        );
    }
    // A limit past what JavaScript reads exactly is sent as the number it reads, and
    // OneUptime says what it takes.
    let out = server
        .cli(&["incident", "list", "--limit", "99999999999999999999"])
        .await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        "API error (400): Limit should be less than 10000",
    );

    // `get` read the first operand alone.
    assert_eq!(
        server
            .sent()
            .iter()
            .filter(|sent| sent.path.ends_with("/get-item"))
            .map(|sent| sent.path.clone())
            .collect::<Vec<_>>(),
        [format!("/api/incident/{INCIDENT_1}/get-item")]
    );
    let pages: Vec<Value> = server
        .bodies("POST", "/api/incident/get-list")
        .iter()
        .map(|body| json!([body["query"], body["sort"], body["skip"], body["limit"]]))
        .collect();
    assert_eq!(
        pages,
        vec![
            json!([{}, {}, 0, 10]),
            json!([{}, {}, 0, 10]),
            json!([{}, {}, 2, 7]),
            json!([{}, {}, 0, 7]),
            json!([{}, {}, 0, 10]),
            json!([{}, {}, 0, 10]),
            json!([{}, {}, 1, 10]),
            json!([{}, {}, 0, 1e20]),
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn create_and_update_read_file_and_data_as_node_reads_them() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let file = |name: &str, text: &str| -> TestResult<String> {
        let path = dir.path().join(name);
        fs::write(&path, text)?;
        Ok(path.display().to_string())
    };
    let broken = file("broken.json", "{\"title\": x}")?;
    let lone_half = file("half.json", "{\"title\": \"\\ud83d\"}")?;
    let as_file = file("file.json", "{\"title\": \"From the file\"}")?;
    let list = file("list.json", "[{\"title\": \"First\"}, 7]")?;
    let folder = dir.path().display().to_string();
    let not_a_folder = format!("{as_file}/x.json");
    let too_long = "n".repeat(300);

    // Node's file system and JSON.parse errors, as Node throws them; nothing is sent.
    let cases: Vec<(Vec<&str>, String)> = vec![
        (
            vec!["create", "--file", "no-such-incident.json"],
            "Error: ENOENT: no such file or directory, open 'no-such-incident.json'".into(),
        ),
        (
            vec!["create", "--file", &folder],
            "Error: EISDIR: illegal operation on a directory, read".into(),
        ),
        (
            vec!["update", INCIDENT_1, "--file", &not_a_folder],
            format!("Error: ENOTDIR: not a directory, open '{not_a_folder}'"),
        ),
        (
            vec!["create", "--file", &too_long],
            format!("Error: ENAMETOOLONG: name too long, open '{too_long}'"),
        ),
        (
            vec!["create", "--file", &broken, "--data", "{\"title\":\"x\"}"],
            "Error: Unexpected token 'x', \"{\"title\": x}\" is not valid JSON".into(),
        ),
        (
            vec!["create", "--file", &lone_half],
            "Error: unexpected end of hex escape at line 1 column 18".into(),
        ),
        // Nothing to send: --data that spreads to nothing, or empty flags.
        (
            vec!["create", "--data", "5"],
            "Error: Give the new Incident's fields: with their flags (`oneuptime incident create --help` lists them), or as JSON with --data or --file.".into(),
        ),
        (
            vec!["update", INCIDENT_1, "--data", "null", "--file", ""],
            "Error: Give the fields to change: with their flags (`oneuptime incident update --help` lists them), or as JSON with --data or --file.".into(),
        ),
    ];
    for (tokens, stderr) in &cases {
        let mut argv = vec!["incident"];
        argv.extend(tokens.iter().copied());
        let out = server.cli(&argv).await;
        assert_refused(&out, CliExitCode::GeneralError, stderr);
    }
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // --file wins, and --data is not even read: OneUptime makes the incident of the file.
    let out = server
        .cli(&[
            "incident",
            "create",
            "--file",
            &as_file,
            "--data",
            "not json",
            "--incident-severity-id",
            INCIDENT_HIGH,
            "-q",
        ])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        server
            .texts(
                r#"SELECT "title" FROM "Incident" WHERE "_id" = $1::uuid"#,
                &out.stdout
            )
            .await?,
        ["From the file"]
    );

    // An array or a text is spread by index, as Node spreads it. No incident has such fields, so
    // OneUptime leaves them out, and makes the incident of the flags beside them.
    let severity = ["--incident-severity-id", INCIDENT_HIGH];
    let last_sent = || server.bodies("POST", "/api/incident").pop();
    let out = server
        .cli(
            &[
                &["incident", "create", "--file", list.as_str()],
                &severity[..],
            ]
            .concat(),
        )
        .await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        &format!(
            "API error (400): title is required. Fill in Title, then try again.\n{FIELDS_HINT}"
        ),
    );
    assert_eq!(
        last_sent().map(|body| body["data"].clone()),
        Some(json!({ "0": { "title": "First" }, "1": 7, "incidentSeverityId": INCIDENT_HIGH }))
    );
    let from_text = [
        "incident", "create", "--data", "\"ab\"", "--title", "T", "-q",
    ];
    let out = server.cli(&[&from_text[..], &severity[..]].concat()).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        last_sent().map(|body| body["data"].clone()),
        Some(json!({ "0": "a", "1": "b", "title": "T", "incidentSeverityId": INCIDENT_HIGH }))
    );
    assert_eq!(
        server
            .texts(
                r#"SELECT "title" FROM "Incident" WHERE "_id" = $1::uuid"#,
                &out.stdout
            )
            .await?,
        ["T"]
    );
    Ok(())
}

/// `selectFor` reads an empty --fields as none: get and list then ask for every field.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_fields_flag_asks_for_every_field() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let catalog = build_resource_catalog();
    let incident = find_resource(&catalog, "incident").ok_or("the catalog has incidents")?;
    let item_path = format!("/api/incident/{INCIDENT_1}/get-item");
    for (argv, path) in [
        (
            vec!["incident", "get", INCIDENT_1, "--fields", "", "-o", "json"],
            item_path.as_str(),
        ),
        (
            vec!["incident", "list", "--fields", "", "-o", "json"],
            "/api/incident/get-list",
        ),
    ] {
        let out = server.cli(&argv).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
        assert_eq!(
            server
                .bodies("POST", path)
                .first()
                .map(|body| &body["select"]),
            Some(&default_select_for(incident))
        );
    }
    let out = server
        .cli(&["incident", "get", INCIDENT_1, "--fields", " , "])
        .await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        "Error: --fields takes field names separated by commas. `oneuptime incident fields` lists them.",
    );
    Ok(())
}

/// People named by email address on a create, as Node's `resolvePeople` resolved them:
/// found, invited, given twice, missing, a list, and a lookup the key may not make.
#[tokio::test(flavor = "multi_thread")]
async fn people_named_by_email_are_resolved_as_node_resolves_them() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    server
        .run_sql(&format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{SUPPORT_TEAM}', 1, '{PROJECT_ID}', 'Support', 'support')"#
        ))
        .await?;
    let reads_incidents = "5e000000-0000-4000-8000-0000000000d1";
    server
        .add_api_key(reads_incidents, &["ReadProjectIncident"])
        .await?;
    let team = format!(r#"{{"teamId":"{SUPPORT_TEAM}"}}"#);
    let listed = format!(r#"{{"teamId":"{SUPPORT_TEAM}","userEmail":[""," b@x.com"]}}"#);
    let both = format!(r#"{{"teamId":"{SUPPORT_TEAM}","userId":"{ADA_ID}"}}"#);
    // A command line, as whom, and what it fails with, if it fails.
    type Run<'a> = (Vec<&'a str>, &'a str, Option<(String, CliExitCode)>);
    let runs: Vec<Run> = vec![
        (
            vec!["team-member", "create", "--data", &team, "--user-email", " Ada@Example.com "],
            API_KEY,
            None,
        ),
        (
            vec!["team-member", "create", "--data", &team, "--user-email", "Eve@Example.com"],
            API_KEY,
            None,
        ),
        (
            vec!["team-member", "create", "--data", &team, "--user-email", "  "],
            API_KEY,
            Some(("Error: --user-email needs an email address.".into(), CliExitCode::GeneralError)),
        ),
        (vec!["team-member", "create", "--data", &listed], API_KEY, None),
        (
            vec!["team-member", "create", "--data", &both, "--user-email", "a@x.com"],
            API_KEY,
            Some((
                "Error: Give --user-id or --user-email, not both: each names the same person.".into(),
                CliExitCode::GeneralError,
            )),
        ),
        (
            vec![
                "incident-owner-rule",
                "create",
                "--data",
                r#"{"name":"R"}"#,
                "--owner-user-emails",
                "ada@example.com, BOB@example.com",
            ],
            API_KEY,
            None,
        ),
        (
            vec!["incident-owner-rule", "create", "--data", r#"{"name":"R","ownerUserEmails":"c@x.com"}"#],
            API_KEY,
            Some((
                "Error: No one in this project, or invited to it, has the email address c@x.com. Invite them with `oneuptime team-member create --team-id <team-id> --user-email c@x.com`, or, if they changed their address in OneUptime, use the new one.".into(),
                CliExitCode::GeneralError,
            )),
        ),
        // No one named: sent as no owners, which OneUptime refuses.
        (
            vec!["incident-owner-rule", "create", "--data", r#"{"name":"S","ownerUserEmails":[]}"#],
            API_KEY,
            Some((
                "API error (400): This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, a team in Creator's Teams, or turn on an Inherit Owners switch.\n`oneuptime incident-owner-rule fields` lists every field, and the flag that sets it.".into(),
                CliExitCode::GeneralError,
            )),
        ),
        (
            vec!["incident-owner-rule", "create", "--data", r#"{"ownerUsers":[],"ownerUserEmails":["a@x.com"]}"#],
            API_KEY,
            Some((
                "Error: Give --owner-users or --owner-user-emails, not both: each names the same people.".into(),
                CliExitCode::GeneralError,
            )),
        ),
        (
            vec!["team-member", "create", "--data", &team, "--user-email", "bob@example.com"],
            reads_incidents,
            Some((
                "The CLI finds bob@example.com among this project's members and invitees, and could not: API error (422): A user session is required to read Team Member. It reads them as the project's team members, so the key needs a permission that may read those, such as Project Member, Project Admin or Read Teams. Or name the person by user ID instead.".into(),
                CliExitCode::GeneralError,
            )),
        ),
    ];
    for (tokens, key, refusal) in runs {
        let out = server.cli_as(key, &tokens).await;
        match refusal {
            Some((stderr, exit_code)) => assert_refused(&out, exit_code, &stderr),
            None => assert_eq!(out.exit_code, CliExitCode::Success, "{tokens:?}: {out:?}"),
        }
    }

    let lookups: Vec<Value> = server
        .bodies("POST", "/api/team-member/get-list")
        .iter()
        .map(|body| body["query"]["user"]["email"].clone())
        .collect();
    assert_eq!(
        lookups,
        [
            "ada@example.com",
            "eve@example.com",
            "b@x.com",
            "ada@example.com",
            "bob@example.com",
            "c@x.com",
            "bob@example.com",
        ]
    );
    assert_eq!(
        server.bodies("POST", "/api/team-member"),
        [
            json!({ "data": { "teamId": SUPPORT_TEAM, "userId": ADA_ID } }),
            json!({ "data": { "teamId": SUPPORT_TEAM }, "miscDataProps": { "email": "eve@example.com" } }),
            json!({ "data": { "teamId": SUPPORT_TEAM }, "miscDataProps": { "email": "b@x.com" } }),
        ]
    );
    assert_eq!(
        server.bodies("POST", "/api/incident-owner-rule"),
        [
            json!({ "data": { "name": "R", "ownerUsers": [{ "_id": ADA_ID }, { "_id": BOB_ID }] } }),
            json!({ "data": { "name": "S", "ownerUsers": [] } }),
        ]
    );
    // Ada joined the team; Eve and b@x.com were invited to it.
    assert_eq!(
        server
            .texts(
                r#"SELECT coalesce(u."email", '?') FROM "TeamMember" m JOIN "User" u ON u."_id" = m."userId"
                   WHERE m."teamId" = $1::uuid AND m."deletedAt" IS NULL ORDER BY u."email""#,
                SUPPORT_TEAM
            )
            .await?,
        ["ada@example.com", "b@x.com", "eve@example.com"]
    );
    Ok(())
}

/// A key that may not read a column the list asks for by default: the CLI asks again without
/// it, once, for every page, and says what it left out.
#[tokio::test(flavor = "multi_thread")]
async fn list_and_get_leave_out_a_column_the_key_may_not_read() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let member_key = "5e000000-0000-4000-8000-0000000000d2";
    server.add_api_key(member_key, &["ProjectMember"]).await?;
    let left_out = "Left out fields this API key may not read: invitationAcceptedAt.";

    let out = server
        .cli_as(
            member_key,
            &[
                "team-member",
                "list",
                "--fields",
                "_id,userId",
                "-o",
                "json",
            ],
        )
        .await;
    // A field chosen with --fields is never left out: there is nothing to leave out here.
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (CliExitCode::Success, "")
    );
    server.forget_sent();

    let out = server
        .cli_as(member_key, &["team-member", "list", "-o", "json"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(out.stderr, left_out);
    let rows: Value = serde_json::from_str(&out.stdout)?;
    let ids: Vec<&str> = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["_id"].as_str())
        .collect();
    assert_eq!(ids.len(), 2, "{rows}");
    assert!(
        ids.contains(&ADA_MEMBERSHIP) && ids.contains(&BOB_MEMBERSHIP),
        "{rows}"
    );
    let bodies = server.bodies("POST", "/api/team-member/get-list");
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["select"]["invitationAcceptedAt"], json!(true));
    assert_eq!(bodies[1]["select"].get("invitationAcceptedAt"), None);
    server.forget_sent();

    let out = server
        .cli_as(
            member_key,
            &["team-member", "get", ADA_MEMBERSHIP, "-o", "json"],
        )
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(out.stderr, left_out);
    let member: Value = serde_json::from_str(&out.stdout)?;
    assert_eq!(member["_id"], json!(ADA_MEMBERSHIP));
    let path = format!("/api/team-member/{ADA_MEMBERSHIP}/get-item");
    let bodies = server.bodies("POST", &path);
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["select"]["invitationAcceptedAt"], json!(true));
    assert_eq!(bodies[1]["select"].get("invitationAcceptedAt"), None);
    Ok(())
}

/// A drop filter that takes what others read is saved as it was asked for, and OneUptime's answer
/// says what it takes, in the header that the Terraform provider shows as a warning too (#18680).
#[tokio::test(flavor = "multi_thread")]
async fn a_drop_filter_that_takes_what_a_monitor_reads_is_saved_with_a_warning() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let status = "d0000000-0000-4000-8000-000000000001";
    let reads_errors = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "id": "d1000000-0000-4000-8000-000000000001",
                "logMonitor": { "severityTexts": ["Error"] },
            },
        }] },
    });
    server
        .run_sql(&format!(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
                 VALUES ('{status}', 1, '{PROJECT_ID}', 'Operational', 'operational', '#2ecc71', 1, true, false);
               INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
                 VALUES (1, '{PROJECT_ID}', 'Checkout errors', 'checkout-errors', 'Logs', '{status}', '{reads_errors}')"#
        ))
        .await?;
    let warning = "1 monitor read logs this filter drops. Ask POST /api/telemetry/logs/drop-filter-impact with the filter for which.";
    let filter = |query: &str, is_enabled: bool| json!({ "name": "Cheaper logs", "filterQuery": query, "action": "drop", "isEnabled": is_enabled });
    let errors = "severityText = 'Error'";

    let client = ApiClient::new(&server.url, API_KEY)?;
    let made = client.create("/log-drop-filter", filter(errors, true), None);
    assert_eq!(made.await?.write_warning.as_deref(), Some(warning));

    // Nobody reads its debug lines, and a filter that is off takes nothing.
    for (filter, said) in [
        (filter(errors, true), warning),
        (filter("severityText = 'Debug'", true), ""),
        (filter(errors, false), ""),
    ] {
        let data = filter.to_string();
        let create = ["log-drop-filter", "create", "--data", &data, "-q"];
        let made = server.cli(&create).await;
        assert_eq!(made.exit_code, CliExitCode::Success, "{made:?}");
        assert_eq!(made.stderr, said, "{data}");
        // Turned on, it takes what it matches.
        let id = made.stdout.trim();
        let turn_on = json!({ "isEnabled": true }).to_string();
        let update = ["log-drop-filter", "update", id, "--data", &turn_on];
        let turned_on = server.cli(&update).await;
        assert_eq!(turned_on.exit_code, CliExitCode::Success, "{turned_on:?}");
        let takes_errors = data.contains("Error");
        assert_eq!(turned_on.stderr, if takes_errors { warning } else { "" });
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn list_all_pages_until_a_short_page() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    // 150 people more in the team: 152 members, a full page and a short one.
    server
        .run_sql(&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name", "isEmailVerified", "isMasterAdmin")
                 SELECT ('c3000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 1,
                        'person' || n || '@example.com', 'person-' || n, 'Person ' || n, true, false
                 FROM generate_series(1, 150) AS n;
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                 SELECT 1, '{PROJECT_ID}', '{TEAM_ID}', ('c3000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, true
                 FROM generate_series(1, 150) AS n;"#
        ))
        .await?;
    let member_key = "5e000000-0000-4000-8000-0000000000d3";
    server.add_api_key(member_key, &["ProjectMember"]).await?;

    let out = server
        .cli_as(member_key, &["team-member", "list", "--all", "-q"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    let mut ids: Vec<String> = out.stdout.lines().map(str::to_string).collect();
    ids.sort();
    let held = server
        .texts(
            r#"SELECT "_id"::text FROM "TeamMember" WHERE "projectId" = $1::uuid ORDER BY "_id""#,
            PROJECT_ID,
        )
        .await?;
    assert_eq!(ids.len(), 152);
    assert_eq!(ids, held);
    // As in Node's listAll, each page asks for every field again: each is refused the
    // column, asked again without it, and says so.
    let note = "Left out fields this API key may not read: invitationAcceptedAt.";
    assert_eq!(out.stderr, format!("{note}\n{note}"));
    let pages: Vec<Value> = server
        .bodies("POST", "/api/team-member/get-list")
        .iter()
        .map(|body| json!([body["skip"], body["limit"]]))
        .collect();
    assert_eq!(
        pages,
        [
            json!([0, 100]),
            json!([0, 100]),
            json!([100, 100]),
            json!([100, 100])
        ]
    );
    Ok(())
}

/// Missing records point at `list`; an ID that is not one is OneUptime's refusal.
#[tokio::test(flavor = "multi_thread")]
async fn get_and_delete_of_a_missing_record_point_at_list() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let gone = "a2000000-0000-4000-8000-0000000000ff";
    let not_found = "Not found: API error (404): Incident not found.\n`oneuptime incident list` shows the ones this key may read.";
    let out = server.cli(&["incident", "get", gone]).await;
    assert_refused(&out, CliExitCode::NotFound, not_found);
    let out = server.cli(&["incident", "delete", gone, "--force"]).await;
    assert_refused(&out, CliExitCode::NotFound, not_found);
    let out = server.cli(&["incident", "get", "gone"]).await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        "API error (400): Invalid UUID \"gone\". Expected a UUID such as 550e8400-e29b-41d4-a716-446655440000.",
    );
    assert_eq!(
        server
            .sent()
            .iter()
            .map(|sent| format!("{} {}", sent.method, sent.path))
            .collect::<Vec<_>>(),
        [
            format!("POST /api/incident/{gone}/get-item"),
            format!("DELETE /api/incident/{gone}/"),
            "POST /api/incident/gone/get-item".to_string(),
        ]
    );
    Ok(())
}

/// Creates and updates: email flags become user IDs, an unknown address sends nothing, and
/// what OneUptime refuses or leaves out is said.
#[tokio::test(flavor = "multi_thread")]
async fn create_and_update_turn_email_flags_into_user_ids() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    // A day a week from now: OneUptime changes nothing of an override that has ended.
    let day = chrono::Utc::now().date_naive() + chrono::Days::new(7);
    let starts_at = format!("{day}T00:00:00.000Z");
    let ends_at = format!("{}T00:00:00.000Z", day + chrono::Days::new(1));
    let out = server
        .cli(&[
            "user-override",
            "create",
            "--override-user-email",
            "ADA@example.com",
            "--route-alerts-to-user-email",
            "bob@example.com",
            "--starts-at",
            &starts_at,
            "--ends-at",
            &ends_at,
            "-o",
            "json",
        ])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(out.stderr, "");
    let created: Value = serde_json::from_str(&out.stdout)?;
    let id = created["_id"]
        .as_str()
        .ok_or("the new override's ID")?
        .to_string();
    assert_eq!(
        server.bodies("POST", "/api/on-call-duty-policy-user-override"),
        [json!({ "data": {
            "overrideUserId": ADA_ID,
            "routeAlertsToUserId": BOB_ID,
            "startsAt": starts_at,
            "endsAt": ends_at,
        } })]
    );
    const PEOPLE: &str = r#"SELECT "overrideUserId"::text || ' ' || "routeAlertsToUserId"::text
        FROM "OnCallDutyPolicyUserOverride" WHERE "_id" = $1::uuid"#;
    assert_eq!(
        server.texts(PEOPLE, &id).await?,
        [format!("{ADA_ID} {BOB_ID}")]
    );

    // An address no one in the project has: nothing is sent.
    let out = server
        .cli(&[
            "user-override",
            "create",
            "--override-user-email",
            "eve@example.com",
        ])
        .await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        "Error: No one in this project, or invited to it, has the email address eve@example.com. Invite them with `oneuptime team-member create --team-id <team-id> --user-email eve@example.com`, or, if they changed their address in OneUptime, use the new one.",
    );
    assert_eq!(
        server
            .bodies("POST", "/api/on-call-duty-policy-user-override")
            .len(),
        1
    );

    // An update: the address becomes the ID, and nothing else is said. Who is away stays (an
    // update can't change it, as in Node); Cy, whom the team has taken on since, covers now.
    const CY_ID: &str = "c1000000-0000-4000-8000-000000000003";
    server
        .run_sql(&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name", "isEmailVerified", "isMasterAdmin")
                 VALUES ('{CY_ID}', 1, 'cy@example.com', 'cy', 'Cy', true, false);
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                 VALUES (1, '{PROJECT_ID}', '{TEAM_ID}', '{CY_ID}', true);"#
        ))
        .await?;
    let out = server
        .cli(&[
            "user-override",
            "update",
            &id,
            "--route-alerts-to-user-email",
            "cy@example.com",
        ])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(out.stderr, "");
    let updates = format!("/api/on-call-duty-policy-user-override/{id}/");
    assert_eq!(
        server.bodies("PUT", &updates),
        [json!({ "data": { "routeAlertsToUserId": CY_ID } })]
    );
    assert_eq!(
        server.texts(PEOPLE, &id).await?,
        [format!("{ADA_ID} {CY_ID}")]
    );

    // Ada named to cover for herself: her address becomes her ID too, OneUptime refuses it as
    // Node did, the CLI says so, and the override is left as it was.
    let out = server
        .cli(&[
            "user-override",
            "update",
            &id,
            "--route-alerts-to-user-email",
            "ada@example.com",
        ])
        .await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        "API error (400): The person who is away cannot cover for themselves. Pick someone else to cover, or nobody, to skip them in the rotation.\n`oneuptime user-override fields` lists every field, and the flag that sets it.",
    );
    assert_eq!(
        server.bodies("PUT", &updates).last(),
        Some(&json!({ "data": { "routeAlertsToUserId": ADA_ID } }))
    );
    assert_eq!(
        server.texts(PEOPLE, &id).await?,
        [format!("{ADA_ID} {CY_ID}")]
    );
    Ok(())
}

/// What OneUptime refuses a create or an update, and the fields it leaves out of a create.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_server_refuses_or_leaves_out_points_at_fields() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server
        .cli(&[
            "incident",
            "create",
            "--data",
            "{\"description\":\"Disk at 99%\"}",
        ])
        .await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        &format!("API error (400): incidentSeverityId is required. Fill in Incident Severity ID, then try again.\n{FIELDS_HINT}"),
    );

    let out = server
        .cli(&[
            "incident",
            "update",
            INCIDENT_1,
            "--data",
            "{\"incidentSeverityId\":\"nope\"}",
        ])
        .await;
    assert_refused(
        &out,
        CliExitCode::GeneralError,
        &format!("API error (400): This incident references records that are not in this project: Incident Severity \"nope\". Please pick values from this project and try again.\n{FIELDS_HINT}"),
    );

    let out = server
        .cli(&[
            "incident",
            "create",
            "--data",
            "{\"title\":\"Disk full\",\"slug\":\"mine\"}",
            "--incident-severity-id",
            INCIDENT_HIGH,
            "-o",
            "json",
        ])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stderr,
        "OneUptime left out slug: only OneUptime writes it, so the new record has OneUptime's value."
    );
    let created: Value = serde_json::from_str(&out.stdout)?;
    assert_eq!(created["title"], json!("Disk full"));
    let id = created["_id"].as_str().ok_or("the new incident's ID")?;
    let slugs = server
        .texts(
            r#"SELECT "slug" FROM "Incident" WHERE "_id" = $1::uuid"#,
            id,
        )
        .await?;
    assert_eq!(slugs.len(), 1);
    assert_ne!(slugs[0], "mine");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn quiet_update_prints_the_id() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server
        .cli(&[
            "incident",
            "update",
            INCIDENT_1,
            "--data",
            "{\"title\":\"Disk full\"}",
            "-q",
        ])
        .await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (CliExitCode::Success, INCIDENT_1, "")
    );
    assert_eq!(
        server.bodies("PUT", &format!("/api/incident/{INCIDENT_1}/")),
        [json!({ "data": { "title": "Disk full" } })]
    );
    assert_eq!(
        server
            .texts(
                r#"SELECT "title" FROM "Incident" WHERE "_id" = $1::uuid"#,
                INCIDENT_1
            )
            .await?,
        ["Disk full"]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_reports_the_deleted_record() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server
        .cli(&["incident", "delete", INCIDENT_1, "--force"])
        .await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::Success,
            format!("Incident {INCIDENT_1} deleted successfully.").as_str(),
            ""
        )
    );
    let quiet = server
        .cli(&["incident", "delete", INCIDENT_2, "--yes", "-q"])
        .await;
    assert_eq!(
        (quiet.exit_code, quiet.stdout.as_str()),
        (CliExitCode::Success, INCIDENT_2)
    );
    // Only custom roles send delete choices.
    assert_eq!(
        server
            .sent()
            .iter()
            .map(|sent| (sent.method.clone(), sent.path.clone(), sent.body.clone()))
            .collect::<Vec<_>>(),
        [
            (
                "DELETE".to_string(),
                format!("/api/incident/{INCIDENT_1}/"),
                Value::Null
            ),
            (
                "DELETE".to_string(),
                format!("/api/incident/{INCIDENT_2}/"),
                Value::Null
            ),
        ]
    );
    assert_eq!(
        server.texts(LIVE_INCIDENT_IDS, PROJECT_ID).await?,
        [INCIDENT_3]
    );
    Ok(())
}

/// A custom role's delete sends the role its workflows run as from then on.
#[tokio::test(flavor = "multi_thread")]
async fn custom_role_delete_sends_the_replacement_role() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let deleted = "6b0e4a5c-1d2e-4f3a-8b9c-0d1e2f3a4b5c";
    let replacement = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6d";
    let workflow = "8d2a6c7e-3f4a-4b5c-8d9e-2f3a4b5c6d7e";
    server
        .run_sql(&format!(
            r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES
                 ('{deleted}', 1, '{PROJECT_ID}', 'Responders', 'responders'),
                 ('{replacement}', 1, '{PROJECT_ID}', 'Owners', 'owners');
               INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "runAs", "runAsCustomRoleId")
                 VALUES ('{workflow}', 1, '{PROJECT_ID}', 'Nightly Release', 'nightly-release', 'CustomRole', '{deleted}')"#
        ))
        .await?;

    // A workflow runs as the role: OneUptime refuses a delete that does not say what it runs
    // as from then on, and the CLI says how to.
    let refused = server
        .cli(&["custom-role", "delete", deleted, "--force"])
        .await;
    assert_eq!(refused.exit_code, CliExitCode::GeneralError, "{refused:?}");
    assert!(
        refused.stderr.contains(
            "The workflow \"Nightly Release\" runs as the custom role \"Responders\". Deleting the role would stop it"
        ) && refused.stderr.ends_with(
            "\nPass --workflows-run-as Default or --workflows-run-as CustomRole --workflows-run-as-custom-role-id <id>."
        ),
        "{refused:?}"
    );

    let out = server
        .cli(&[
            "custom-role",
            "delete",
            deleted,
            "--workflows-run-as",
            "CustomRole",
            "--workflows-run-as-custom-role-id",
            replacement,
            "--force",
        ])
        .await;
    assert_eq!(
        server.bodies("DELETE", &format!("/api/custom-role/{deleted}/")),
        [
            Value::Null,
            json!({
                "miscDataProps": {
                    "workflowsRunAs": "CustomRole",
                    "workflowsRunAsCustomRoleId": replacement,
                }
            })
        ]
    );
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::Success,
            format!("Custom Role {deleted} deleted successfully.").as_str(),
            ""
        )
    );
    assert!(server
        .texts(
            r#"SELECT "_id"::text FROM "CustomRole" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
            deleted
        )
        .await?
        .is_empty());
    // The workflow runs as the replacement now.
    assert_eq!(
        server
            .texts(
                r#"SELECT "runAs" || ' ' || coalesce("runAsCustomRoleId"::text, '-') FROM "Workflow" WHERE "_id" = $1::uuid"#,
                workflow
            )
            .await?,
        [format!("CustomRole {replacement}")]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn count_by_group_sends_the_query_and_prints_groups() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server
        .cli(&[
            "incident",
            "count-by-group",
            "--group-by",
            "currentIncidentStateId",
            "--query",
            "{\"title\":\"Checkout is down\"}",
            "-o",
            "json",
        ])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    // The answer whole, as the server wrote it: its groups' values before their counts.
    let answered = server.answers("POST", "/api/incident/count-by-group");
    assert_eq!(
        out.stdout,
        pretty_json(answered.first().ok_or("the incidents were counted")?)
    );
    assert_eq!(
        serde_json::from_str::<Value>(&out.stdout)?,
        json!({
            "groups": [{ "count": 1, "values": { "currentIncidentStateId": INCIDENT_IDENTIFIED } }],
            "hasMore": false,
        })
    );
    // Not truncated, so no warning.
    assert_eq!(out.stderr, "");
    assert_eq!(
        server.bodies("POST", "/api/incident/count-by-group"),
        [json!({
            "query": { "title": "Checkout is down" },
            "groupBy": ["currentIncidentStateId"],
        })]
    );

    // A table of the groups: each group's values in the order --group-by names their fields,
    // then its count (`toCountByGroupRows`).
    let table = server
        .cli(&[
            "incident",
            "count-by-group",
            "--group-by",
            "incidentSeverityId,currentIncidentStateId",
            "--query",
            "{\"title\":\"Checkout is down\"}",
            "-o",
            "table",
        ])
        .await;
    assert_eq!(
        (table.exit_code, table.stderr.as_str()),
        (CliExitCode::Success, ""),
        "{table:?}"
    );
    assert_eq!(
        table.stdout,
        [
            "┌──────────────────────────────────────┬──────────────────────────────────────┬───────┐",
            "│ incidentSeverityId                   │ currentIncidentStateId               │ count │",
            "├──────────────────────────────────────┼──────────────────────────────────────┼───────┤",
            &format!("│ {INCIDENT_HIGH} │ {INCIDENT_IDENTIFIED} │ 1     │"),
            "└──────────────────────────────────────┴──────────────────────────────────────┴───────┘",
        ]
        .join("\n")
    );
    server.forget_sent();

    // A field that cannot be grouped by is refused with Node's message before any request.
    let bad = server
        .cli(&["incident", "count-by-group", "--group-by", "title"])
        .await;
    assert_eq!(bad.exit_code, CliExitCode::GeneralError);
    assert!(
        bad.stderr
            .contains("incident can't be counted by \"title\". Group by one of these:"),
        "{bad:?}"
    );
    // team-member update has no --user-email (a create's flag).
    let update = server
        .cli(&[
            "team-member",
            "update",
            ADA_MEMBERSHIP,
            "--user-email",
            "a@example.com",
        ])
        .await;
    assert_eq!(update.exit_code, CliExitCode::GeneralError);
    assert!(
        update.stderr.contains("unknown option '--user-email'"),
        "{update:?}"
    );
    // Neither refusal sent anything.
    assert!(server.sent().is_empty(), "{:?}", server.sent());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn add_note_defaults_to_an_internal_note() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let text = server
        .cli(&[
            "incident",
            "add-note",
            INCIDENT_1,
            "--note",
            "  Rolled back  ",
        ])
        .await;
    assert_eq!(
        (text.exit_code, text.stdout.as_str(), text.stderr.as_str()),
        (
            CliExitCode::Success,
            format!("Added the note to Incident {INCIDENT_1}. Only the people who can see the Incident can read it.").as_str(),
            ""
        )
    );
    let structured = server
        .cli(&[
            "incident", "add-note", INCIDENT_1, "--note", "Paged", "--json",
        ])
        .await;
    assert_eq!(structured.exit_code, CliExitCode::Success, "{structured:?}");
    let paged = server
        .texts(
            r#"SELECT "_id"::text FROM "IncidentInternalNote" WHERE "incidentId" = $1::uuid AND "note" = 'Paged'"#,
            INCIDENT_1,
        )
        .await?;
    let [note] = paged.as_slice() else {
        return Err(format!("one note says Paged: {paged:?}").into());
    };
    // `AddedNote`, its keys in the order Node's CLI wrote them.
    assert_eq!(
        structured.stdout,
        format!(
            "{{\n  \"_id\": \"{note}\",\n  \"recordId\": \"{INCIDENT_1}\",\n  \"visibility\": \"internal\"\n}}"
        )
    );
    assert_eq!(
        server.bodies("POST", "/api/incident-internal-note"),
        [
            // Node sends the note as given.
            json!({ "data": { "incidentId": INCIDENT_1, "note": "  Rolled back  " } }),
            json!({ "data": { "incidentId": INCIDENT_1, "note": "Paged" } }),
        ]
    );
    Ok(())
}

/// `resolveRecordId`'s refusals, the queries it sends, and a UUID taken as it is: the results
/// Node's own resolveRecordId gave, against the incidents the server holds.
#[tokio::test(flavor = "multi_thread")]
async fn friendly_ids_are_resolved_and_refused_as_node_does() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let not_found = |id: &str| {
        format!(
            "Error: No Incident found with ID \"{id}\". Run `oneuptime incident list` to see available records."
        )
    };
    let not_valid = |id: &str| {
        format!(
            "Error: \"{id}\" is not a valid ID. Pass a UUID (like 6f1c2a40-3b1e-4c55-9a0b-3e2f8d7c1a11) or friendly ID (like INC-18): `oneuptime incident list` shows them."
        )
    };
    let huge = "9".repeat(400);
    let mut refusals = vec![
        ("INC-99", not_found("INC-99")),
        (" inc-99 ", not_found("inc-99")),
        ("#007", not_found("#007")),
        // Past what JavaScript reads exactly, the number Node sends: OneUptime refuses it.
        (
            "18446744073709551616",
            "API error (400): incidentNumber is too large a number.".to_string(),
        ),
    ];
    for id in [
        "#0",
        "0",
        "INC_18",
        " x ",
        "A-1-2",
        &huge,
        "\u{ff11}\u{ff18}",
    ] {
        refusals.push((id, not_valid(id)));
    }
    for (id, stderr) in &refusals {
        let out = server.cli(&["incident", "acknowledge", id]).await;
        assert_refused(&out, CliExitCode::GeneralError, stderr);
    }
    let lookups = server.bodies("POST", "/api/incident/get-list");
    assert_eq!(
        lookups.first(),
        Some(&json!({
            "query": { "incidentNumberWithPrefix": "INC-99" },
            "select": { "_id": true },
            "skip": 0,
            "limit": 1,
            "sort": {}
        }))
    );
    let queries: Vec<&Value> = lookups.iter().map(|body| &body["query"]).collect();
    assert_eq!(
        queries,
        [
            &json!({ "incidentNumberWithPrefix": "INC-99" }),
            &json!({ "incidentNumberWithPrefix": "INC-99" }),
            &json!({ "incidentNumber": 7 }),
            &json!({ "incidentNumber": 18_446_744_073_709_552_000.0 }),
        ]
    );
    // Nothing was acknowledged.
    assert!(server
        .sent()
        .iter()
        .all(|sent| sent.path == "/api/incident/get-list"));
    server.forget_sent();

    // add-note takes friendly IDs too, and a UUID in capitals as it is.
    let padded = format!("{} ", INCIDENT_3.to_uppercase());
    for id in ["#1", "inc-2", padded.as_str()] {
        let out = server
            .cli(&["incident", "add-note", id, "--note", "Seen"])
            .await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{id}: {out:?}");
    }
    let noted: Vec<Value> = server
        .bodies("POST", "/api/incident-internal-note")
        .iter()
        .map(|body| body["data"]["incidentId"].clone())
        .collect();
    assert_eq!(
        noted,
        [
            json!(INCIDENT_1),
            json!(INCIDENT_2),
            json!(INCIDENT_3.to_uppercase())
        ]
    );
    assert_eq!(
        server
            .texts(
                r#"SELECT "incidentId"::text FROM "IncidentInternalNote" WHERE "note" = 'Seen' AND "projectId" = $1::uuid ORDER BY "incidentId""#,
                PROJECT_ID
            )
            .await?,
        [INCIDENT_1, INCIDENT_2, INCIDENT_3]
    );
    Ok(())
}

/// Node's ApiClient sends each request to the instance URL's protocol and hostname and the
/// request's route: a path, query or fragment in the instance URL, or a scheme in capitals,
/// changes nothing. A trailing `--url=` wins over the environment.
#[tokio::test(flavor = "multi_thread")]
async fn requests_go_to_the_instance_urls_protocol_and_hostname() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let plain = server.cli(&["incident", "list", "--json"]).await;
    assert_eq!(plain.exit_code, CliExitCode::Success, "{plain:?}");
    let host = server.url.trim_start_matches("http://");
    for instance_url in [
        format!("{}/oneuptime/", server.url),
        format!("HTTP://{host}/dashboard?tab=1#top"),
    ] {
        let runtime = server.runtime_with(&[
            ("ONEUPTIME_URL", instance_url.as_str()),
            ("ONEUPTIME_API_KEY", API_KEY),
        ]);
        let out = server
            .cli_with(&["incident", "list", "--json"], &runtime)
            .await;
        assert_eq!(
            (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
            (CliExitCode::Success, plain.stdout.as_str(), ""),
            "{instance_url}"
        );
    }
    assert_eq!(server.bodies("POST", "/api/incident/get-list").len(), 3);
    server.forget_sent();

    let runtime = server.runtime_with(&[
        ("ONEUPTIME_URL", "http://127.0.0.1:9"),
        ("ONEUPTIME_API_KEY", API_KEY),
    ]);
    let url_flag = format!("--url={}", server.url);
    let out = server
        .cli_with(&["incident", "count", &url_flag], &runtime)
        .await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (CliExitCode::Success, "3", "")
    );
    // The request went to the --url server, not to ONEUPTIME_URL.
    let bodies = server.bodies("POST", "/api/incident/count");
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["query"], json!({}));
    Ok(())
}

/// `-o` given before the resource is kept; it takes exactly one of its choices, read as
/// commander reads it wherever it stands, and a refusal sends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn output_takes_only_its_choices_wherever_it_stands() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let titles = ["Checkout is down", "Search is slow", "Login failed"];
    let json_list = server.cli(&["-o", "json", "incident", "list"]).await;
    assert_eq!(json_list.exit_code, CliExitCode::Success, "{json_list:?}");
    let rows: Value = serde_json::from_str(&json_list.stdout)?;
    let listed: Vec<&str> = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["title"].as_str())
        .collect();
    assert_eq!(listed.len(), 3, "{rows}");
    for title in titles {
        assert!(listed.contains(&title), "{title} in {listed:?}");
    }
    for format in ["yaml", "table", "wide"] {
        let out = server.cli(&["-o", format, "incident", "list"]).await;
        assert_eq!(out.exit_code, CliExitCode::Success, "{format}: {out:?}");
        assert!(
            serde_json::from_str::<Value>(&out.stdout).is_err(),
            "{format}: {}",
            out.stdout
        );
        for title in titles {
            assert!(
                out.stdout.contains(title),
                "{format}: {title} in {}",
                out.stdout
            );
        }
    }
    let yaml = server.cli(&["-o", "yaml", "incident", "list"]).await;
    assert!(
        yaml.stdout.contains("title: Checkout is down"),
        "{}",
        yaml.stdout
    );
    server.forget_sent();

    let mut rt = server.runtime_with(&[("TERM", "xterm-256color")]);
    rt.stdout_is_tty = true;
    let invalid = |value: &str| {
        format!("error: option '-o, --output <format>' argument '{value}' is invalid. Allowed choices are json, table, wide, yaml.")
    };
    let cases: Vec<(&[&str], String)> = vec![
        (&["-o=json", "version"], invalid("=json")),
        (&["--json", "incident", "list", "-o=json"], invalid("=json")),
        (&["incident", "list", "-o", "yml"], invalid("yml")),
        (
            &["incident", "list", "--output=JSON", "--json"],
            invalid("JSON"),
        ),
        (
            &["incident", "list", "-o"],
            "error: option '-o, --output <format>' argument missing".to_string(),
        ),
        (
            &["incident", "list", "--api-key"],
            "error: option '--api-key <key>' argument missing".to_string(),
        ),
        (
            &["incident", "list", "--url"],
            "error: option '--url <url>' argument missing".to_string(),
        ),
        (
            &["incident", "list", "--context"],
            "error: option '--context <name>' argument missing".to_string(),
        ),
    ];
    for (tokens, stderr) in &cases {
        let mut line: Vec<&str> = vec!["--url", &server.url, "--api-key", API_KEY];
        line.extend(tokens.iter().copied());
        let out = server.cli_with(&line, &rt).await;
        assert_refused(&out, CliExitCode::GeneralError, stderr);
    }
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // `-ojson` after the resource is JSON; `-V` prints the version alone.
    let out = server
        .cli_with(
            &[
                "incident",
                "list",
                "-ojson",
                "--url",
                &server.url,
                "--api-key",
                API_KEY,
            ],
            &rt,
        )
        .await;
    assert_eq!(serde_json::from_str::<Value>(&out.stdout)?, rows);
    let version = server.cli_with(&["-V", "-o", "nope"], &rt).await;
    assert_eq!(
        (
            version.exit_code,
            version.stdout.as_str(),
            version.stderr.as_str()
        ),
        (CliExitCode::Success, rt.cli_version.as_str(), "")
    );
    Ok(())
}
