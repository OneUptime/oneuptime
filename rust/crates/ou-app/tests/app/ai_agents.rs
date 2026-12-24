//! A cluster's AI agent and the server, as `ou_app::compose` builds it (#17665): what the agent
//! says of itself is what the cluster's AI agent page shows, and what a person changes there.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, send, signed_in_owner, Services,
    TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("ai-agents-", "encryption-0123456789");

/// The codes of what the page says still stands in AI's way there.
fn gaps(status: &Value) -> Vec<&str> {
    let gaps = status["gaps"].as_array().into_iter().flatten();
    gaps.filter_map(|gap| gap["code"].as_str()).collect()
}

#[test]
fn a_clusters_page_shows_what_its_agent_was_told_and_leaves_the_choice_to_the_agent() -> TestResult
{
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let router = &server.router;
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

        let agent = json!({
            "clusterName": "prod-eu",
            "agentVersion": "18.8.0",
            "posture": {
                "clusterIdentifier": "prod-eu",
                "inCluster": true,
                "allowWrites": true,
                "aiSettings": {
                    "investigation": true, "fixes": "RequireApproval", "isConfigured": true
                },
            },
        });
        let register = "/kubernetes-ai-agent-ingest/register";
        let registered =
            post_json(router, register, &agent, &[("x-oneuptime-token", &key)]).await?;
        assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);

        let project = project.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let path = "/api/kubernetes-cluster/ai-access/status";
        let asked = json!({ "clusterId": cluster });
        let status = post_json(router, path, &asked, &as_owner).await?;
        assert_eq!(status.status, StatusCode::OK, "{}", status.body);
        let status = status.json()?;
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
        let change = json!({ "data": { "aiRemediationMode": "BypassApproval" } });
        let mut request = axum::http::Request::builder()
            .method(Method::PUT)
            .uri(format!("/api/kubernetes-cluster/{cluster}"))
            .header("content-type", "application/json");
        for (name, value) in as_owner {
            request = request.header(name, value);
        }
        let refused = send(router, request.body(change.to_string().into())?).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
        assert!(
            refused.body.contains("is set by its Kubernetes AI agent"),
            "{}",
            refused.body
        );
        Ok(())
    })
}
