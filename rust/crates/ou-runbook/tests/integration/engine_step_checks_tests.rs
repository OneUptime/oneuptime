//! What keeps a step from being sent to a Runner (#17146): a step that could not be carried out
//! fails as its turn comes and says what to do, in Node's words, instead of waiting for a Runner
//! until its time to be taken is up.

use crate::engine_step_type_tests::{outcomes, runs, Runs};
use crate::runs_at_work_tests::{database, runner, Server};
use chrono::Utc;
use ou_runbook::{
    RunbookExecutionStatus, RunbookStep, RunbookStepExecutionStatus, RunbookVariableRecord,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A step as it is stored, and why Node's `runSshStep` and `runKubernetesStep` do not send it.
#[derive(Deserialize)]
struct Refused {
    #[serde(rename = "type")]
    step_type: String,
    config: Value,
    why: String,
}

fn step(step_type: &str, config: Value) -> Value {
    json!({ "id": "work", "order": 0, "type": step_type, "title": "Do the work", "config": config })
}

/// A plain variable of a project, or a secret one.
fn variable(project_id: Uuid, name: &str, is_secret: bool, value: &str) -> RunbookVariableRecord {
    let value = Some(value.to_string()).filter(|value| !value.is_empty());
    let (value, secret_value) = if is_secret {
        (None, value)
    } else {
        (value, None)
    };
    RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: name.to_string(),
        is_secret,
        value,
        secret_value,
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: Vec::new(),
    }
}

/// Runs one step while no Runner is there to take a job, and wants it to fail at once for `why`.
async fn is_refused(runs: &Runs, step: Value, why: &str) -> TestResult {
    let run = runs.run(json!([step])).await?;
    assert_eq!(
        outcomes(&run),
        [(RunbookStepExecutionStatus::Failed, Some(why))],
        "{step}"
    );
    assert_eq!(run.status, RunbookExecutionStatus::Failed, "{step}");
    let reason = format!("Step \"Do the work\" failed: {why}");
    assert_eq!(run.status_message, Some(reason), "{step}");
    assert!(runs.jobs_of(&run).is_empty(), "{step}");
    Ok(())
}

#[tokio::test]
async fn a_step_that_cannot_run_as_it_is_written_says_why_at_once() -> TestResult {
    let refused: Vec<Refused> =
        serde_json::from_str(include_str!("../fixtures/node_step_checks.json"))?;
    assert_eq!(refused.len(), 21);
    let runs = runs();
    for Refused {
        step_type,
        config,
        why,
    } in refused
    {
        is_refused(&runs, step(&step_type, config), &why).await?;
    }

    // A host key that is no text is no missing one: the machine is not signed in to unchecked.
    let numbered = json!({
        "host": "db.example.com", "username": "deploy", "signIn": "{{global.variables.KEY}}",
        "script": "uptime", "hostKey": 5,
    });
    let why = "This SSH step's Host key has a line that is neither a SHA256 fingerprint nor a public key, so it was not run. Open the step and put the machine's SHA256 fingerprint, or its public key as ssh-keyscan prints it, one per line.";
    is_refused(&runs, step("SSH", numbered), why).await?;

    // The text a step names its Runner by is still there when its run is read again.
    let bash = step("Bash", json!({ "script": "uptime", "agentId": "web-1" }));
    let read: RunbookStep = serde_json::from_value(bash)?;
    let why = "This Bash step names its Runner by \"web-1\", which is not a Runner ID. Open the step and pick its Runner again.";
    is_refused(&runs, serde_json::to_value(&read)?, why).await
}

#[tokio::test]
async fn a_step_that_names_a_variable_it_cannot_have_says_which_at_once() -> TestResult {
    let runs = runs();
    for variable in [
        variable(runs.project_id, "HOST", false, "db.example.com"),
        variable(runs.project_id, "KEY", true, "a key"),
        variable(runs.project_id, "EMPTY", true, ""),
    ] {
        runs.engine.upsert_runbook_variable(variable);
    }
    let own = Uuid::new_v4();
    let machine = |sign_in: &str| {
        json!({
            "agentId": own, "host": "{{global.variables.HOST}}", "username": "deploy",
            "signIn": sign_in, "script": "uptime",
        })
    };
    let bash = json!({
        "agentId": own,
        "script": "deploy {{global.variables.REGION}} {{global.variables.HOST}} {{local.variables.STAGE}}",
    });
    let kubectl = |kubeconfig: &str| json!({ "agentId": own, "kubeconfig": kubeconfig, "script": "kubectl get pods" });
    for (step_type, config, problem) in [
        (
            "Bash",
            bash,
            "there is no global variable named \"REGION\" (Runbooks → Settings → Global Variables); this runbook has no variable named \"STAGE\" (the runbook's Settings → Variables)",
        ),
        (
            "JavaScript",
            json!({ "script": "return '{{global.variables.REGION}}';" }),
            "there is no global variable named \"REGION\" (Runbooks → Settings → Global Variables)",
        ),
        (
            "SSH",
            machine("{{global.variables.HOST}}"),
            "\"HOST\" is not a secret variable (keep a key, a password or a kubeconfig in a secret variable)",
        ),
        (
            "SSH",
            machine("{{global.variables.EMPTY}}"),
            "the secret \"EMPTY\" has no value (replace its value)",
        ),
        (
            "Kubernetes",
            kubectl("{{global.variables.HOST}}"),
            "\"HOST\" is not a secret variable (keep a key, a password or a kubeconfig in a secret variable)",
        ),
    ] {
        let why = format!("This step names variables it cannot use, so it was not run: {problem}.");
        is_refused(&runs, step(step_type, config), &why).await?;
    }

    // With what they name there, they wait for their Runner.
    for (step_type, config) in [
        ("SSH", machine("{{global.variables.KEY}}")),
        ("Kubernetes", kubectl("{{global.variables.KEY}}")),
        ("Kubernetes", kubectl("")),
    ] {
        let run = runs.run(json!([step(step_type, config)])).await?;
        assert_eq!(
            run.status,
            RunbookExecutionStatus::WaitingOnRunner,
            "{step_type}"
        );
        assert_eq!(runs.jobs_of(&run).len(), 1, "{step_type}");
    }
    Ok(())
}

/// The variables are looked up as they are kept. While they cannot be read, the step is neither
/// refused for one that is there nor sent without the look.
#[tokio::test]
async fn a_step_is_refused_only_for_what_the_database_says_is_missing() -> TestResult {
    let Some((_db, pool, project)) = database().await? else {
        return Ok(());
    };
    let server = Server::new(&pool, "checks").await?;
    let runner = runner(&server, project).await?;
    let engine = server.state.engine();
    let deploy = json!({ "agentId": runner, "script": "deploy {{global.variables.REGION}}" });
    let deploy = json!([step("Bash", deploy)]);
    let jobs = || async {
        let sql = r#"SELECT count(*) FROM "RunnerJob""#;
        sqlx::query_scalar::<_, i64>(sql).fetch_one(&pool).await
    };

    let run = server.start(project, deploy.clone()).await?;
    let run = engine.run_execution(run, Utc::now()).await?;
    let why = "This step names variables it cannot use, so it was not run: there is no global variable named \"REGION\" (Runbooks → Settings → Global Variables).";
    assert_eq!(
        outcomes(&run),
        [(RunbookStepExecutionStatus::Failed, Some(why))]
    );
    assert_eq!(jobs().await?, 0);

    let region = variable(project, "REGION", false, "eu-west-1");
    server
        .state
        .store()
        .upsert_runbook_variable(&region)
        .await?;
    let run = server.start(project, deploy).await?;
    sqlx::query(r#"ALTER TABLE "RunbookVariable" RENAME TO "RunbookVariable away""#)
        .execute(&pool)
        .await?;
    assert!(engine.run_execution(run, Utc::now()).await.is_err());
    assert_eq!(server.row(run).await?["status"], "Running");
    assert_eq!(jobs().await?, 0);
    sqlx::query(r#"ALTER TABLE "RunbookVariable away" RENAME TO "RunbookVariable""#)
        .execute(&pool)
        .await?;
    let run = engine.run_execution(run, Utc::now()).await?;
    assert_eq!(run.status, RunbookExecutionStatus::WaitingOnRunner);
    assert_eq!(jobs().await?, 1);
    Ok(())
}
