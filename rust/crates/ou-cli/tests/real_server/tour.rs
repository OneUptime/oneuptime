//! The CLI's commands one after another, as a person signs in and works through them, against
//! the real server: what each prints and exits with, and what OneUptime keeps. Logs, deploys,
//! dbt uploads and cloud costs, which need ClickHouse, run in `telemetry.rs`.

use crate::support::*;
use ou_cli::prompt::{ScriptedPrompter, SharedPrompter};
use ou_cli::{CliExitCode, CliRuntime};
use serde_json::{json, Value};
use std::fs;

/// Two custom roles of the project, for `custom-role delete`.
const RESPONDERS: &str = "6b0e4a5c-1d2e-4f3a-8b9c-0d1e2f3a4b5c";
const OWNERS: &str = "7c1f5b6d-2e3f-4a4b-9cad-1e2f3a4b5c6d";

async fn add_custom_roles(server: &RealServer) -> TestResult {
    server
        .run_sql(&format!(
            r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES
                 ('{RESPONDERS}', 1, '{PROJECT_ID}', 'Responders', 'responders'),
                 ('{OWNERS}', 1, '{PROJECT_ID}', 'Owners', 'owners')"#
        ))
        .await
}

/// The live custom roles' IDs.
async fn live_roles(server: &RealServer) -> TestResult<Vec<String>> {
    server
        .texts(
            r#"SELECT "_id"::text FROM "CustomRole" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "_id""#,
            PROJECT_ID,
        )
        .await
}

/// The title of incident `id`.
async fn title_of(server: &RealServer, id: &str) -> TestResult<Vec<String>> {
    server
        .texts(
            r#"SELECT "title" FROM "Incident" WHERE "_id" = $1::uuid"#,
            id,
        )
        .await
}

/// The CLI of a person who signs in with the key on standard input; a pipeline's ingestion
/// key in the environment.
fn signing_in(server: &RealServer) -> CliRuntime {
    let mut rt = server.pipeline();
    rt.stdin_data = Some(format!("{API_KEY}\n"));
    rt.follow_max_polls = Some(1);
    rt
}

#[tokio::test(flavor = "multi_thread")]
async fn every_command_runs_against_the_real_server() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    add_custom_roles(&server).await?;
    let mut rt = signing_in(&server);
    let dir = tempfile::tempdir()?;

    // Version, info, resources and completion need no server.
    let v = server.cli_with(&["version", "--json"], &rt).await;
    assert_eq!(v.exit_code, CliExitCode::Success);
    assert!(v.stdout.contains(SERVER_VERSION), "{v:?}");
    let info = server.cli_with(&["info"], &rt).await;
    assert_eq!(info.exit_code, CliExitCode::Success);
    assert!(info.stdout.contains("oneuptime-cli"), "{info:?}");
    let res = server
        .cli_with(
            &[
                "resources",
                "--type",
                "database",
                "--search",
                "incident",
                "-o",
                "table",
            ],
            &rt,
        )
        .await;
    assert_eq!(res.exit_code, CliExitCode::Success);
    assert!(res.stdout.contains("incident"), "{res:?}");
    let comp = server.cli_with(&["completion", "bash"], &rt).await;
    assert_eq!(comp.exit_code, CliExitCode::Success);
    assert!(!comp.stdout.is_empty());
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // Whoami before login: offline it says so (exit 0); --check needs a key (exit 2).
    let w0 = server.cli_with(&["whoami", "--json"], &rt).await;
    assert_eq!(w0.exit_code, CliExitCode::Success);
    assert_eq!(
        serde_json::from_str::<Value>(&w0.stdout)?["authenticated"],
        json!(false)
    );
    let w0c = server.cli_with(&["whoami", "--check"], &rt).await;
    assert_eq!(w0c.exit_code, CliExitCode::AuthError);

    // Login with --api-key-stdin: OneUptime reads the key's project.
    let login = server
        .cli_with(
            &["login", "--url", &server.url, "--api-key-stdin", "--json"],
            &rt,
        )
        .await;
    assert_eq!(login.exit_code, CliExitCode::Success, "{login:?}");
    let login: Value = serde_json::from_str(&login.stdout)?;
    assert_eq!(login["verified"], json!(true));
    assert_eq!(
        login["project"],
        json!({ "_id": PROJECT_ID, "name": "Acme" })
    );

    // Context commands.
    let clist = server
        .cli_with(&["context", "list", "-o", "table"], &rt)
        .await;
    assert!(clist.stdout.contains("default"), "{clist:?}");
    let ccur = server.cli_with(&["context", "current"], &rt).await;
    assert!(ccur.stdout.contains("5e00****00c1"), "{ccur:?}");
    let cuse = server.cli_with(&["context", "use", "default"], &rt).await;
    assert_eq!(cuse.exit_code, CliExitCode::Success);

    // Whoami --check and the doctor, with the saved context.
    let wc = server.cli_with(&["whoami", "--check"], &rt).await;
    assert_eq!(wc.exit_code, CliExitCode::Success, "{wc:?}");
    assert!(
        wc.stdout.contains("OneUptime takes this API key."),
        "{wc:?}"
    );
    let doc = server.cli_with(&["doctor"], &rt).await;
    assert_eq!(doc.exit_code, CliExitCode::Success, "{doc:?}");
    assert!(doc.stdout.contains("[PASS] authentication"), "{doc:?}");
    // A project's key may not read the server's own health.
    assert!(
        doc.stdout.ends_with(
            "[SKIP] server-health: Skipped /api/admin/health/doctor (master admin access required)"
        ),
        "{doc:?}"
    );
    let doc_bad = server
        .cli_with(&["doctor", "--compose", "--kubernetes"], &rt)
        .await;
    assert_eq!(doc_bad.exit_code, CliExitCode::GeneralError);
    let doc_bad2 = server.cli_with(&["doctor", "--namespace", "ns"], &rt).await;
    assert_eq!(doc_bad2.exit_code, CliExitCode::GeneralError);

    // A resource's commands: fields, list, get, create, update, count, count-by-group.
    let flds = server
        .cli_with(&["incident", "fields", "--json"], &rt)
        .await;
    assert_eq!(flds.exit_code, CliExitCode::Success);
    serde_json::from_str::<Value>(&flds.stdout)?;
    let list = server
        .cli_with(&["incident", "list", "--limit", "5"], &rt)
        .await;
    assert!(list.stdout.contains("Checkout is down"), "{list:?}");
    let list_all = server
        .cli_with(&["incident", "list", "--all", "-q"], &rt)
        .await;
    let mut ids: Vec<&str> = list_all.stdout.lines().collect();
    ids.sort_unstable();
    assert_eq!(ids, [INCIDENT_1, INCIDENT_2, INCIDENT_3]);
    let get_one = server
        .cli_with(&["incident", "get", INCIDENT_1, "--fields", "title"], &rt)
        .await;
    assert!(get_one.stdout.contains("Checkout is down"), "{get_one:?}");
    let created = server
        .cli_with(
            &[
                "incident",
                "create",
                "--title",
                "Outage 2",
                "--incident-severity-id",
                INCIDENT_HIGH,
                "--json",
            ],
            &rt,
        )
        .await;
    assert_eq!(created.exit_code, CliExitCode::Success, "{created:?}");
    let created: Value = serde_json::from_str(&created.stdout)?;
    let created_id = created["_id"].as_str().ok_or("the new incident's ID")?;
    assert_eq!(title_of(&server, created_id).await?, ["Outage 2"]);
    let updated = server
        .cli_with(&["incident", "update", INCIDENT_1, "--title", "Fixed"], &rt)
        .await;
    assert_eq!(updated.exit_code, CliExitCode::Success, "{updated:?}");
    assert_eq!(title_of(&server, INCIDENT_1).await?, ["Fixed"]);
    let cnt = server.cli_with(&["incident", "count"], &rt).await;
    assert_eq!(cnt.stdout, "4");
    let grp = server
        .cli_with(
            &[
                "incident",
                "count-by-group",
                "--group-by",
                "currentIncidentStateId",
                "-o",
                "json",
            ],
            &rt,
        )
        .await;
    assert_eq!(grp.exit_code, CliExitCode::Success, "{grp:?}");
    let groups: Value = serde_json::from_str(&grp.stdout)?;
    let counted: u64 = groups["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| group["count"].as_u64())
        .sum();
    assert_eq!(counted, 4, "{groups}");
    assert_eq!(grp.stderr, "");

    // A person invited to the team by address.
    let invite = server
        .cli_with(
            &[
                "team-member",
                "create",
                "--team-id",
                TEAM_ID,
                "--user-email",
                "new@acme.io",
            ],
            &rt,
        )
        .await;
    assert_eq!(invite.exit_code, CliExitCode::Success, "{invite:?}");
    assert_eq!(
        server.bodies("POST", "/api/team-member").last(),
        Some(
            &json!({ "data": { "teamId": TEAM_ID }, "miscDataProps": { "email": "new@acme.io" } })
        )
    );

    // A custom role's delete: refused in a script without --force, done with it.
    let del_refused = server
        .cli_with(&["custom-role", "delete", RESPONDERS], &rt)
        .await;
    assert_eq!(del_refused.exit_code, CliExitCode::GeneralError);
    let del_ok = server
        .cli_with(
            &[
                "custom-role",
                "delete",
                RESPONDERS,
                "--force",
                "--workflows-run-as",
                "Default",
            ],
            &rt,
        )
        .await;
    assert_eq!(del_ok.exit_code, CliExitCode::Success, "{del_ok:?}");
    assert_eq!(live_roles(&server).await?, [OWNERS]);

    // dSYMs and data checks.
    let dsym_file = dir.path().join("App.bin");
    fs::write(&dsym_file, crate::telemetry::app_binary())?;
    let dsym_path = dsym_file.display().to_string();
    let dsym = server
        .cli_with(&["dsym", "upload", &dsym_path, "--app", "iOS"], &rt)
        .await;
    assert_eq!(
        dsym.stdout,
        format!(
            "Uploaded 1 dSYM: App.bin (arm64, {}).",
            crate::telemetry::APP_DEBUG_ID
        ),
        "{dsym:?}"
    );
    let checks_file = dir.path().join("checks.yaml");
    fs::write(&checks_file, "checks: []\n")?;
    let checks_path = checks_file.display().to_string();
    let dc = server
        .cli_with(&["data-checks", "apply", &checks_path, "--dry-run"], &rt)
        .await;
    // `describeApplyResult`: the counts of each list.
    assert_eq!(
        dc.stdout, "Would apply: 0 to create, 0 to update, 0 to remove, 0 unchanged.",
        "{dc:?}"
    );

    // At a terminal, a delete answered "n" is cancelled, and nothing is sent.
    rt.stdout_is_tty = true;
    rt.stdin_is_tty = true;
    rt.prompter = SharedPrompter(ScriptedPrompter::new(&["n"]));
    server.forget_sent();
    let cancel = server
        .cli_with(&["custom-role", "delete", OWNERS], &rt)
        .await;
    assert_eq!(cancel.stdout, "Deletion cancelled.");
    assert!(server.sent().is_empty(), "{:?}", server.sent());
    assert_eq!(live_roles(&server).await?, [OWNERS]);

    let cdel = server
        .cli_with(&["context", "delete", "default"], &rt)
        .await;
    assert_eq!(cdel.exit_code, CliExitCode::Success);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_cases_error_branches_and_alternate_formats() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    add_custom_roles(&server).await?;
    let mut rt = server.pipeline();
    rt.stdout_is_tty = true;
    rt.stdin_data = Some("y\n".into());
    rt.follow_max_polls = Some(1);
    // A CLI older than the server.
    rt.cli_version = "18.6.0".into();
    let dir = tempfile::tempdir()?;

    // Help and version, an output format not offered, empty contexts.
    assert_eq!(
        server.cli_with(&["--help"], &rt).await.exit_code,
        CliExitCode::Success
    );
    assert_eq!(server.cli_with(&["version"], &rt).await.stdout, "18.6.0");
    assert_eq!(
        server
            .cli_with(&["-o", "xml", "version"], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    assert_eq!(
        server
            .cli_with(&["context", "list", "-o", "table"], &rt)
            .await
            .stdout,
        "No contexts configured. Run `oneuptime login` to create one."
    );
    assert_eq!(
        server.cli_with(&["context", "current"], &rt).await.stdout,
        "No current context set. Run `oneuptime login` to create one."
    );
    assert_eq!(
        server
            .cli_with(&["context", "current", "--json"], &rt)
            .await
            .stdout,
        "null"
    );
    assert_eq!(
        server
            .cli_with(&["context", "current", "-q"], &rt)
            .await
            .stdout,
        "No current context set. Run `oneuptime login` to create one."
    );
    assert_eq!(
        server.cli_with(&["whoami"], &rt).await.stdout,
        "Not authenticated. Run `oneuptime login` to authenticate."
    );

    // Login with the key as an argument on a terminal warns on standard error; unverified.
    let mut tty_rt = rt.clone();
    tty_rt.stderr_is_tty = true;
    let login_tty = server
        .cli_with(&["login", API_KEY, &server.url, "--skip-verify"], &tty_rt)
        .await;
    assert_eq!(login_tty.exit_code, CliExitCode::Success, "{login_tty:?}");
    assert!(
        login_tty
            .stderr
            .starts_with("Passing an API key as a command argument"),
        "{login_tty:?}"
    );
    // Login without a key: from an empty standard input, or none at all.
    let mut no_stdin_rt = rt.clone();
    no_stdin_rt.stdin_data = None;
    assert_eq!(
        server
            .cli_with(
                &["login", "--api-key-stdin", "--url", &server.url],
                &no_stdin_rt
            )
            .await
            .exit_code,
        CliExitCode::AuthError
    );
    assert_eq!(
        server
            .cli_with(&["login", "--url", &server.url], &no_stdin_rt)
            .await
            .exit_code,
        CliExitCode::AuthError
    );
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // Contexts quiet and as JSON.
    assert_eq!(
        server
            .cli_with(&["context", "list", "-q"], &rt)
            .await
            .stdout,
        "default"
    );
    let listed: Value = serde_json::from_str(
        &server
            .cli_with(&["context", "list", "--json"], &rt)
            .await
            .stdout,
    )?;
    assert_eq!(listed[0]["isCurrent"], json!(true));
    let used: Value = serde_json::from_str(
        &server
            .cli_with(&["context", "use", "default", "--json"], &rt)
            .await
            .stdout,
    )?;
    assert_eq!(used["isCurrent"], json!(true));
    assert!(server
        .cli_with(&["context", "current", "--json"], &rt)
        .await
        .stdout
        .contains("5e00****00c1"));

    // Whoami offline, and --check with the version warning.
    assert!(server
        .cli_with(&["whoami"], &rt)
        .await
        .stdout
        .contains("Context: default"));
    let w_chk = server.cli_with(&["whoami", "--check"], &rt).await;
    assert_eq!(w_chk.stderr, format!("This CLI is 18.6.0, and the OneUptime it talks to is {SERVER_VERSION}. Install the CLI of your OneUptime's version, so its commands match the resources your server has: npm install -g @oneuptime/cli@{SERVER_VERSION}"), "{w_chk:?}");
    assert!(
        w_chk.stdout.ends_with(&format!(
            "\nProject: Acme ({PROJECT_ID})\nServer:  {SERVER_VERSION}\nCLI:     18.6.0"
        )),
        "{w_chk:?}"
    );

    // The doctor: the version it found, the installation options it refuses, a folder that
    // holds no OneUptime.
    let doc_json: Value =
        serde_json::from_str(&server.cli_with(&["doctor", "--json"], &rt).await.stdout)?;
    assert_eq!(doc_json["checks"][1]["name"], json!("version"));
    assert_eq!(doc_json["checks"][1]["status"], json!("warn"));
    assert_eq!(
        doc_json["checks"][1]["detail"],
        json!(format!("This CLI is 18.6.0, and the OneUptime it talks to is {SERVER_VERSION}. Install the CLI of your OneUptime's version, so its commands match the resources your server has: npm install -g @oneuptime/cli@{SERVER_VERSION}"))
    );
    assert_eq!(
        server
            .cli_with(&["doctor", "--compose", "--namespace", "ns"], &rt)
            .await
            .exit_code,
        CliExitCode::AuthError
    );
    let folder = dir.path().display().to_string();
    let missing_cfg = server
        .cli_with(&["doctor", "--compose", &folder], &rt)
        .await;
    assert_eq!(missing_cfg.exit_code, CliExitCode::AuthError);
    assert!(missing_cfg
        .stdout
        .contains("holds no OneUptime installed with Docker Compose"));
    assert!(missing_cfg
        .stdout
        .ends_with("\n\nNothing could be checked."));
    let compose_rep: Value = serde_json::from_str(
        &server
            .cli_with(&["doctor", "--compose", &folder, "--json"], &rt)
            .await
            .stdout,
    )?;
    assert_eq!(compose_rep["tool"], "oneuptime-doctor");
    assert_eq!(compose_rep["target"]["kind"], "docker-compose");
    assert_eq!(compose_rep["findings"][0]["id"], "compose-folder-missing");
    assert_eq!(compose_rep["exitCode"], 2);
    assert_eq!(
        server
            .cli_with(&["doctor", "--kubernetes", "--fix"], &rt)
            .await
            .exit_code,
        CliExitCode::AuthError
    );

    // Resources and completion.
    assert_eq!(
        server
            .cli_with(&["resources", "--type", "invalid"], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    assert!(server
        .cli_with(&["resources", "--type", "analytics", "--json"], &rt)
        .await
        .stdout
        .contains("\"analytics\""));
    assert_eq!(
        server
            .cli_with(
                &[
                    "resources",
                    "--search",
                    "zzz-nonexistent-xyz",
                    "-o",
                    "table"
                ],
                &rt
            )
            .await
            .stdout,
        "No resources found."
    );
    assert!(!server
        .cli_with(&["resources", "-q"], &rt)
        .await
        .stdout
        .is_empty());
    let zsh = server.cli_with(&["completion", "zsh", "--json"], &rt).await;
    assert_eq!(zsh.exit_code, CliExitCode::Success);
    assert!(!zsh.stdout.is_empty());

    // A service no service is named: OneUptime's services say so.
    let logs_404 = server
        .cli_with(&["logs", "--service", "missing-svc"], &rt)
        .await;
    assert_eq!(logs_404.exit_code, CliExitCode::NotFound, "{logs_404:?}");

    // dbt: a folder without artifacts is refused before anything is sent.
    let empty_dir = tempfile::tempdir()?;
    let empty = empty_dir.path().display().to_string();
    server.forget_sent();
    assert_eq!(
        server
            .cli_with(&["dbt", "upload", "--target-path", &empty], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // dsym as JSON: what OneUptime stored, as it answered it.
    let bin_file = dir.path().join("App2.bin");
    fs::write(&bin_file, crate::telemetry::app_binary())?;
    let bin_text = bin_file.display().to_string();
    server.forget_sent();
    let dsym_out = server
        .cli_with(&["dsym", "upload", &bin_text, "--json"], &rt)
        .await;
    let uploaded = server.answers("POST", "/dsyms/v1/upload");
    let stored = raw_field(uploaded.first().ok_or("the dSYM was uploaded")?, "dsyms")?;
    assert_eq!(
        dsym_out.stdout,
        pretty_json(&format!("{{\"dsyms\":{stored}}}"))
    );
    let dsym_j: Value = serde_json::from_str(&dsym_out.stdout)?;
    assert_eq!(
        dsym_j["dsyms"][0]["debugId"],
        json!(crate::telemetry::APP_DEBUG_ID)
    );

    // data-checks as JSON.
    let checks_file = dir.path().join("c.yaml");
    fs::write(&checks_file, "checks: []\n")?;
    let checks_text = checks_file.display().to_string();
    let applied: Value = serde_json::from_str(
        &server
            .cli_with(
                &["data-checks", "apply", &checks_text, "--prune", "--json"],
                &rt,
            )
            .await
            .stdout,
    )?;
    assert_eq!(
        applied,
        json!({
            "isDryRun": false, "created": [], "updated": [], "removed": [], "unchanged": [],
            "errors": [], "warnings": [],
        })
    );

    // cloud-cost dates: one of two is refused before anything is sent.
    server.forget_sent();
    assert_eq!(
        server
            .cli_with(
                &["cloud-cost", "breakdown", "--start-date", "2026-01-01"],
                &rt
            )
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    assert_eq!(
        server
            .cli_with(&["cloud-cost", "export", "--end-date", "2026-01-02"], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // A resource alone: its help, on standard error, exit 1, as commander shows it.
    let bare = server.cli_with(&["incident"], &rt).await;
    assert_eq!(bare.exit_code, CliExitCode::GeneralError);
    assert!(!bare.stderr.is_empty());
    assert_eq!(
        server
            .cli_with(&["not-a-resource", "list"], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    assert_eq!(
        server.cli_with(&["incident", "bogus"], &rt).await.exit_code,
        CliExitCode::GeneralError
    );
    assert_eq!(
        server
            .cli_with(&["incident", "fields", "-o", "table"], &rt)
            .await
            .exit_code,
        CliExitCode::Success
    );
    assert_eq!(
        server
            .cli_with(&["incident", "list", "--all", "--limit", "5"], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    assert_eq!(
        server
            .cli_with(&["incident", "list", "--limit", "-1"], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    let api_key_flag = format!("--api-key={API_KEY}");
    let list_qs = server
        .cli_with(
            &[
                "incident",
                "list",
                "--query",
                "{}",
                "--sort",
                "{}",
                "--skip",
                "0",
                "--fields",
                "title",
                "--url",
                &server.url,
                &api_key_flag,
                "--context=default",
                "--no-color",
                "-ojson",
            ],
            &rt,
        )
        .await;
    assert_eq!(list_qs.exit_code, CliExitCode::Success, "{list_qs:?}");
    assert_eq!(
        server
            .bodies("POST", "/api/incident/get-list")
            .last()
            .map(|body| &body["select"]),
        Some(&json!({ "_id": true, "title": true }))
    );

    // --file wins over --data.
    let payload_file = dir.path().join("inc.json");
    fs::write(&payload_file, r#"{"title":"FromFile"}"#)?;
    let payload = payload_file.display().to_string();
    let c_df = server
        .cli_with(
            &[
                "incident",
                "create",
                "--data",
                r#"{"title":"FromData"}"#,
                "--file",
                &payload,
                "--incident-severity-id",
                INCIDENT_HIGH,
            ],
            &rt,
        )
        .await;
    assert!(c_df.stdout.contains("FromFile"), "{c_df:?}");
    assert_eq!(
        server
            .cli_with(&["incident", "create"], &rt)
            .await
            .exit_code,
        CliExitCode::GeneralError
    );
    let upd_q = server
        .cli_with(
            &["incident", "update", INCIDENT_1, "--title", "X", "-q"],
            &rt,
        )
        .await;
    assert_eq!(upd_q.stdout, INCIDENT_1);
    assert_eq!(
        server
            .cli_with(&["incident", "count", "--query", "{}"], &rt)
            .await
            .stdout,
        "4"
    );
    for groups in [
        vec![],
        vec!["--group-by", "a,a"],
        vec!["--group-by", "a,b,c,d"],
    ] {
        let mut line = vec!["incident", "count-by-group"];
        line.extend(groups);
        assert_eq!(
            server.cli_with(&line, &rt).await.exit_code,
            CliExitCode::GeneralError,
            "{line:?}"
        );
    }
    let grouped: Value = serde_json::from_str(
        &server
            .cli_with(
                &[
                    "incident",
                    "count-by-group",
                    "--group-by",
                    "currentIncidentStateId",
                    "--json",
                ],
                &rt,
            )
            .await
            .stdout,
    )?;
    assert_eq!(grouped["hasMore"], json!(false));

    // At a terminal, a delete answered "y" is done.
    let mut tty = rt.clone();
    tty.stdin_is_tty = true;
    let asker = ScriptedPrompter::new(&["y"]);
    tty.prompter = SharedPrompter(asker.clone());
    let del_tty = server
        .cli_with(&["custom-role", "delete", RESPONDERS, "--json"], &tty)
        .await;
    assert_eq!(
        serde_json::from_str::<Value>(&del_tty.stdout)?["deleted"],
        json!(true),
        "{del_tty:?}"
    );
    assert_eq!(
        asker.asked(),
        [format!(
            "Delete Custom Role {RESPONDERS}? This cannot be undone. [y/N] "
        )]
    );
    assert_eq!(live_roles(&server).await?, [OWNERS]);

    // An alert's note is never public.
    assert_eq!(
        server
            .cli_with(
                &["alert", "add-note", ALERT_7, "--note", "hi", "--public"],
                &rt
            )
            .await
            .exit_code,
        CliExitCode::GeneralError
    );

    // Without the context, the doctor has no credentials: exit 2.
    let del_ctx: Value = serde_json::from_str(
        &server
            .cli_with(&["context", "delete", "default", "--json"], &rt)
            .await
            .stdout,
    )?;
    assert_eq!(del_ctx["deleted"], json!(true));
    assert_eq!(
        server.cli_with(&["doctor"], &rt).await.exit_code,
        CliExitCode::AuthError
    );
    Ok(())
}

/// The failures a real server gives: an update naming its person by address, a file of data
/// checks OneUptime refuses, and global flags after a resource's command.
#[tokio::test(flavor = "multi_thread")]
async fn failure_paths_and_hints_a_real_server_gives() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let rt = server.runtime_with(&[
        ("ONEUPTIME_URL", &server.url),
        ("ONEUPTIME_API_KEY", API_KEY),
    ]);

    // An update names a team member's person by address in --data (Node has no --user-email
    // on an update): found, given twice, and not found, which on an update invites nobody and
    // so leaves nothing to change. Found, it is sent as the person's ID, and OneUptime says
    // who a membership is for may not change.
    let found = server
        .cli_with(
            &[
                "team-member",
                "update",
                BOB_MEMBERSHIP,
                "--data",
                r#"{"userEmail":"bob@example.com"}"#,
            ],
            &rt,
        )
        .await;
    assert_eq!(
        (found.exit_code, found.stderr.as_str()),
        (
            CliExitCode::GeneralError,
            "API error (400): User is not allowed to update on userId column of Team Member. No permission allows it: the column is changed by the server, not by a request.\n`oneuptime team-member fields` lists every field, and the flag that sets it."
        )
    );
    let twice = format!(r#"{{"userId":"{BOB_ID}","userEmail":"bob@example.com"}}"#);
    let both = server
        .cli_with(
            &["team-member", "update", BOB_MEMBERSHIP, "--data", &twice],
            &rt,
        )
        .await;
    assert_eq!(both.exit_code, CliExitCode::GeneralError, "{both:?}");
    let nobody = server
        .cli_with(
            &[
                "team-member",
                "update",
                BOB_MEMBERSHIP,
                "--data",
                r#"{"userEmail":"nobody@acme.io"}"#,
            ],
            &rt,
        )
        .await;
    assert_eq!(
        (nobody.exit_code, nobody.stderr.as_str()),
        (
            CliExitCode::GeneralError,
            "API error (400): No fields to update. Please include at least one field to update in \"data\" or list changes.\n`oneuptime team-member fields` lists every field, and the flag that sets it."
        )
    );
    let path = format!("/api/team-member/{BOB_MEMBERSHIP}/");
    assert_eq!(
        server.bodies("PUT", &path),
        [
            json!({ "data": { "userId": BOB_ID } }),
            json!({ "data": {} })
        ]
    );

    // A file of data checks OneUptime refuses: nothing applied, and why.
    let dir = tempfile::tempdir()?;
    let bad = dir.path().join("bad.yaml");
    fs::write(&bad, "bad: true\n")?;
    let bad = bad.display().to_string();
    let dc = server.cli_with(&["data-checks", "apply", &bad], &rt).await;
    assert_eq!(dc.exit_code, CliExitCode::GeneralError);
    assert!(
        dc.stderr.starts_with("Error: Nothing was applied:"),
        "{dc:?}"
    );

    // Global flags after a resource's command.
    let trailing = server
        .cli_with(
            &[
                "incident",
                "fields",
                "-o",
                "yaml",
                "--api-key",
                "k",
                "--context",
                "default",
            ],
            &rt,
        )
        .await;
    assert_eq!(trailing.exit_code, CliExitCode::Success, "{trailing:?}");
    Ok(())
}
