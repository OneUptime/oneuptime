//! What the CLI asks at a terminal (#14472, finding 7): `delete` asks before it deletes and
//! refuses in a script without `--force`, and `login` asks for the instance and the key.

use crate::support::*;
use ou_cli::CliExitCode;
use serde_json::Value;

const LIVE_INCIDENT: &str =
    r#"SELECT "_id"::text FROM "Incident" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#;

#[tokio::test(flavor = "multi_thread")]
async fn delete_at_a_terminal_asks_first() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let url = server.url.clone();
    let creds = ["--url", url.as_str(), "--api-key", API_KEY, "--no-color"];

    // "n" (or anything but y/yes) keeps the incident.
    let (terminal, asker) = server.at_terminal(&["n"]);
    let mut line = vec!["incident", "delete", INCIDENT_1];
    line.extend(creds);
    let out = server.cli_with(&line, &terminal).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(out.stdout, "Deletion cancelled.");
    assert_eq!(
        asker.asked(),
        [format!(
            "Delete Incident {INCIDENT_1}? This cannot be undone. [y/N] "
        )]
    );
    assert_eq!(server.texts(LIVE_INCIDENT, INCIDENT_1).await?.len(), 1);

    // "yes" deletes it.
    let (terminal, _) = server.at_terminal(&["yes"]);
    let out = server.cli_with(&line, &terminal).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        format!("Incident {INCIDENT_1} deleted successfully.")
    );
    assert!(server.texts(LIVE_INCIDENT, INCIDENT_1).await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_in_a_script_needs_force() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server.cli(&["incident", "delete", INCIDENT_2]).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
    assert!(
        out.stderr.contains(&format!(
            "Refusing to delete Incident {INCIDENT_2} in non-interactive mode without --force (or --yes)."
        )),
        "{out:?}"
    );
    assert_eq!(server.texts(LIVE_INCIDENT, INCIDENT_2).await?.len(), 1);

    let out = server
        .cli(&["incident", "delete", INCIDENT_2, "--yes", "--json"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        format!("{{\n  \"_id\": \"{INCIDENT_2}\",\n  \"deleted\": true\n}}")
    );
    assert!(server.texts(LIVE_INCIDENT, INCIDENT_2).await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn login_at_a_terminal_asks_for_the_instance_and_the_key() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let (terminal, asker) = server.at_terminal(&[&server.url, API_KEY]);
    let out = server
        .cli_with(
            &["login", "--context-name", "acme", "--no-color"],
            &terminal,
        )
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        asker.asked(),
        [
            "OneUptime instance URL [https://oneuptime.com]: ".to_string(),
            "API key: ".to_string()
        ]
    );
    assert_eq!(
        out.stdout,
        format!(
            "Logged in successfully. Context \"acme\" is now active.\nContext: acme\nHost:    {}\nProject: Acme ({PROJECT_ID})",
            server.url
        )
    );
    // The saved context is the one the next command uses.
    let out = server
        .cli_with(
            &["incident", "get", INCIDENT_3, "-o", "json"],
            &server.runtime(),
        )
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    let incident: Value = serde_json::from_str(&out.stdout)?;
    assert_eq!(incident["title"], Value::String("Login failed".to_string()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn login_in_a_script_asks_nothing() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server.cli_with(&["login"], &server.runtime()).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
    assert!(out.stderr.contains("Instance URL is required."), "{out:?}");
    let out = server
        .cli_with(&["login", "--url", &server.url], &server.runtime())
        .await;
    assert_eq!(out.exit_code, CliExitCode::AuthError, "{out:?}");
    assert!(out.stderr.contains("API key is required."), "{out:?}");
    Ok(())
}
