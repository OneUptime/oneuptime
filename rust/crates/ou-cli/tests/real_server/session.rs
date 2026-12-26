//! `login`, `whoami` and `doctor` against the real server: what each prints of what OneUptime
//! answered the key, and what it asked.

use crate::support::*;
use ou_cli::prompt::SharedPrompter;
use ou_cli::{CliExitCode, CliRuntime};
use ou_config::EnvSource;
use serde_json::{json, Value};

/// An API key no project has.
const UNKNOWN_KEY: &str = "5e000000-0000-4000-8000-0000000000ff";

/// What `readKeyProject` asks: the first project the key may read, its ID and name.
fn project_lookup() -> Value {
    json!({ "query": {}, "select": { "_id": true, "name": true }, "skip": 0, "limit": 1, "sort": {} })
}

/// `oneuptime login` without a terminal to prompt on, as `ConfigCommands.ts` runs it: its
/// refusals, the warning about a key on the command line (on a terminal's standard error
/// alone), and what it prints once OneUptime tells the key's project.
#[tokio::test(flavor = "multi_thread")]
async fn login_follows_the_node_login_flow() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let rt = server.runtime();
    let key_required = "Authentication error: API key is required. Run `oneuptime login` interactively, pass --api-key-stdin, or set ONEUPTIME_API_KEY.\nFind the key in Project Settings → Advanced → API Keys by how it ends, and check its Expires date there. A key is shown only once: if you no longer have it, reset it there. Then run `oneuptime login` again, or set ONEUPTIME_API_KEY.";
    let cases: &[(&[&str], CliExitCode, &str)] = &[
        (
            &["login", "--skip-verify"],
            CliExitCode::GeneralError,
            "Error: Instance URL is required. Pass --url <url>, set ONEUPTIME_URL, or run `oneuptime login` interactively.",
        ),
        (
            &["login", "key1234567890", "ftp://x", "--skip-verify"],
            CliExitCode::GeneralError,
            "Error: Invalid instance URL \"ftp://x\". Include http:// or https:// (for example, https://oneuptime.com).",
        ),
        (
            &["login", "key1234567890", "https://bad host/x", "--skip-verify"],
            CliExitCode::GeneralError,
            "Error: Hostname bad host is not in valid format.",
        ),
        // A key given is taken, even when trimming leaves nothing of it.
        (
            &["login", "  ", &server.url, "--skip-verify"],
            CliExitCode::AuthError,
            key_required,
        ),
        (
            &["login", "--api-key-stdin", "--url", &server.url],
            CliExitCode::AuthError,
            key_required,
        ),
    ];
    for (tokens, exit_code, stderr) in cases {
        let out = server.cli_with(tokens, &rt).await;
        assert_eq!(
            (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
            (*exit_code, "", *stderr),
            "{tokens:?}"
        );
    }
    let blank_stdin = CliRuntime {
        stdin_data: Some(" \n".into()),
        prompter: SharedPrompter::default(),
        ..rt.clone()
    };
    let out = server
        .cli_with(
            &["login", "--api-key-stdin", "--url", &server.url],
            &blank_stdin,
        )
        .await;
    assert_eq!(
        (out.exit_code, out.stderr.as_str()),
        (CliExitCode::AuthError, key_required)
    );
    assert!(!rt.config.path()?.exists());
    assert!(server.sent().is_empty(), "{:?}", server.sent());

    // On a terminal: the warning in yellow on standard error, the success in green, then
    // what the key read.
    let tty = CliRuntime {
        stdout_is_tty: true,
        stderr_is_tty: true,
        env: EnvSource::from_pairs([
            ("HOME", server.home.path().display().to_string()),
            ("TERM", "xterm-256color".to_string()),
        ]),
        ..rt.clone()
    };
    let url = format!("{}//", server.url);
    let padded_key = format!(" {API_KEY} ");
    let out = server.cli_with(&["login", &padded_key, &url], &tty).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::Success,
            format!(
                "\x1b[32mLogged in successfully. Context \"default\" is now active.\x1b[39m\nContext: default\nHost:    {}\nProject: Acme ({PROJECT_ID})",
                server.url
            )
            .as_str(),
            "\x1b[33mPassing an API key as a command argument can expose it in shell history or process listings. Prefer interactive `oneuptime login`, `--api-key-stdin`, or ONEUPTIME_API_KEY.\x1b[39m",
        )
    );
    let saved = rt.config.load()?;
    let context = saved.contexts.get("default").ok_or("not saved")?;
    assert_eq!(
        (context.api_url.as_str(), context.api_key.as_str()),
        (server.url.as_str(), API_KEY)
    );

    // In a pipe: no warning; a project without a name is its ID.
    server
        .run_sql(&format!(
            r#"UPDATE "Project" SET "name" = '' WHERE "_id" = '{PROJECT_ID}'"#
        ))
        .await?;
    let out = server
        .cli_with(
            &[
                "login",
                "--api-key",
                API_KEY,
                "--url",
                &server.url,
                "--context-name",
                "two",
            ],
            &rt,
        )
        .await;
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str()),
        (
            format!(
                "Logged in successfully. Context \"two\" is now active.\nContext: two\nHost:    {}\nProject: {PROJECT_ID}",
                server.url
            )
            .as_str(),
            ""
        )
    );
    server
        .run_sql(&format!(
            r#"UPDATE "Project" SET "name" = 'Acme' WHERE "_id" = '{PROJECT_ID}'"#
        ))
        .await?;

    // As JSON, with the project it read, and no warning even on a terminal.
    let out = server
        .cli_with(&["login", API_KEY, &server.url, "--json"], &tty)
        .await;
    assert_eq!(out.stderr, "");
    // Its keys in the order Node's CLI wrote them.
    assert_eq!(
        out.stdout,
        [
            "{",
            "  \"name\": \"default\",",
            &format!("  \"apiUrl\": \"{}\",", server.url),
            "  \"isCurrent\": true,",
            "  \"verified\": true,",
            "  \"project\": {",
            &format!("    \"_id\": \"{PROJECT_ID}\","),
            "    \"name\": \"Acme\"",
            "  }",
            "}",
        ]
        .join("\n")
    );
    assert_eq!(
        server.bodies("POST", "/api/project/get-list"),
        vec![project_lookup(); 3]
    );

    // Unverified: no project, and nothing asked.
    let out = server
        .cli_with(
            &["login", UNKNOWN_KEY, &server.url, "--skip-verify", "--json"],
            &rt,
        )
        .await;
    assert_eq!(
        out.stdout,
        format!(
            "{{\n  \"name\": \"default\",\n  \"apiUrl\": \"{}\",\n  \"isCurrent\": true,\n  \"verified\": false\n}}",
            server.url
        )
    );
    assert_eq!(server.bodies("POST", "/api/project/get-list").len(), 3);

    // A key OneUptime does not take is not saved.
    let out = server
        .cli_with(
            &["login", UNKNOWN_KEY, &server.url, "--context-name", "bad"],
            &rt,
        )
        .await;
    assert_eq!(out.exit_code, CliExitCode::AuthError, "{out:?}");
    assert!(
        out.stderr
            .starts_with("Authentication error: API error (400): Invalid API Key"),
        "{out:?}"
    );
    assert!(!rt.config.load()?.contexts.contains_key("bad"));
    Ok(())
}

/// `whoami --check --json` of a CLI older than the server: what OneUptime said of the key,
/// and the warning to update.
#[tokio::test(flavor = "multi_thread")]
async fn whoami_check_json_reports_a_version_mismatch() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let mut rt = server.runtime_with(&[
        ("ONEUPTIME_URL", &server.url),
        ("ONEUPTIME_API_KEY", API_KEY),
    ]);
    rt.cli_version = "18.7.0".to_string();

    let out = server.cli_with(&["whoami", "--check", "--json"], &rt).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    // Its keys in the order Node's CLI wrote them: what it knew, then what --check learnt.
    assert_eq!(
        out.stdout,
        [
            "{",
            "  \"authenticated\": true,",
            &format!("  \"url\": \"{}\",", server.url),
            "  \"apiKey\": \"5e00****00c1\",",
            "  \"context\": null,",
            "  \"cliVersion\": \"18.7.0\",",
            "  \"project\": {",
            &format!("    \"_id\": \"{PROJECT_ID}\","),
            "    \"name\": \"Acme\"",
            "  },",
            &format!("  \"serverVersion\": \"{SERVER_VERSION}\","),
            "  \"versionsMatch\": false",
            "}",
        ]
        .join("\n")
    );
    assert_eq!(
        out.stderr,
        format!(
            "This CLI is 18.7.0, and the OneUptime it talks to is {SERVER_VERSION}. Install the CLI of your OneUptime's version, so its commands match the resources your server has: npm install -g @oneuptime/cli@{SERVER_VERSION}"
        )
    );
    assert_eq!(
        server.bodies("POST", "/api/project/get-list"),
        [project_lookup()]
    );
    // The version is asked without the key.
    let versions: Vec<Option<String>> = server
        .sent()
        .into_iter()
        .filter(|sent| sent.path == "/api/version")
        .map(|sent| sent.api_key)
        .collect();
    assert_eq!(versions, [None]);

    // The same CLI as the server: no warning, and the plain lines.
    let out = server.cli(&["whoami", "--check"]).await;
    assert_eq!(
        (out.exit_code, out.stdout.as_str(), out.stderr.as_str()),
        (
            CliExitCode::Success,
            format!(
                "OneUptime takes this API key.\nURL:     {}\nAPI Key: 5e00****00c1\nProject: Acme ({PROJECT_ID})\nServer:  {SERVER_VERSION}\nCLI:     {SERVER_VERSION}",
                server.url
            )
            .as_str(),
            ""
        )
    );
    Ok(())
}

/// `doctor` with a key OneUptime does not take: the reachability it could check, the
/// authentication it failed, and the admin health OneUptime refused that key.
#[tokio::test(flavor = "multi_thread")]
async fn doctor_fails_auth_when_the_key_is_rejected() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let (status, _) = server
        .ask(
            reqwest::Method::GET,
            "/api/admin/health/doctor",
            UNKNOWN_KEY,
            None,
        )
        .await?;
    assert!(matches!(status, 401 | 403 | 404 | 422), "{status}");

    let out = server.cli_as(UNKNOWN_KEY, &["doctor"]).await;
    assert_eq!(out.exit_code, CliExitCode::AuthError, "{out:?}");
    assert_eq!(
        out.stdout,
        format!(
            "[PASS] credentials: Using {url} (key 5e00****00ff)\n\
             [PASS] reachability: Reachable at {url} (server {SERVER_VERSION}, CLI {SERVER_VERSION})\n\
             [FAIL] authentication: API error (400): Invalid API Key\n\
             [SKIP] server-health: Skipped /api/admin/health/doctor (master admin access required)",
            url = server.url
        )
    );

    // The project's own key passes; this server keeps its health for the master admin.
    let (status, _) = server
        .ask(
            reqwest::Method::GET,
            "/api/admin/health/doctor",
            API_KEY,
            None,
        )
        .await?;
    assert!(matches!(status, 401 | 403 | 404 | 422), "{status}");
    let out = server.cli(&["doctor"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout.lines().skip(1).collect::<Vec<_>>(),
        [
            format!(
                "[PASS] reachability: Reachable at {} (server {SERVER_VERSION}, CLI {SERVER_VERSION})",
                server.url
            ),
            format!("[PASS] authentication: Authenticated for project \"Acme\" ({PROJECT_ID})"),
            "[SKIP] server-health: Skipped /api/admin/health/doctor (master admin access required)"
                .to_string(),
        ]
    );
    Ok(())
}

/// What the server reports of itself to its master admin (`GET /api/admin/health/doctor`):
/// its findings to fix and worth a look, and the checks it could not run.
async fn server_health(server: &RealServer) -> TestResult<Value> {
    let (status, health) = server
        .ask(
            reqwest::Method::GET,
            "/api/admin/health/doctor",
            MASTER_API_KEY,
            None,
        )
        .await?;
    assert_eq!(status, 200, "{health}");
    Ok(health)
}

/// The findings of `health` the doctor lists: those to fix, then those worth a look.
fn listed_findings(health: &Value) -> Vec<Value> {
    let findings = health["findings"].as_array().cloned().unwrap_or_default();
    ["fix", "warn"]
        .iter()
        .flat_map(|level| {
            findings
                .iter()
                .filter(move |finding| finding["level"] == *level)
                .cloned()
        })
        .collect()
}

/// The link the doctor gives a finding: its Admin Dashboard page on this server, else its guide.
fn finding_link(server: &RealServer, finding: &Value) -> Value {
    match (finding["adminPath"].as_str(), finding["guidePath"].as_str()) {
        (Some(admin), _) => json!(format!("{}{admin}", server.url)),
        (None, Some(guide)) => json!(format!("https://oneuptime.com{guide}")),
        (None, None) => Value::Null,
    }
}

/// The master key's doctor lists each finding the server reports, with its fix and link.
#[tokio::test(flavor = "multi_thread")]
async fn doctor_lists_each_server_finding_with_its_fix_and_link() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let health = server_health(&server).await?;
    let listed = listed_findings(&health);
    // Without ClickHouse or queue workers, this server has findings to fix.
    assert!(
        listed.iter().any(|finding| finding["level"] == "fix"),
        "{health}"
    );

    let out = server.cli_as(MASTER_API_KEY, &["doctor"]).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(
        lines.get(..3),
        Some(
            [
                format!("[PASS] credentials: Using {} (key 4d00****00c1)", server.url).as_str(),
                format!(
                    "[PASS] reachability: Reachable at {} (server {SERVER_VERSION}, CLI {SERVER_VERSION})",
                    server.url
                )
                .as_str(),
                format!("[PASS] authentication: Authenticated for project \"Acme\" ({PROJECT_ID})")
                    .as_str(),
            ]
            .as_slice()
        )
    );
    assert!(
        lines
            .get(3)
            .is_some_and(|line| line.starts_with("[FAIL] server-health: The server reports ")),
        "{lines:?}"
    );
    for finding in listed.iter().filter(|finding| finding["level"] == "fix") {
        let to_fix = format!(
            "    To fix: {}: {}",
            finding["title"].as_str().unwrap_or_default(),
            finding["sentence"].as_str().unwrap_or_default()
        );
        let index = lines
            .iter()
            .position(|line| *line == to_fix)
            .ok_or_else(|| format!("{to_fix:?} not in {lines:?}"))?;
        if let (Some(fix), Value::String(link)) = (
            finding["fixSentence"].as_str(),
            finding_link(&server, finding),
        ) {
            assert_eq!(
                lines.get(index + 1).copied(),
                Some(format!("      Fix: {fix} {link}").as_str())
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_json_gives_each_server_finding_its_id_fix_and_link() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let health = server_health(&server).await?;
    let out = server.cli_as(MASTER_API_KEY, &["doctor", "--json"]).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
    // The whole report, each check's keys and each finding's in the order Node's doctor
    // wrote them. The server-health line is the one the doctor prints.
    let said = server.cli_as(MASTER_API_KEY, &["doctor"]).await.stdout;
    let server_health_detail = said
        .lines()
        .find_map(|line| line.strip_prefix("[FAIL] server-health: "))
        .ok_or_else(|| format!("a server-health line in {said}"))?;
    let check = |name: &str, status: &str, detail: &str| -> TestResult<String> {
        Ok(format!(
            r#"{{"name":"{name}","status":"{status}","detail":{}}}"#,
            serde_json::to_string(detail)?
        ))
    };
    let findings: Vec<String> = listed_findings(&health)
        .iter()
        .map(|finding| {
            format!(
                r#"{{"id":{},"level":{},"title":{},"sentence":{},"fix":{},"link":{}}}"#,
                finding["id"],
                finding["level"],
                finding["title"],
                finding["sentence"],
                finding.get("fixSentence").cloned().unwrap_or(Value::Null),
                finding_link(&server, finding),
            )
        })
        .collect();
    let not_checked: Vec<String> = health["unchecked"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            format!(
                r#"{{"check":{},"title":{},"sentence":{}}}"#,
                entry["check"], entry["title"], entry["sentence"]
            )
        })
        .collect();
    let checks = [
        check(
            "credentials",
            "pass",
            &format!("Using {} (key 4d00****00c1)", server.url),
        )?,
        check(
            "reachability",
            "pass",
            &format!(
                "Reachable at {} (server {SERVER_VERSION}, CLI {SERVER_VERSION})",
                server.url
            ),
        )?,
        check(
            "authentication",
            "pass",
            &format!("Authenticated for project \"Acme\" ({PROJECT_ID})"),
        )?,
        format!(
            r#"{{"name":"server-health","status":"fail","detail":{},"findings":[{}],"unchecked":[{}]}}"#,
            serde_json::to_string(server_health_detail)?,
            findings.join(","),
            not_checked.join(",")
        ),
    ];
    assert_eq!(
        out.stdout,
        pretty_json(&format!(
            r#"{{"ok":false,"cliVersion":"{SERVER_VERSION}","checks":[{}]}}"#,
            checks.join(",")
        ))
    );
    let report: Value = serde_json::from_str(&out.stdout)?;
    assert_eq!(report["ok"], json!(false));
    let check = &report["checks"][3];
    assert_eq!(
        (&check["name"], &check["status"]),
        (&json!("server-health"), &json!("fail"))
    );
    let expected: Vec<Value> = listed_findings(&health)
        .iter()
        .map(|finding| {
            json!({
                "id": finding["id"],
                "level": finding["level"],
                "title": finding["title"],
                "sentence": finding["sentence"],
                "fix": finding.get("fixSentence").cloned().unwrap_or(Value::Null),
                "link": finding_link(&server, finding),
            })
        })
        .collect();
    assert_eq!(check["findings"], Value::Array(expected));
    // What could not be checked is what the server could not check: its title, and why.
    let unchecked: Vec<Value> = health["unchecked"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            json!({
                "check": entry["check"],
                "title": entry["title"],
                "sentence": entry["sentence"],
            })
        })
        .collect();
    assert!(!unchecked.is_empty(), "{health}");
    assert_eq!(check["unchecked"], Value::Array(unchecked));
    Ok(())
}
