//! A step of OneUptime AI's fix that a GitOps controller would put back, asked for in the code
//! that declares its workload, over live PostgreSQL - the routes the fix's card calls
//! (`/api/auto-remediation/declared-code-owner`, `/declared-code-change` and
//! `/declared-code-changes`, Node's `DeclaredCodeChanges`), checked by what they answered and
//! what they wrote: the repositories the dialog offers, each the reader may read; the Code task a
//! pull request is asked as, its request, its context and its link to the fix; the note on the
//! incident's feed and in its channels; a second ask that writes nothing; and each step's task as
//! it stands. And every refusal, after which nothing is written.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::auto_remediation::pull_request_notes::{FixPullRequestNotes, PullRequestOpened};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::{
    build_code_task_router, CodeTaskApiState, CODE_TASK_ASK_REFUSED_MESSAGE,
    CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE, DECLARED_CODE_NOT_DECLARED_MESSAGE,
    DECLARED_CODE_NOT_LASTING_MESSAGE, DECLARED_CODE_REPOSITORY_REQUIRED_MESSAGE,
    DECLARED_CODE_ROLLED_BACK_MESSAGE, DECLARED_CODE_SEQUENCE_MESSAGE,
    DECLARED_CODE_STEP_NOT_FOUND_MESSAGE,
};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::GitHubApp;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceUpdateKind,
};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ: &str = "dec0de00-0000-4000-8000-000000000001";
const OTHER_PROJ: &str = "dec0de00-0000-4000-8000-000000000002";
const OWNER: &str = "dec0de00-0000-4000-8000-0000000000a1";
const MEMBER: &str = "dec0de00-0000-4000-8000-0000000000a2";
const CANNOT_EDIT: &str = "dec0de00-0000-4000-8000-0000000000a3";
const REPO_DEPLOY: &str = "dec0de00-0000-4000-8000-0000000000b1";
const REPO_MANIFESTS: &str = "dec0de00-0000-4000-8000-0000000000b2";
const REPO_WEB: &str = "dec0de00-0000-4000-8000-0000000000b3";
const REPO_PLATFORM: &str = "dec0de00-0000-4000-8000-0000000000b4";
const REPO_ELSEWHERE: &str = "dec0de00-0000-4000-8000-0000000000b5";
const LABEL: &str = "dec0de00-0000-4000-8000-0000000000c9";
const RUNNER: &str = "dec0de00-0000-4000-8000-0000000000e1";
const AGENT: &str = "dec0de00-0000-4000-8000-0000000000e2";
const CLUSTER: &str = "dec0de00-0000-4000-8000-0000000000e3";
const INCIDENT: &str = "dec0de00-0000-4000-8000-0000000000f1";
const PRIVATE_INCIDENT: &str = "dec0de00-0000-4000-8000-0000000000f2";
const OTHER_INCIDENT: &str = "dec0de00-0000-4000-8000-0000000000f3";
const SECRET: &str = "declared-code-changes-live-secret";
const ENCRYPTION_SECRET: &str = "declared-code-changes-live-encryption";
const RUNNER_KEY: &str = "declared-code-changes-runner-key-0123456789";
const DASHBOARD: &str = "https://oneuptime.test/dashboard";
const SCALE: &str = "kubectl scale deployment/checkout --replicas=4 -n shop";

/// What every GitOps request ends with.
const INSTRUCTIONS: &str = "Instructions:\n- Locate the Kubernetes manifest, Helm chart values file (`values*.yaml`), Flux `HelmRelease`/`Kustomization`, Argo CD `Application`, or Kustomize overlay declaring this workload and environment.\n- Apply only the declared-field change corresponding to the kubectl command above, scoped to this workload and environment. Do not modify unrelated services or environments.\n- If the field is intentionally managed by an autoscaler (HPA/VPA) or ignored by the GitOps controller rather than declared in git, change nothing and explain why.";

/// What a private record's request ends with.
const PRIVATE_LINE: &str = "- Keep the pull request title and description strictly focused on the technical Kubernetes/GitOps configuration change; do not include private incident or alert details.";

const FIX_NOT_FOUND: &str =
    "Auto-remediation suggestion not found (or you do not have access to it).";

/// The incident's channels, and what was posted in them.
#[derive(Debug, Default)]
struct Channels {
    posted: Mutex<Vec<WorkspaceMessage>>,
}

#[async_trait]
impl WorkspaceMessaging for Channels {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

/// GitHub's API for the project's installation: its token, and the files of each repository on
/// its main branch.
async fn github() -> Result<GitHubApp, Box<dyn std::error::Error>> {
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
            ("POST", "/app/installations/4242/access_tokens") => json!({ "token": "ghs-declared" }),
            ("GET", "/repos/acme/shop-deploy/git/trees/main?recursive=1") => {
                tree(&["apps/checkout/deployment.yaml"])
            }
            ("GET", "/repos/acme/manifests/git/trees/main?recursive=1") => {
                tree(&["README.md", "apps/checkout/deployment.yaml"])
            }
            ("GET", "/repos/acme/platform/git/trees/main?recursive=1") => {
                tree(&["clusters/prod/checkout/values.yaml"])
            }
            ("GET", "/repos/acme/web/git/trees/main?recursive=1") => tree(&["src/index.ts"]),
            ("GET", "/repos/acme/infra/git/trees/main?recursive=1") => {
                tree(&["README.md", "terraform/ecs.tf"])
            }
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

async fn seed(pool: &PgPool) -> TestResult {
    let runner_key = ou_crypto::encrypt(RUNNER_KEY, ENCRYPTION_SECRET);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Maya Chen', 'maya@example.com', 'maya-declared', 1, now(), now()),
                  ('{MEMBER}', 'Sam Member', 'sam@example.com', 'sam-declared', 1, now(), now()),
                  ('{CANNOT_EDIT}', 'Ira Reader', 'ira@example.com', 'ira-declared', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "enableAi", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Shop', 'shop-declared', '4242', true, 1, now(), now()),
                  ('{OTHER_PROJ}', 'Elsewhere', 'elsewhere-declared', '4243', true, 1, now(), now());
           INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES (gen_random_uuid(), 1, '{PROJ}', 'Own model', 'own-model-declared', 'OpenAI', 'gpt-4o-mini', true);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ('{RUNNER}', 1, '{PROJ}', 'CI Runner', 'ci-runner-declared', '{runner_key}', false, false, true, true, now());
           INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{LABEL}', 1, '{PROJ}', 'platform', 'platform-declared', '#000000');
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "runnerId", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_DEPLOY}', '{PROJ}', 'shop-deploy', 'shop-deploy-declared', 'acme', 'shop-deploy', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_MANIFESTS}', '{PROJ}', 'manifests', 'manifests-declared', 'acme', 'manifests', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_WEB}', '{PROJ}', 'web', 'web-declared', 'acme', 'web', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_PLATFORM}', '{PROJ}', 'platform', 'platform-declared', 'acme', 'platform', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_ELSEWHERE}', '{OTHER_PROJ}', 'elsewhere', 'elsewhere-declared', 'acme', 'elsewhere', 'GitHub', '4243', 'main', NULL, 1, now(), now());
           INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId") VALUES ('{REPO_PLATFORM}', '{LABEL}');
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('dec0de00-0000-4000-8000-0000000000d1', 1, '{PROJ}', 'Created', 'created-declared', '#ef4444', 1, true, false),
                  ('dec0de00-0000-4000-8000-0000000000d3', 1, '{OTHER_PROJ}', 'Created', 'created-elsewhere', '#ef4444', 1, true, false);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('dec0de00-0000-4000-8000-0000000000d2', 1, '{PROJ}', 'Sev1', 'sev1-declared', '#ef4444', 1),
                  ('dec0de00-0000-4000-8000-0000000000d4', 1, '{OTHER_PROJ}', 'Sev1', 'sev1-elsewhere', '#ef4444', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "isPrivate")
           VALUES ('{INCIDENT}', 1, '{PROJ}', 'Checkout is down', 'checkout-down-declared', 'dec0de00-0000-4000-8000-0000000000d1', 'dec0de00-0000-4000-8000-0000000000d2', 12, false),
                  ('{PRIVATE_INCIDENT}', 1, '{PROJ}', 'Payments leak card numbers', 'payments-declared', 'dec0de00-0000-4000-8000-0000000000d1', 'dec0de00-0000-4000-8000-0000000000d2', 13, true),
                  ('{OTHER_INCIDENT}', 1, '{OTHER_PROJ}', 'Elsewhere is down', 'elsewhere-down-declared', 'dec0de00-0000-4000-8000-0000000000d3', 'dec0de00-0000-4000-8000-0000000000d4', 1, false);
           INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "aiRemediationMode")
           VALUES ('{CLUSTER}', 1, '{PROJ}', 'production', 'production-declared', 'production', 'RequireApproval');"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// Who declares the checkout workload: Argo CD's Application "shop", which puts a change back.
fn argo_cd(puts_back: bool) -> Value {
    json!({
        "controller": "ArgoCD",
        "ownerKind": "Application",
        "ownerName": "shop",
        "ownerNamespace": "argocd",
        "evidence": "annotation argocd.argoproj.io/tracking-id",
        "repositoryHint": "acme/shop-deploy",
        "objectKind": "deployment",
        "objectName": "checkout",
        "objectNamespace": "shop",
        "putsBack": puts_back,
        "reconcilesOnItsOwn": true,
        "summary": "Argo CD Application \"shop\" declares deployment/checkout.",
    })
}

/// A kubectl step of a fix, on the production cluster.
fn kubectl(sequence: i64, command: &str) -> Value {
    json!({
        "sequence": sequence,
        "stepType": "Kubectl",
        "runnerId": AGENT,
        "runnerNameSnapshot": "Kubernetes AI agent",
        "kubernetesClusterId": CLUSTER,
        "kubernetesClusterNameSnapshot": "production",
        "kubectlTier": "SafeWrite",
        "command": command,
        "policyVerdict": "RequiresApproval",
    })
}

/// The scale Argo CD puts back: it ran, and the repository that declares it was found.
fn argo_scale() -> Value {
    let mut step = kubectl(1, SCALE);
    step["gitOps"] = argo_cd(true);
    step["execution"] =
        json!({ "status": "Succeeded", "output": "deployment.apps/checkout scaled" });
    step["gitOpsLastingFix"] = json!({
        "status": "proposed",
        "triggerReason": "temporary-mutation",
        "repositoryId": REPO_DEPLOY,
        "repositoryFullName": "acme/shop-deploy",
        "matchedPaths": ["apps/checkout/deployment.yaml"],
        "triggeredAt": "2026-12-17T08:00:10.000Z",
    });
    step
}

/// The image change of the same workload, the fix's second step.
fn argo_image() -> Value {
    let mut step = kubectl(
        2,
        "kubectl set image deployment/checkout checkout=shop:41 -n shop",
    );
    step["gitOps"] = argo_cd(true);
    step
}

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    channels: Arc<Channels>,
    app: Router,
    /// The same routes on a server with Code switched off.
    code_off: Router,
    /// And with Incidents switched off.
    incidents_off: Router,
    owner: String,
    member: String,
    cannot_edit: String,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    // A member who reads no repository labelled "platform", and one who may edit none.
    for (user, permissions) in [
        (OWNER, vec![UserPermission::allow("ProjectOwner")]),
        (
            MEMBER,
            vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ReadCodeRepository").with_labels([LABEL]),
            ],
        ),
        (
            CANNOT_EDIT,
            vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("EditCodeRepository"),
            ],
        ),
    ] {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: vec![PROJ.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            user,
            PROJ,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    let token = |user: &str| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner, member, cannot_edit) = (token(OWNER)?, token(MEMBER)?, token(CANNOT_EDIT)?);
    let channels = Arc::new(Channels::default());
    let messaging: Arc<dyn WorkspaceMessaging> = channels.clone();
    let state = CodeTaskApiState::new(
        auth.clone(),
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    )
    .with_github_app(Arc::new(github().await?))
    .with_workspace_messaging(messaging)
    .with_dashboard_url(format!("{DASHBOARD}/"));
    let with_products = |on: &str| {
        build_code_task_router(Arc::new(
            state.clone().with_server_products(ServerProducts::new(
                Arc::clone(&service),
                on,
                false,
            )),
        ))
    };
    Ok(Some(Harness {
        _db: db,
        pool,
        channels,
        code_off: with_products("incidents alerts"),
        incidents_off: with_products("code alerts"),
        app: build_code_task_router(Arc::new(state)),
        owner,
        member,
        cannot_edit,
    }))
}

impl Harness {
    /// `token`'s person posts `body` to `path` on `router`: its status and JSON.
    async fn post_to(
        &self,
        router: &Router,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::from(body.to_string()))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    async fn post(
        &self,
        path: &str,
        token: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post_to(&self.app, path, Some(token), body).await
    }

    /// A fix of the project for `incident`, whose plan is `commands` and the rest of `plan`.
    async fn fix(
        &self,
        project: &str,
        incident: &str,
        commands: Vec<Value>,
        plan: Value,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut stored = plan;
        stored["commands"] = Value::Array(commands);
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                   "suggestionType", status, "executionMode", "commandPlan")
               VALUES (1, $1::uuid, $2::uuid, 'CommandPlan', 'Suggested', 'Suggest', $3)
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(incident)
        .bind(stored)
        .fetch_one(&self.pool)
        .await?;
        Ok(id.to_string())
    }

    /// How many AI runs the project has.
    async fn runs(&self) -> Result<i64, Box<dyn std::error::Error>> {
        Ok(
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1::uuid"#)
                .bind(PROJ)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// What `incident`'s feed says, the first first: its text, colour and author.
    async fn feed(
        &self,
        incident: &str,
    ) -> Result<Vec<(String, String, String, Option<String>)>, Box<dyn std::error::Error>> {
        let rows = sqlx::query(
            r#"SELECT "incidentFeedEventType", "feedInfoInMarkdown", "displayColor",
                      "userId"::text AS "userId"
               FROM "IncidentFeed" WHERE "incidentId" = $1::uuid ORDER BY "createdAt""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|row| {
                Ok::<_, sqlx::Error>((
                    row.try_get("incidentFeedEventType")?,
                    row.try_get("feedInfoInMarkdown")?,
                    row.try_get("displayColor")?,
                    row.try_get("userId")?,
                ))
            })
            .collect::<Result<Vec<_>, _>>()?)
    }

    /// The run `id` as it was written.
    async fn run(&self, id: &str) -> Result<sqlx::postgres::PgRow, Box<dyn std::error::Error>> {
        Ok(sqlx::query(
            r#"SELECT "runType", "codeFixTaskType", "status", "userId"::text AS "userId",
                      "codeRepositoryId"::text AS "codeRepositoryId",
                      "codeTaskId"::text AS "codeTaskId",
                      "triggeredByAutoRemediationSuggestionId"::text AS "fixId",
                      "triggeredByIncidentId"::text AS "incidentId", "title", "taskContext",
                      "carriedIncidentIds"
               FROM "AIRun" WHERE "_id" = $1::uuid"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// The request the checkout scale's task is asked, for a record that is private or not.
fn scale_request(is_private: bool) -> String {
    let mut request = format!(
        "Scale deployment/checkout in namespace shop to 4 replicas, in the GitOps configuration (Argo CD Application \"shop\" (namespace argocd)) that declares it, and open a pull request with that change.\n\nOneUptime AI ran `{SCALE}` on the live cluster, but Argo CD Application \"shop\" (namespace argocd) declares deployment/checkout and reconciles declared fields back to git. Treat any live change as temporary — the lasting fix is the same change in git (the manifest, Helm values or Kustomize overlay it is built from).\n\nKubernetes workload:\n- object: deployment/checkout\n- namespace: shop\n- GitOps controller: Argo CD Application \"shop\" (namespace argocd)\n- ownership marker: annotation argocd.argoproj.io/tracking-id\n\nLikely files in this repository:\n- `apps/checkout/deployment.yaml`\n\n{INSTRUCTIONS}"
    );
    if is_private {
        request.push('\n');
        request.push_str(PRIVATE_LINE);
    }
    request
}

/// The dialog offers the repositories something points to - the one the workload's markers
/// name first, then those with manifests named after it - each the reader may read, with whether
/// they may ask AI in it. A repository nothing points to, and one the reader may not read, is
/// not offered.
#[tokio::test]
async fn the_dialog_offers_the_repositories_that_declare_an_argo_cd_workload() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let fix = h
        .fix(PROJ, INCIDENT, vec![argo_scale(), argo_image()], json!({}))
        .await?;
    let owner_path = "/auto-remediation/declared-code-owner";
    let on_step = json!({ "suggestionId": fix, "sequence": 1 });
    let candidate = |id: &str, name: &str, reason: &str, paths: Vec<&str>, is_best: bool| {
        json!({
            "repositoryId": id,
            "name": name,
            "fullName": format!("acme/{name}"),
            "reason": reason,
            "matchedPaths": paths,
            "isBest": is_best,
            "canAsk": true,
        })
    };
    let deploy = candidate(REPO_DEPLOY, "shop-deploy", "named-by-tag", vec![], true);
    let manifests = candidate(
        REPO_MANIFESTS,
        "manifests",
        "has-named-file",
        vec!["apps/checkout/deployment.yaml"],
        false,
    );
    let platform = candidate(
        REPO_PLATFORM,
        "platform",
        "has-named-file",
        vec!["clusters/prod/checkout/values.yaml"],
        false,
    );
    let (status, member) = h.post(owner_path, &h.member, on_step.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{member}");
    assert_eq!(
        member,
        json!({
            "sequence": 1,
            "managedAsCode": "Argo CD Application \"shop\" (namespace argocd)",
            "codeKind": "gitops",
            "sentence": "Scale deployment/checkout in namespace shop to 4 replicas",
            "target": { "resourceType": "deployment/checkout", "attribute": "spec.replicas" },
            "candidates": [deploy.clone(), manifests.clone()],
            "hasRepository": true,
        })
    );
    // Whoever reads every repository is offered the one labelled "platform" too.
    let (status, owner) = h.post(owner_path, &h.owner, on_step.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(owner["candidates"], json!([deploy, manifests, platform]));
    // Who may not edit a repository is offered them all the same, and may ask in none.
    let (status, reader) = h.post(owner_path, &h.cannot_edit, on_step).await?;
    assert_eq!(status, StatusCode::OK, "{reader}");
    let offered: Vec<(&Value, &Value)> = reader["candidates"]
        .as_array()
        .map(|candidates| {
            candidates
                .iter()
                .map(|candidate| (&candidate["repositoryId"], &candidate["canAsk"]))
                .collect()
        })
        .unwrap_or_default();
    let refused = json!(false);
    assert_eq!(
        offered,
        [
            (&json!(REPO_DEPLOY), &refused),
            (&json!(REPO_MANIFESTS), &refused),
            (&json!(REPO_PLATFORM), &refused),
        ]
    );
    // The image change is set in its containers' images.
    let (status, image) = h
        .post(
            owner_path,
            &h.member,
            json!({ "suggestionId": fix, "sequence": "2" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{image}");
    assert_eq!(
        (
            image["sequence"].clone(),
            image["sentence"].clone(),
            image["target"].clone()
        ),
        (
            json!(2),
            json!("Update container image on deployment/checkout in namespace shop"),
            json!({ "resourceType": "deployment/checkout", "attribute": "spec.template.spec.containers[].image" }),
        )
    );

    // A fix for a private incident: its pull request leaves the incident out, which the dialog
    // says; a member who does not see the incident does not see its fix.
    let private = h
        .fix(PROJ, PRIVATE_INCIDENT, vec![argo_scale()], json!({}))
        .await?;
    let on_private = json!({ "suggestionId": private, "sequence": 1 });
    let (status, owner) = h.post(owner_path, &h.owner, on_private.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(owner["privateRecord"], json!("incident"));
    assert!(member.get("privateRecord").is_none(), "{member}");
    let (status, refused) = h.post(owner_path, &h.member, on_private).await?;
    assert_eq!(
        (status, refused["error"].clone()),
        (StatusCode::BAD_REQUEST, json!(FIX_NOT_FOUND))
    );
    // Reading changes nothing.
    assert_eq!(h.runs().await?, 0);
    Ok(())
}

/// Every refusal of the dialog and of the ask, in Node's words - and nothing written after any.
#[tokio::test]
async fn a_step_that_cannot_be_asked_for_in_its_code_is_refused_and_nothing_is_written(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let fix = h.fix(PROJ, INCIDENT, vec![argo_scale()], json!({})).await?;
    let mut not_lasting_step = kubectl(1, SCALE);
    not_lasting_step["gitOps"] = argo_cd(false);
    // The same step once OneUptime saw the change undone: it lasts in the code alone.
    let mut undone_step = not_lasting_step.clone();
    undone_step["revertWatch"] = json!({
        "kind": "deployment",
        "name": "checkout",
        "namespace": "shop",
        "fields": [{ "path": "spec.replicas", "before": "2", "after": "4" }],
        "capturedAt": "2026-12-17T08:00:10.000Z",
        "putBackAt": "2026-12-17T08:02:10.000Z",
        "putBackFields": ["spec.replicas"],
    });
    let undone = h.fix(PROJ, INCIDENT, vec![undone_step], json!({})).await?;
    let not_lasting = h
        .fix(PROJ, INCIDENT, vec![not_lasting_step], json!({}))
        .await?;
    let restart = h
        .fix(
            PROJ,
            INCIDENT,
            vec![kubectl(
                1,
                "kubectl rollout restart deployment/checkout -n shop",
            )],
            json!({}),
        )
        .await?;
    let bash = h
        .fix(
            PROJ,
            INCIDENT,
            vec![json!({
                "sequence": 1,
                "stepType": "Bash",
                "runnerId": RUNNER,
                "command": "systemctl restart checkout",
                "policyVerdict": "RequiresApproval",
            })],
            json!({}),
        )
        .await?;
    let resource_step = |resource_type: &str, managed_as_code: Option<&str>| {
        let mut step = json!({
            "sequence": 1,
            "stepType": "ResourceCommand",
            "runnerId": AGENT,
            "resourceType": resource_type,
            "resourceId": "dec0de00-0000-4000-8000-0000000000e9",
            "command": "aws ecs update-service --cluster shop --service web --desired-count 4",
            "policyVerdict": "RequiresApproval",
        });
        if let Some(managed_as_code) = managed_as_code {
            step["managedAsCode"] = json!(managed_as_code);
        }
        step
    };
    let terraform = h
        .fix(
            PROJ,
            INCIDENT,
            vec![resource_step("AwsAccount", Some("Terraform"))],
            json!({}),
        )
        .await?;
    let undeclared_cloud = h
        .fix(
            PROJ,
            INCIDENT,
            vec![resource_step("AwsAccount", None)],
            json!({}),
        )
        .await?;
    let host = h
        .fix(
            PROJ,
            INCIDENT,
            vec![resource_step("Host", Some("Terraform"))],
            json!({}),
        )
        .await?;
    let unreadable_plan = h
        .fix(
            PROJ,
            INCIDENT,
            vec![json!({ "sequence": 1, "stepType": "Telnet" })],
            json!({}),
        )
        .await?;
    let rolled_back = h
        .fix(
            PROJ,
            INCIDENT,
            vec![argo_scale()],
            json!({ "rollbackStatus": "Completed" }),
        )
        .await?;
    let elsewhere = h
        .fix(OTHER_PROJ, OTHER_INCIDENT, vec![argo_scale()], json!({}))
        .await?;
    let ask = |fix: &str, sequence: Value| json!({ "suggestionId": fix, "sequence": sequence, "codeRepositoryId": REPO_DEPLOY });
    let bad = StatusCode::BAD_REQUEST;

    // What the dialog and the ask both refuse.
    for (body, refusal) in [
        (ask(&fix, json!(null)), DECLARED_CODE_SEQUENCE_MESSAGE),
        (ask(&fix, json!(0)), DECLARED_CODE_SEQUENCE_MESSAGE),
        (ask(&fix, json!("first")), DECLARED_CODE_SEQUENCE_MESSAGE),
        (ask(&fix, json!(1.5)), DECLARED_CODE_SEQUENCE_MESSAGE),
        (
            json!({ "sequence": 1, "codeRepositoryId": REPO_DEPLOY }),
            "suggestionId is required.",
        ),
        (ask("not-a-fix", json!(1)), "suggestionId is required."),
        (ask(&Uuid::new_v4().to_string(), json!(1)), FIX_NOT_FOUND),
        // A fix of a project the person did not ask in is answered as one that is not there.
        (ask(&elsewhere, json!(1)), FIX_NOT_FOUND),
        (ask(&fix, json!(9)), DECLARED_CODE_STEP_NOT_FOUND_MESSAGE),
        (
            ask(&unreadable_plan, json!(1)),
            DECLARED_CODE_STEP_NOT_FOUND_MESSAGE,
        ),
        (
            ask(&not_lasting, json!(1)),
            DECLARED_CODE_NOT_LASTING_MESSAGE,
        ),
        (ask(&restart, json!(1)), DECLARED_CODE_NOT_DECLARED_MESSAGE),
        (ask(&bash, json!(1)), DECLARED_CODE_NOT_DECLARED_MESSAGE),
        (
            ask(&undeclared_cloud, json!(1)),
            DECLARED_CODE_NOT_DECLARED_MESSAGE,
        ),
        (ask(&host, json!(1)), DECLARED_CODE_NOT_DECLARED_MESSAGE),
        // A change of a cloud resource its code declares, but not through the catalog: no value
        // of the code is told from it.
        (ask(&terraform, json!(1)), DECLARED_CODE_NOT_LASTING_MESSAGE),
    ] {
        for path in [
            "/auto-remediation/declared-code-owner",
            "/auto-remediation/declared-code-change",
        ] {
            let (status, answer) = h.post(path, &h.owner, body.clone()).await?;
            assert_eq!(
                (status, answer["error"].clone()),
                (bad, json!(refusal)),
                "{path} {body}"
            );
        }
    }

    let owner = "/auto-remediation/declared-code-owner";
    let (status, answer) = h.post(owner, &h.owner, ask(&undone, json!(1))).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["hasRepository"], json!(true));

    // What only the ask refuses: a pull request to no repository - asked before anything is
    // read - and the change of a fix that was rolled back, which the dialog still shows.
    let change = "/auto-remediation/declared-code-change";
    for repository in [json!(null), json!(""), json!("acme/shop-deploy")] {
        let body =
            json!({ "suggestionId": "not-a-fix", "sequence": 0, "codeRepositoryId": repository });
        let (status, answer) = h.post(change, &h.owner, body).await?;
        assert_eq!(
            (status, answer["error"].clone()),
            (bad, json!(DECLARED_CODE_REPOSITORY_REQUIRED_MESSAGE))
        );
    }
    let (status, answer) = h
        .post(change, &h.owner, ask(&rolled_back, json!(1)))
        .await?;
    assert_eq!(
        (status, answer["error"].clone()),
        (bad, json!(DECLARED_CODE_ROLLED_BACK_MESSAGE))
    );
    let (status, answer) = h
        .post(
            "/auto-remediation/declared-code-owner",
            &h.owner,
            ask(&rolled_back, json!(1)),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Asking in Code takes permission to edit the repository.
    let (status, answer) = h.post(change, &h.cannot_edit, ask(&fix, json!(1))).await?;
    assert_eq!(
        (status, answer["error"].clone()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!(CODE_TASK_ASK_REFUSED_MESSAGE)
        )
    );
    // A repository of another project is no repository of this one.
    let (status, answer) = h
        .post(
            change,
            &h.owner,
            json!({ "suggestionId": fix, "sequence": 1, "codeRepositoryId": REPO_ELSEWHERE }),
        )
        .await?;
    assert_eq!(
        (status, answer["error"].clone()),
        (
            StatusCode::NOT_FOUND,
            json!(CODE_TASK_REPOSITORY_NOT_FOUND_MESSAGE)
        )
    );
    // Code switched off refuses the ask before anything is read; the incident's product
    // switched off refuses it once the fix is read. The dialog is still answered.
    let (status, answer) = h
        .post_to(&h.code_off, change, Some(&h.owner), ask(&fix, json!(1)))
        .await?;
    assert_eq!(
        (status, answer["error"].clone()),
        (
            StatusCode::FORBIDDEN,
            json!("Code is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.")
        )
    );
    let (status, answer) = h
        .post_to(
            &h.incidents_off,
            change,
            Some(&h.owner),
            ask(&fix, json!(1)),
        )
        .await?;
    assert_eq!(
        (status, answer["error"].clone()),
        (
            StatusCode::FORBIDDEN,
            json!("Incidents is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.")
        )
    );
    let (status, answer) = h
        .post_to(
            &h.code_off,
            "/auto-remediation/declared-code-owner",
            Some(&h.owner),
            ask(&fix, json!(1)),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Nobody signed in.
    for path in [
        "/auto-remediation/declared-code-owner",
        change,
        "/auto-remediation/declared-code-changes",
    ] {
        let (status, answer) = h.post_to(&h.app, path, None, ask(&fix, json!(1))).await?;
        assert_eq!(
            (status, answer["error"].clone()),
            (
                StatusCode::UNAUTHORIZED,
                json!("Authentication required. Please sign in to access this resource.")
            ),
            "{path}"
        );
    }

    assert_eq!(h.runs().await?, 0);
    assert!(h.feed(INCIDENT).await?.is_empty());
    assert!(h.channels.posted.lock().is_empty());
    Ok(())
}

/// The ask: a Code task in the repository the person confirmed, asked the change in the GitOps
/// configuration, with the incident as its context and the fix it came from; the incident's feed
/// and channels say who asked. Asked again - or for another step of the same fix - it is the
/// same task, and nothing is written. One that failed is asked again. A private incident is left
/// out of its task.
#[tokio::test]
async fn a_step_is_asked_for_once_as_a_code_task_its_record_hears_of() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let fix = h
        .fix(PROJ, INCIDENT, vec![argo_scale(), argo_image()], json!({}))
        .await?;
    let change = "/auto-remediation/declared-code-change";
    let ask = |sequence: i64| json!({ "suggestionId": fix, "sequence": sequence, "codeRepositoryId": REPO_DEPLOY });
    let (status, started) = h.post(change, &h.owner, ask(1)).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["wasAlreadyAsked"], json!(false));
    let task_id = started["taskId"].as_str().ok_or("taskId")?.to_string();
    assert_eq!(h.runs().await?, 1);

    let run = h.run(&task_id).await?;
    assert_eq!(run.try_get::<String, _>("runType")?, "CodeFix");
    assert_eq!(run.try_get::<String, _>("codeFixTaskType")?, "CodeRequest");
    assert_eq!(run.try_get::<String, _>("status")?, "Queued");
    assert_eq!(
        run.try_get::<Option<String>, _>("userId")?.as_deref(),
        Some(OWNER)
    );
    assert_eq!(
        run.try_get::<Option<String>, _>("codeRepositoryId")?
            .as_deref(),
        Some(REPO_DEPLOY)
    );
    assert_eq!(run.try_get::<Option<String>, _>("codeTaskId")?, None);
    assert_eq!(
        run.try_get::<Option<String>, _>("fixId")?.as_deref(),
        Some(fix.as_str())
    );
    // A request a person typed is about no record by its own columns.
    assert_eq!(run.try_get::<Option<String>, _>("incidentId")?, None);
    let title: String = run.try_get("title")?;
    assert!(
        title.starts_with("Scale deployment/checkout in namespace shop to 4 replicas, in the")
            && title.ends_with('…'),
        "{title}"
    );
    let context: Value = run.try_get("taskContext")?;
    assert_eq!(
        context["declaredCodeChange"],
        json!({
            "suggestionId": fix,
            "sequence": 1,
            "resourceType": "KubernetesCluster",
            "resourceId": CLUSTER,
            "command": SCALE,
            "managedAsCode": "Argo CD Application \"shop\" (namespace argocd)",
        })
    );
    assert_eq!(context["request"]["message"], json!(scale_request(false)));
    // The incident, as the person reads it, is the task's context, and the task carries it.
    let items = context["request"]["context"]
        .as_array()
        .ok_or("the request's context")?;
    assert_eq!(items.len(), 1, "{context}");
    assert_eq!(items[0]["type"], json!("Incident"));
    assert_eq!(items[0]["recordId"], json!(INCIDENT));
    assert_eq!(
        run.try_get::<Option<Value>, _>("carriedIncidentIds")?,
        Some(json!([INCIDENT]))
    );

    // Who asked, on the incident's feed and in its channels.
    let note = format!(
        "asked OneUptime AI for a pull request to the Argo CD code in acme/shop-deploy: Scale deployment/checkout in namespace shop to 4 replicas. [View the task]({DASHBOARD}/{PROJ}/code/tasks/{task_id})"
    );
    assert_eq!(
        h.feed(INCIDENT).await?,
        vec![(
            "AutoRemediation".to_string(),
            note.clone(),
            "#6366f1".to_string(),
            Some(OWNER.to_string())
        )]
    );
    let posted = h.channels.posted.lock().clone();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].markdown, note);
    assert_eq!(posted[0].author_user_id.as_deref(), Some(OWNER));
    assert_eq!(posted[0].record.id, INCIDENT);
    assert_eq!(posted[0].update_kinds, Some(vec![WorkspaceUpdateKind::Ai]));

    // Asked again, or for the fix's other step: the same task, nothing written.
    for sequence in [1, 2] {
        let (status, again) = h.post(change, &h.member, ask(sequence)).await?;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again, json!({ "taskId": task_id, "wasAlreadyAsked": true }));
    }
    assert_eq!(h.runs().await?, 1);
    assert_eq!(h.feed(INCIDENT).await?.len(), 1);
    assert_eq!(h.channels.posted.lock().len(), 1);

    // One that failed is asked again, as a new task.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Error' WHERE "_id" = $1::uuid"#)
        .bind(&task_id)
        .execute(&h.pool)
        .await?;
    let (status, retried) = h.post(change, &h.owner, ask(2)).await?;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["wasAlreadyAsked"], json!(false));
    assert_ne!(retried["taskId"], json!(task_id));
    assert_eq!(h.runs().await?, 2);

    // A private incident's task is asked the change alone: nothing of the record.
    let private = h
        .fix(PROJ, PRIVATE_INCIDENT, vec![argo_scale()], json!({}))
        .await?;
    let (status, started) = h
        .post(
            change,
            &h.owner,
            json!({ "suggestionId": private, "sequence": 1, "codeRepositoryId": REPO_MANIFESTS }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let private_task = started["taskId"].as_str().ok_or("taskId")?.to_string();
    let run = h.run(&private_task).await?;
    let context: Value = run.try_get("taskContext")?;
    assert_eq!(context["request"]["message"], json!(scale_request(true)));
    assert_eq!(context["request"]["context"], json!([]));
    assert_eq!(run.try_get::<Option<Value>, _>("carriedIncidentIds")?, None);
    assert_eq!(
        run.try_get::<Option<String>, _>("fixId")?.as_deref(),
        Some(private.as_str())
    );
    let private_feed = h.feed(PRIVATE_INCIDENT).await?;
    assert_eq!(private_feed.len(), 1);
    assert!(
        private_feed[0]
            .1
            .contains("the Argo CD code in acme/manifests: Scale"),
        "{private_feed:?}"
    );

    // The first task opened its pull request: the incident's feed, and its channels, link it
    // (`onPullRequestOpened`). A run asked from no fix opens one nobody is told of here.
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(h.pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let messaging: Arc<dyn WorkspaceMessaging> = h.channels.clone();
    let notes = FixPullRequestNotes::new(h.pool.clone(), service, messaging, None);
    let url = "https://github.com/acme/shop-deploy/pull/7";
    notes
        .opened(PROJ, &task_id, url, "Keep checkout at 4 replicas")
        .await;
    notes
        .opened(
            PROJ,
            &Uuid::new_v4().to_string(),
            url,
            "Another pull request",
        )
        .await;
    let opened = format!(
        "OneUptime AI opened a pull request to the Argo CD Application \"shop\" (namespace argocd) manifests that declare deployment/checkout, so the next sync keeps the fix: [Keep checkout at 4 replicas]({url})"
    );
    let feed = h.feed(INCIDENT).await?;
    assert_eq!(
        feed.last()
            .map(|(_, markdown, _, user)| (markdown.clone(), user.clone())),
        Some((opened.clone(), None))
    );
    assert_eq!(
        feed.iter()
            .filter(|(_, markdown, _, _)| markdown.contains("opened a pull request"))
            .count(),
        1
    );
    assert_eq!(
        h.channels
            .posted
            .lock()
            .last()
            .map(|message| message.markdown.clone()),
        Some(opened)
    );
    Ok(())
}

/// Each step's newest task as it stands - opened with its pull request, being written, waiting
/// for the person, failed or stopped, ended - for whoever reads the fix; one in a task the reader
/// may not read is there, and nothing else of it. A pull request in a repository the reader may
/// not read is not linked.
#[tokio::test]
async fn each_steps_task_is_listed_as_it_stands() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let fix = h
        .fix(PROJ, INCIDENT, vec![argo_scale(), argo_image()], json!({}))
        .await?;
    let other_fix = h.fix(PROJ, INCIDENT, vec![argo_scale()], json!({})).await?;
    let list = "/auto-remediation/declared-code-changes";
    let (status, none) = h
        .post(list, &h.member, json!({ "suggestionId": fix }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{none}");
    assert_eq!(none, json!({ "changes": [] }));

    // A task of `fix_id`'s step `sequence`, asked `hours_ago`.
    let task = |fix_id: String,
                sequence: i64,
                status: &'static str,
                needs_user_input: bool,
                repository: &'static str,
                hours_ago: i64| {
        let pool = h.pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType",
                       "status", "needsUserInput", "userId", "codeRepositoryId", "taskContext",
                       "triggeredByAutoRemediationSuggestionId", "title", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2::uuid, 'CodeFix', 'CodeRequest', $3, $4, $5::uuid, $6::uuid,
                       $7, $8::uuid, 'Scale checkout', now() - make_interval(hours => $9::int),
                       now())"#,
            )
            .bind(id)
            .bind(PROJ)
            .bind(status)
            .bind(needs_user_input)
            .bind(OWNER)
            .bind(repository)
            .bind(json!({
                "request": { "message": "Scale checkout", "context": [] },
                "declaredCodeChange": {
                    "suggestionId": fix_id,
                    "sequence": sequence,
                    "resourceType": "KubernetesCluster",
                    "resourceId": CLUSTER,
                    "command": SCALE,
                    "managedAsCode": "Argo CD Application \"shop\" (namespace argocd)",
                },
            }))
            .bind(fix_id.as_str())
            .bind(i32::try_from(hours_ago)?)
            .execute(&pool)
            .await?;
            Ok::<Uuid, Box<dyn std::error::Error>>(id)
        }
    };
    let opened = task(fix.clone(), 1, "Completed", false, REPO_DEPLOY, 9).await?;
    let writing = task(fix.clone(), 2, "Queued", false, REPO_MANIFESTS, 8).await?;
    let waiting = task(fix.clone(), 3, "Completed", false, REPO_DEPLOY, 7).await?;
    // Step 4's older task, which it was asked again after.
    task(fix.clone(), 4, "Completed", false, REPO_DEPLOY, 6).await?;
    let failed = task(fix.clone(), 4, "Error", false, REPO_DEPLOY, 5).await?;
    let labelled = task(fix.clone(), 5, "NoFixFound", false, REPO_PLATFORM, 4).await?;
    let carries_private = task(fix.clone(), 6, "Completed", false, REPO_DEPLOY, 3).await?;
    let stopped = task(fix.clone(), 7, "Cancelled", false, REPO_DEPLOY, 2).await?;
    // Another fix's task.
    task(other_fix.clone(), 1, "Queued", false, REPO_DEPLOY, 1).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "needsUserInput", "codeRepositoryId", "codeTaskId", "taskContext", "triggeredByAutoRemediationSuggestionId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, '{PROJ}', 'CodeFix', 'CodeRequest', 'Completed', true, '{REPO_DEPLOY}', '{waiting}', '{{"request": {{"message": "Which namespace?", "context": []}}}}', NULL, now() - interval '30 minutes', now());
           UPDATE "AIRun" SET "carriedIncidentIds" = '["{PRIVATE_INCIDENT}"]'::jsonb WHERE "_id" = '{carries_private}';
           INSERT INTO "AIAgentTaskPullRequest" ("_id", "projectId", "aiRunId", "codeRepositoryId", "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState", "headRefName", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), '{PROJ}', '{opened}', '{REPO_DEPLOY}', 'Scale checkout to 4 replicas', 7, 'https://github.com/acme/shop-deploy/pull/7', 'open', 'oneuptime/scale-checkout', now(), now(), 1),
                  (gen_random_uuid(), '{PROJ}', '{labelled}', '{REPO_PLATFORM}', 'Scale checkout in prod', 9, 'https://github.com/acme/platform/pull/9', 'open', 'oneuptime/scale-prod', now(), now(), 1);"#
    )))
    .execute(&h.pool)
    .await?;
    // A run of another kind, and a task that names no step, are no step's.
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
               "triggeredByAutoRemediationSuggestionId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1::uuid, 'RemediationPlan', 'Completed', $2::uuid, now(), now()),
                  (gen_random_uuid(), 1, $1::uuid, 'CodeFix', 'Queued', $2::uuid, now(), now())"#,
    )
    .bind(PROJ)
    .bind(&fix)
    .execute(&h.pool)
    .await?;

    let step = |sequence: i64, task: Uuid, repository: &str, state: &str| {
        json!({
            "sequence": sequence,
            "taskId": task.to_string(),
            "repositoryName": repository,
            "state": state,
        })
    };
    let with_pull_request = |mut change: Value, url: &str, number: i64| {
        change["pullRequestUrl"] = json!(url);
        change["pullRequestNumber"] = json!(number);
        change
    };
    let first = with_pull_request(
        step(1, opened, "acme/shop-deploy", "opened"),
        "https://github.com/acme/shop-deploy/pull/7",
        7,
    );
    let (status, owner) = h
        .post(list, &h.owner, json!({ "suggestionId": fix }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(
        owner,
        json!({ "changes": [
            first.clone(),
            step(2, writing, "acme/manifests", "writing"),
            step(3, waiting, "acme/shop-deploy", "waiting"),
            step(4, failed, "acme/shop-deploy", "failed"),
            with_pull_request(
                step(5, labelled, "acme/platform", "opened"),
                "https://github.com/acme/platform/pull/9",
                9,
            ),
            step(6, carries_private, "acme/shop-deploy", "ended"),
            step(7, stopped, "acme/shop-deploy", "failed"),
        ] })
    );
    // A member who reads no repository labelled "platform", and does not see the private
    // incident one task carries.
    let (status, member) = h
        .post(list, &h.member, json!({ "suggestionId": fix }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{member}");
    assert_eq!(
        member,
        json!({ "changes": [
            first,
            step(2, writing, "acme/manifests", "writing"),
            step(3, waiting, "acme/shop-deploy", "waiting"),
            step(4, failed, "acme/shop-deploy", "failed"),
            step(5, labelled, "", "opened"),
            { "sequence": 6, "taskId": "", "repositoryName": "", "state": "hidden" },
            step(7, stopped, "acme/shop-deploy", "failed"),
        ] })
    );
    // A fix the reader may not read is not there.
    let private = h
        .fix(PROJ, PRIVATE_INCIDENT, vec![argo_scale()], json!({}))
        .await?;
    let (status, refused) = h
        .post(list, &h.member, json!({ "suggestionId": private }))
        .await?;
    assert_eq!(
        (status, refused["error"].clone()),
        (StatusCode::BAD_REQUEST, json!(FIX_NOT_FOUND))
    );
    let (status, refused) = h.post(list, &h.member, json!({})).await?;
    assert_eq!(
        (status, refused["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("suggestionId is required."))
    );
    Ok(())
}

/// The checkout service's account, and the scale of it OneUptime AI made, which Terraform
/// declares.
const CLOUD_ACCOUNT: &str = "dec0de00-0000-4000-8000-0000000000e9";
const REPO_INFRA: &str = "dec0de00-0000-4000-8000-0000000000b6";
const CHECKOUT_ARN: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout";

#[tokio::test]
async fn a_cloud_step_declared_as_code_is_asked_for_in_its_code_once() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // The AWS account the step's agent serves, its inventory's row of the service - tagged with
    // the repository of its Terraform - and that repository.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "CloudAccount" (_id, version, "projectId", name, "accountId", provider)
           VALUES ('{CLOUD_ACCOUNT}', 1, '{PROJ}', 'Prod', '123456789012', 'aws');
           INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudResourceType", "providerResourceId",
               "cloudAccountId", "cloudRegion", "cloudTags", "lastSeenAt", "isArchived", "version")
           VALUES ('{PROJ}', 'checkout', 'checkout-cloud', 'aws:checkout', 'resource', 'aws',
               'AWS::ECS::Service', '{CHECKOUT_ARN}', '123456789012', 'us-east-1',
               '{{"team": "shop", "repository": "acme/infra", "replicas": 2}}', now(), false, 1);
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "runnerId", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_INFRA}', '{PROJ}', 'infra', 'infra-declared', 'acme', 'infra', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now());"#
    )))
    .execute(&h.pool)
    .await?;
    let scale = format!("cloud scale-out {CHECKOUT_ARN} --count 4");
    let fix = h
        .fix(
            PROJ,
            INCIDENT,
            vec![json!({
                "sequence": 1,
                "stepType": "ResourceCommand",
                "runnerId": AGENT,
                "resourceType": "AwsAccount",
                "resourceId": CLOUD_ACCOUNT,
                "managedAsCode": "Terraform",
                "command": scale,
                "policyVerdict": "RequiresApproval",
                "execution": {
                    "status": "Succeeded",
                    "output": "oneuptime-replaced-value: {\"count\":\"2\"}\nservice scaled",
                },
            })],
            json!({}),
        )
        .await?;
    let sentence = "Scale the ECS service checkout out to 4 tasks";

    // The dialog: the change, where Terraform keeps its value, and the repository its tag names.
    let (status, owner) = h
        .post(
            "/auto-remediation/declared-code-owner",
            &h.owner,
            json!({ "suggestionId": fix, "sequence": 1 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(
        (
            &owner["managedAsCode"],
            &owner["codeKind"],
            &owner["sentence"],
            &owner["target"],
        ),
        (
            &json!("Terraform"),
            &json!("terraform"),
            &json!(sentence),
            &json!({ "resourceType": "aws_ecs_service", "attribute": "desired_count" }),
        )
    );
    let offered: Vec<(Value, Value, Value)> = owner["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|candidate| {
            (
                candidate["fullName"].clone(),
                candidate["reason"].clone(),
                candidate["isBest"].clone(),
            )
        })
        .collect();
    assert_eq!(
        offered.first(),
        Some(&(json!("acme/infra"), json!("named-by-tag"), json!(true))),
        "{owner}"
    );

    // Asked: a Code task in the repository, asked the change and where it goes.
    let ask = json!({ "suggestionId": fix, "sequence": 1, "codeRepositoryId": REPO_INFRA });
    let (status, asked) = h
        .post(
            "/auto-remediation/declared-code-change",
            &h.owner,
            ask.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{asked}");
    assert_eq!(asked["wasAlreadyAsked"], json!(false));
    let task_id = asked["taskId"].as_str().unwrap_or_default().to_string();
    let (repository, context): (Uuid, Value) = sqlx::query_as(
        r#"SELECT "codeRepositoryId", "taskContext" FROM "AIRun" WHERE "_id" = $1::uuid"#,
    )
    .bind(&task_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(repository.to_string(), REPO_INFRA);
    assert_eq!(
        context["declaredCodeChange"],
        json!({
            "suggestionId": fix,
            "sequence": 1,
            "resourceType": "AwsAccount",
            "resourceId": CLOUD_ACCOUNT,
            "command": scale,
            "managedAsCode": "Terraform",
        })
    );
    let message = [
        format!("{sentence}, in the Terraform code that declares it, and open a pull request with that change."),
        String::new(),
        format!("OneUptime AI made this change on the live resource as `{scale}`, replacing 2. The resource is declared as code, so the next apply puts back whatever the code says: the code must say the same."),
        String::new(),
        "The resource:".to_string(),
        format!("- id: {CHECKOUT_ARN}"),
        "- name: checkout".to_string(),
        // Its tags whose values are text, in the order the inventory keeps them.
        "- tags: team=shop, repository=acme/infra".to_string(),
        String::new(),
        "In Terraform or OpenTofu, the value is most likely the `desired_count` of the `aws_ecs_service` that declares this resource: set it to 4.".to_string(),
        "Find the resource by its name, id or tags. Change that one value and nothing else. If the code takes the value from a variable, change the value for this resource's environment only. If the value is not the code's to set - it comes from autoscaling, the code ignores changes to it, or another resource sets it - change nothing, and say where it comes from instead.".to_string(),
    ]
    .join("\n");
    assert_eq!(context["request"]["message"], json!(message));
    let note = format!(
        "asked OneUptime AI for a pull request to the Terraform code in acme/infra: {sentence}. [View the task]({DASHBOARD}/{PROJ}/code/tasks/{task_id})"
    );
    assert_eq!(
        h.feed(INCIDENT)
            .await?
            .last()
            .map(|(_, markdown, _, user)| (markdown.clone(), user.clone())),
        Some((note, Some(OWNER.to_string())))
    );

    // Asked again: the same task, nothing written.
    let (status, again) = h
        .post("/auto-remediation/declared-code-change", &h.owner, ask)
        .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        (again["taskId"].as_str(), &again["wasAlreadyAsked"]),
        (Some(task_id.as_str()), &json!(true))
    );
    Ok(())
}
