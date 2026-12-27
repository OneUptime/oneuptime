//! A kubectl fix of what Argo CD declares gets the pull request that makes it last where the
//! workload is declared (`GitOpsLastingFixTrigger`): proposed on the fix's card as the change
//! runs, and asked of Code on OneUptime's own once the fix's verification ended and the
//! project lets OneUptime AI open fix pull requests; withdrawn when the fix was rolled back.
//! The cluster's agent and GitHub's API answer on this machine; what is checked is the fix's
//! plan, the Code task, and the incident's feed and channels.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::declared_code_change::lasting_git_ops_change;
use ou_ai::auto_remediation::git_ops::{CommandGitOps, RevertWatch};
use ou_ai::auto_remediation::verifier::verify_remediations;
use ou_ai::auto_remediation::RemediationServices;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::GitHubApp;
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::commands::{approved, Answers, Cluster, SCALE, SCALE_BACK};
use crate::support::{TestResult, World};

const DASHBOARD: &str = "https://oneuptime.test/dashboard";
const ENCRYPTION_SECRET: &str = "lasting-fix-encryption";
const RUNNER_KEY: &str = "lasting-fix-runner-key-0123456789";
/// What declares the cluster's deployment, as the fix's plan names it.
const OWNER: &str = "Argo CD Application \"shop\"";
/// The repository that declares it.
const SHOP_DEPLOY: &str = "acme/shop-deploy";
/// What a task for a private record is told last.
const PRIVATE_LINE: &str = "- Keep the pull request title and description strictly focused on the technical Kubernetes/GitOps configuration change; do not include private incident or alert details.";

/// GitOps code in the repositories the project connected: `shop-deploy` declares the checkout
/// deployment, `web` is an application's code, and `manifests` declares it as `shop-deploy` does.
async fn github() -> TestResult<GitHubApp> {
    async fn answer(method: Method, uri: axum::http::Uri) -> (StatusCode, axum::Json<Value>) {
        let asked = uri.path_and_query().map_or("", |asked| asked.as_str());
        let tree = |paths: &[&str]| {
            let blobs: Vec<Value> = paths
                .iter()
                .map(|path| json!({ "type": "blob", "path": path }))
                .collect();
            json!({ "tree": blobs })
        };
        let found = match (method.as_str(), asked) {
            ("POST", "/app/installations/4242/access_tokens") => json!({ "token": "ghs-lasting" }),
            ("GET", "/repos/acme/shop-deploy/git/trees/main?recursive=1")
            | ("GET", "/repos/acme/manifests/git/trees/main?recursive=1") => {
                tree(&["README.md", "apps/checkout/deployment.yaml"])
            }
            ("GET", "/repos/acme/web/git/trees/main?recursive=1") => tree(&["src/index.ts"]),
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": "Not Found" })),
                )
            }
        };
        (StatusCode::OK, axum::Json(found))
    }

    let router = Router::new().fallback(answer);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "could not make an RSA key")?;
    let der: aws_lc_rs::encoding::Pkcs8V1Der<'static> =
        aws_lc_rs::encoding::AsDer::as_der(&key).map_err(|_| "could not encode the key")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der.as_ref())
    );
    Ok(GitHubApp::new("10001", pem).with_api_base(format!("http://{address}")))
}

/// The world's project connected to Code: GitHub's installation, an LLM provider, a Runner of
/// its own, and the repositories `names` (of `shop-deploy`, `web` and `manifests`) - each one's
/// id by name. And the jobs' services, asking in Code there.
async fn connected(
    world: &World,
    names: &[&str],
) -> TestResult<(RemediationServices, Vec<(String, Uuid)>)> {
    let pool = &world.pool;
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '4242' WHERE "_id" = $1"#)
        .bind(world.project_id)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (version, "projectId", name, slug, "llmType", "modelName",
               "isDefault")
           VALUES (1, $1, 'Own model', 'own-model', 'OpenAI', 'gpt-4o-mini', true)"#,
    )
    .bind(world.project_id)
    .execute(pool)
    .await?;
    let runner: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "isGlobalRunner",
               "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES (1, $1, 'CI Runner', 'ci-runner', $2, false, false, true, true, now())
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(ou_crypto::encrypt(RUNNER_KEY, ENCRYPTION_SECRET))
    .fetch_one(pool)
    .await?;
    let mut repositories = Vec::new();
    for name in names {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "organizationName",
                   "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId",
                   "mainBranchName", "runnerId")
               VALUES (1, $1, $2, $2, 'acme', $2, 'GitHub', '4242', 'main', $3)
               RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(name)
        .bind(runner)
        .fetch_one(pool)
        .await?;
        repositories.push(((*name).to_string(), id));
    }
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let code = CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::default()),
        db,
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    )
    .with_github_app(Arc::new(github().await?))
    .with_dashboard_url(DASHBOARD);
    let services = world.services.clone().with_code(Some(Arc::new(code)));
    Ok((services, repositories))
}

/// The id of the repository `name`.
fn id_of(repositories: &[(String, Uuid)], name: &str) -> TestResult<Uuid> {
    repositories
        .iter()
        .find(|(each, _)| each == name)
        .map(|(_, id)| *id)
        .ok_or_else(|| format!("no repository {name}").into())
}

/// The fix's step 1 as its plan keeps it.
async fn step(world: &World, fix_id: Uuid) -> TestResult<Value> {
    Ok(world.fix(fix_id).await?["commandPlan"]["commands"][0].take())
}

/// The Code tasks asked for the fix: their ids, repositories, askers and task contexts.
async fn tasks_of(
    world: &World,
    fix_id: Uuid,
) -> TestResult<Vec<(Uuid, Uuid, Option<Uuid>, Value)>> {
    Ok(sqlx::query_as(
        r#"SELECT "_id", "codeRepositoryId", "userId", "taskContext" FROM "AIRun"
           WHERE "triggeredByAutoRemediationSuggestionId" = $1 AND "runType" = 'CodeFix'
             AND "codeFixTaskType" = 'CodeRequest' AND status = 'Queued'
           ORDER BY "createdAt""#,
    )
    .bind(fix_id)
    .fetch_all(&world.pool)
    .await?)
}

/// What the incident's feed says of the fix's lasting pull request, the first first.
async fn lasting_notes(world: &World) -> TestResult<Vec<String>> {
    Ok(world
        .incident_feed()
        .await?
        .into_iter()
        .map(|entry| entry.markdown)
        .filter(|markdown| markdown.contains("lasting GitOps pull request"))
        .collect())
}

/// What the scale changed, in words, as the step that ran says it.
const SENTENCE: &str = "Set spec.replicas to 4 on deployment/checkout in namespace shop";

/// The change of a step as its plan keeps it, in words.
fn sentence_of(step: &Value) -> TestResult<String> {
    let git_ops = CommandGitOps::parse(step.get("gitOps"));
    let watch = RevertWatch::parse(step.get("revertWatch"));
    let change = lasting_git_ops_change(SCALE, git_ops.as_ref(), watch.as_ref())
        .ok_or("the scale is a change the code declares")?;
    Ok(change.sentence)
}

/// The proposal's note as the scale ran.
fn proposed_note(sentence: &str) -> String {
    format!("OneUptime AI matched {SHOP_DEPLOY} as the owning GitOps repository (the live kubectl change is temporary under GitOps reconciliation). Open the remediation card to approve the lasting GitOps pull request with one click: {sentence}.")
}

/// The approved scale of the checkout deployment, run by the cluster's agent: Argo CD declares
/// what it changes.
async fn scaled(world: &World, services: &RemediationServices) -> TestResult<(Cluster, Uuid)> {
    let cluster = Cluster::new(world, "RequireApproval", Answers::new()).await?;
    let fix_id = approved(world, &[cluster.command(1, SCALE, Some(SCALE_BACK))]).await?;
    run_approved_plan(services, fix_id).await;
    assert_eq!(cluster.ran(), [SCALE]);
    Ok((cluster, fix_id))
}

/// The service came back, and then Argo CD put the scale back: the fix did not hold, and is not
/// undone.
async fn put_back(
    world: &World,
    services: &RemediationServices,
    cluster: &Cluster,
    monitor: Uuid,
) -> TestResult {
    world.bring_up(monitor).await?;
    let now = Utc::now();
    let watched = verify_remediations(services, now + Duration::minutes(3), &|| true).await?;
    assert_eq!(watched.waiting, 1);
    cluster.sync();
    let settled = verify_remediations(services, now + Duration::minutes(8), &|| true).await?;
    assert_eq!(settled.failed, 1);
    assert_eq!(cluster.ran(), [SCALE]);
    Ok(())
}

#[tokio::test]
async fn a_change_argo_cd_puts_back_is_proposed_as_it_runs_and_asked_of_code_once_its_verification_ended(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let (services, repositories) = connected(&world, &["shop-deploy", "web"]).await?;
    let shop_deploy = id_of(&repositories, "shop-deploy")?;

    // As it ran: Argo CD puts the scale back on its own, so its lasting pull request is
    // proposed - the fix is still watched.
    let (cluster, fix_id) = scaled(&world, &services).await?;
    let sentence = sentence_of(&step(&world, fix_id).await?)?;
    assert_eq!(sentence, SENTENCE);
    let proposed = step(&world, fix_id).await?["gitOpsLastingFix"].take();
    assert_eq!(
        (
            &proposed["status"],
            &proposed["triggerReason"],
            &proposed["repositoryId"],
            &proposed["repositoryFullName"],
            &proposed["matchedPaths"],
        ),
        (
            &json!("proposed"),
            &json!("temporary-mutation"),
            &json!(shop_deploy.to_string()),
            &json!(SHOP_DEPLOY),
            &json!(["apps/checkout/deployment.yaml"]),
        )
    );
    assert!(proposed["triggeredAt"].is_string() && proposed["taskId"].is_null());
    assert_eq!(lasting_notes(&world).await?, [proposed_note(&sentence)]);
    assert_eq!(tasks_of(&world, fix_id).await?.len(), 0);

    // Argo CD put it back: once the verification ended, the pull request is asked of Code.
    put_back(&world, &services, &cluster, monitor).await?;
    let tasks = tasks_of(&world, fix_id).await?;
    let [(task_id, repository_id, user_id, context)] = &tasks[..] else {
        return Err(format!("one task was expected: {tasks:?}").into());
    };
    assert_eq!((*repository_id, *user_id), (shop_deploy, None));
    assert_eq!(
        context["declaredCodeChange"],
        json!({
            "suggestionId": fix_id.to_string(),
            "sequence": 1,
            "resourceType": "KubernetesCluster",
            "resourceId": cluster.id.to_string(),
            "command": SCALE,
            "managedAsCode": OWNER,
        })
    );
    let message = context["request"]["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with(&format!(
            "{sentence}, in the GitOps configuration ({OWNER}) that declares it, and open a pull request with that change."
        )) && message.contains(&format!(
            "OneUptime AI ran `{SCALE}` on the live cluster, and verification observed that {OWNER} put the changed field(s) back to what git declares."
        )) && message.contains("Likely files in this repository:\n- `apps/checkout/deployment.yaml`")
            && !message.contains(PRIVATE_LINE),
        "{message}"
    );
    // The incident, as OneUptime reads it, is the task's context.
    let items = context["request"]["context"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(
        items[0]
            .to_string()
            .contains(&world.incident_id.to_string()),
        "{items:?}"
    );
    let lasting = step(&world, fix_id).await?["gitOpsLastingFix"].take();
    assert_eq!(
        (
            &lasting["status"],
            &lasting["triggerReason"],
            &lasting["taskId"],
            &lasting["repositoryFullName"],
        ),
        (
            &json!("enqueued"),
            &json!("controller-put-back"),
            &json!(task_id.to_string()),
            &json!(SHOP_DEPLOY),
        )
    );
    let queued = format!(
        "OneUptime AI queued a lasting GitOps pull request in {SHOP_DEPLOY} because the GitOps controller reverted the live kubectl change: {sentence}. [View the task]({DASHBOARD}/{}/code/tasks/{task_id})",
        world.project_id
    );
    assert_eq!(
        lasting_notes(&world).await?,
        [proposed_note(&sentence), queued.clone()]
    );
    let told: Vec<String> = world
        .channels
        .posted()
        .into_iter()
        .map(|message| message.markdown)
        .filter(|markdown| markdown.contains("lasting GitOps pull request"))
        .collect();
    assert_eq!(told, [proposed_note(&sentence), queued]);

    // Settled once: nothing more is asked.
    verify_remediations(&services, Utc::now() + Duration::minutes(30), &|| true).await?;
    assert_eq!(tasks_of(&world, fix_id).await?.len(), 1);
    assert_eq!(lasting_notes(&world).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn where_the_project_does_not_let_ai_open_fix_pull_requests_it_stays_proposed() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    sqlx::query(
        r#"UPDATE "Project" SET "enableAutomaticIncidentRemediation" = FALSE WHERE "_id" = $1"#,
    )
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;
    let monitor = world.monitor_down().await?;
    let (services, _) = connected(&world, &["shop-deploy", "web"]).await?;
    let sentence = SENTENCE;

    let (cluster, fix_id) = scaled(&world, &services).await?;
    put_back(&world, &services, &cluster, monitor).await?;

    // Proposed as it ran, and not again: a person opens it from the fix's card.
    assert_eq!(tasks_of(&world, fix_id).await?.len(), 0);
    let lasting = step(&world, fix_id).await?["gitOpsLastingFix"].take();
    assert_eq!(
        (&lasting["status"], &lasting["triggerReason"]),
        (&json!("proposed"), &json!("temporary-mutation"))
    );
    assert_eq!(lasting_notes(&world).await?, [proposed_note(sentence)]);
    Ok(())
}

/// The lasting pull request names the rule that lets it open, whose notes its agent reads.
#[tokio::test]
async fn a_lasting_pull_request_names_the_rule_that_lets_it_open() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let (services, _) = connected(&world, &["shop-deploy", "web"]).await?;
    let rule = world.ai_rule("Incident", "Fix checkout").await?;

    let (cluster, fix_id) = scaled(&world, &services).await?;
    put_back(&world, &services, &cluster, monitor).await?;

    let tasks = tasks_of(&world, fix_id).await?;
    let [(_, _, _, context)] = &tasks[..] else {
        return Err(format!("one task was expected: {tasks:?}").into());
    };
    assert_eq!(context["aiRuleIds"], json!([rule]), "{context}");
    Ok(())
}

/// The fix on the cluster is no single rule's: a repository that the rule which let it start keeps
/// out is not proposed either (#20548).
#[tokio::test]
async fn a_repository_that_the_matching_rule_keeps_out_is_not_proposed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let (services, repositories) = connected(&world, &["shop-deploy", "web"]).await?;
    let rule = world.ai_rule("Incident", "Fix checkout").await?;
    sqlx::query(
        r#"WITH rule AS (
               UPDATE "AutoRemediationRule" SET "openCodeFixPullRequests" = FALSE
                WHERE "_id" = $1 RETURNING "_id")
           INSERT INTO "AutoRemediationRuleCodeRepository"
                  ("autoRemediationRuleId", "codeRepositoryId")
           SELECT "_id", $2 FROM rule"#,
    )
    .bind(rule)
    .bind(id_of(&repositories, "web")?)
    .execute(&world.pool)
    .await?;

    let (_, fix_id) = scaled(&world, &services).await?;
    assert_eq!(step(&world, fix_id).await?["gitOpsLastingFix"], Value::Null);
    assert_eq!(lasting_notes(&world).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_fix_that_was_rolled_back_has_its_proposal_withdrawn_once() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let (services, _) = connected(&world, &["shop-deploy", "web"]).await?;
    let sentence = SENTENCE;

    let (cluster, fix_id) = scaled(&world, &services).await?;
    // The service never came back: the scale is undone.
    let after_its_window = Utc::now() + Duration::minutes(16);
    let settled = verify_remediations(&services, after_its_window, &|| true).await?;
    assert_eq!(settled.failed, 1);
    assert_eq!(cluster.ran(), [SCALE, SCALE_BACK]);

    assert_eq!(tasks_of(&world, fix_id).await?.len(), 0);
    let lasting = step(&world, fix_id).await?["gitOpsLastingFix"].take();
    assert_eq!(
        (&lasting["status"], &lasting["repositoryFullName"]),
        (&json!("withdrawn"), &json!(SHOP_DEPLOY))
    );
    let withdrawn = format!(
        "OneUptime AI withdrew the lasting GitOps pull request it proposed in {SHOP_DEPLOY}: {sentence}. This fix did not work and was rolled back, so no pull request is opened to keep its change. If you still want the change, ask for it in Code."
    );
    assert_eq!(
        lasting_notes(&world).await?,
        [proposed_note(sentence), withdrawn]
    );
    verify_remediations(&services, after_its_window + Duration::minutes(15), &|| {
        true
    })
    .await?;
    assert_eq!(lasting_notes(&world).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_private_incident_is_left_out_of_its_lasting_pull_request() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1"#)
        .bind(world.incident_id)
        .execute(&world.pool)
        .await?;
    let monitor = world.monitor_down().await?;
    let (services, _) = connected(&world, &["shop-deploy", "web"]).await?;

    let (cluster, fix_id) = scaled(&world, &services).await?;
    assert_eq!(
        step(&world, fix_id).await?["gitOpsLastingFix"]["redactedPrivateRecord"],
        json!(true)
    );
    put_back(&world, &services, &cluster, monitor).await?;

    let tasks = tasks_of(&world, fix_id).await?;
    let [(_, _, _, context)] = &tasks[..] else {
        return Err(format!("one task was expected: {tasks:?}").into());
    };
    // The change alone: nothing of the incident.
    assert_eq!(context["request"]["context"], json!([]));
    let message = context["request"]["message"].as_str().unwrap_or_default();
    assert!(message.ends_with(PRIVATE_LINE), "{message}");
    assert!(!message.contains("Checkout is down"), "{message}");
    let lasting = step(&world, fix_id).await?["gitOpsLastingFix"].take();
    assert_eq!(
        (&lasting["status"], &lasting["redactedPrivateRecord"]),
        (&json!("enqueued"), &json!(true))
    );
    Ok(())
}

#[tokio::test]
async fn nothing_is_asked_where_two_repositories_declare_the_workload_alike() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let (services, _) = connected(&world, &["shop-deploy", "manifests", "web"]).await?;

    let (cluster, fix_id) = scaled(&world, &services).await?;
    put_back(&world, &services, &cluster, monitor).await?;

    // Neither is evidently the one: nothing is proposed, and nothing asked.
    assert_eq!(tasks_of(&world, fix_id).await?.len(), 0);
    assert_eq!(step(&world, fix_id).await?["gitOpsLastingFix"], Value::Null);
    assert_eq!(lasting_notes(&world).await?, Vec::<String>::new());
    Ok(())
}
