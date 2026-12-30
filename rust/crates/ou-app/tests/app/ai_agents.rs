//! A cluster's AI agent and the server, as `ou_app::compose` builds it (#17665): what the agent
//! says of itself is what the cluster's AI agent page shows, and what a person changes there.

use axum::http::{Method, StatusCode};
use axum::Router;
use ou_app::AppServer;
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, request, send, signed_in_owner,
    Answer, Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("ai-agents-", "encryption-0123456789");

/// A server, an owner who is signed in, and a cluster of theirs that no agent serves yet.
struct World {
    server: AppServer,
    project: String,
    cookie: String,
    cluster: Uuid,
    /// The project's ingestion key.
    key: String,
    // Go after everything that uses them.
    _files: TempDir,
    _services: Services,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let key = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey"
               ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
               VALUES (1, $1, 'Agents', $2, $3, 'Server', true)"#,
        )
        .bind(project)
        .bind(ou_crypto::encrypt(&key, ENCRYPTION_SECRET))
        .bind(ou_crypto::legacy_hash_bare(&key, ENCRYPTION_SECRET))
        .execute(&pool)
        .await?;
        let cluster: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "KubernetesCluster"
               ("version", "projectId", "name", "slug", "clusterIdentifier", "aiRemediationMode")
               VALUES (1, $1, 'prod-eu', $2, 'prod-eu', 'Automatic') RETURNING "_id""#,
        )
        .bind(project)
        .bind(format!("prod-eu-{}", project.simple()))
        .fetch_one(&pool)
        .await?;
        Ok(Some(Self {
            server,
            project: project.to_string(),
            cookie,
            cluster,
            key,
            _files: files,
            _services: services,
        }))
    }

    /// The headers of a request of the owner's.
    fn owner(&self) -> [(&str, &str); 2] {
        [
            ("cookie", self.cookie.as_str()),
            ("tenantid", self.project.as_str()),
        ]
    }

    /// The cluster's agent registers, and reports `ai_settings`.
    async fn connect(&self, ai_settings: Value) -> TestResult {
        let agent = json!({
            "clusterName": "prod-eu",
            "agentVersion": "18.8.0",
            "posture": {
                "clusterIdentifier": "prod-eu",
                "inCluster": true,
                "allowWrites": true,
                "aiSettings": ai_settings,
            },
        });
        let path = "/kubernetes-ai-agent-ingest/register";
        let key = [("x-oneuptime-token", self.key.as_str())];
        let registered = post_json(&self.server.router, path, &agent, &key).await?;
        assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
        Ok(())
    }

    /// What the cluster's AI agent page shows.
    async fn status(&self) -> TestResult<Value> {
        let path = "/api/kubernetes-cluster/ai-access/status";
        let asked = json!({ "clusterId": self.cluster });
        let status = post_json(&self.server.router, path, &asked, &self.owner()).await?;
        assert_eq!(status.status, StatusCode::OK, "{}", status.body);
        status.json()
    }

    /// The owner sets how the cluster is fixed.
    async fn choose(&self, mode: &str) -> TestResult<Answer> {
        let path = format!("/api/kubernetes-cluster/{}", self.cluster);
        choose_fixes(&self.server.router, &path, mode, &self.owner()).await
    }
}

/// A person sets how the resource at `path` is fixed, as its AI agent page does.
pub(crate) async fn choose_fixes(
    router: &Router,
    path: &str,
    mode: &str,
    person: &[(&str, &str)],
) -> TestResult<Answer> {
    let headers = [person, &[("content-type", "application/json")]].concat();
    let mut change = request(Method::PUT, path, &headers)?;
    let data = json!({ "data": { "aiRemediationMode": mode } });
    *change.body_mut() = data.to_string().into();
    send(router, change).await
}

/// The codes of what the page says still stands in AI's way there.
fn gaps(status: &Value) -> Vec<&str> {
    let gaps = status["gaps"].as_array().into_iter().flatten();
    gaps.filter_map(|gap| gap["code"].as_str()).collect()
}

/// The step that helps where the page says that fixes are off, or none.
pub(crate) fn how_to_turn_fixes_on(status: &Value) -> &str {
    let gaps = status["gaps"].as_array().into_iter().flatten();
    let mut fixes = gaps.filter(|gap| gap["code"] == "remediation_disabled");
    let step = fixes.next().and_then(|gap| gap["nextStep"].as_str());
    step.unwrap_or_default()
}

#[test]
fn a_clusters_page_shows_what_its_agent_was_told_and_leaves_the_choice_to_the_agent() -> TestResult
{
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        world
            .connect(json!({
                "investigation": true, "fixes": "RequireApproval", "isConfigured": true
            }))
            .await?;
        let status = world.status().await?;
        assert_eq!(status["runner"]["kind"], "ai_agent", "{status}");
        assert_eq!(status["runner"]["posture"]["allowWrites"], true, "{status}");
        assert_eq!(
            status["aiSettingsSource"], "agent_configuration",
            "{status}"
        );
        assert_eq!(status["remediationMode"], "RequireApproval", "{status}");
        // The project has no LLM provider: nothing of the agent stands in the way.
        assert_eq!(gaps(&status), ["llm_provider_missing"], "{status}");

        // The page offers no choice there, and the API takes none.
        let refused = world.choose("BypassApproval").await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
        assert!(
            refused.body.contains("is set by its Kubernetes AI agent"),
            "{}",
            refused.body
        );
        Ok(())
    })
}

/// What somebody chose on the page is theirs to change there, whatever agent connects that was
/// told nothing (#18563).
#[test]
fn a_clusters_page_keeps_the_choice_that_an_agent_was_not_told() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let chosen = world.choose("BypassApproval").await?;
        assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.body);
        world
            .connect(json!({
                "investigation": true, "fixes": "RequireApproval", "isConfigured": false
            }))
            .await?;
        let status = world.status().await?;
        assert_eq!(status["aiSettingsSource"], "oneuptime", "{status}");
        assert_eq!(status["remediationMode"], "BypassApproval", "{status}");

        let changed = world.choose("Disabled").await?;
        assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
        let status = world.status().await?;
        assert_eq!(status["aiSettingsSource"], "oneuptime", "{status}");
        assert_eq!(status["remediationMode"], "Disabled", "{status}");
        assert!(
            how_to_turn_fixes_on(&status).contains("on the cluster's AI agent page"),
            "{status}"
        );
        Ok(())
    })
}
