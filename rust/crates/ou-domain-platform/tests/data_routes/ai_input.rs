//! What OneUptime AI sees of Data Security (`/data-security/ai-input`, #10365): whether the
//! project's AI is on, the model each feature runs on - named only to who may read the project's
//! LLM providers - and, asked for, the exact input one issue would send, to who may read it.

use crate::common::TestResult;
use crate::support::Platform;
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

#[tokio::test]
async fn the_reader_sees_the_models_and_the_input_an_issue_would_send() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    // One who reads the issues and the project's LLM providers; one who reads the issues alone;
    // one who reads the stores alone.
    let admin = platform.member("SecurityViewer,ReadProjectLlm").await?;
    let viewer = platform.member("SecurityViewer").await?;
    let store_reader = platform.member("ReadDataStore").await?;
    let (global, own, store, riskiest, other) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    platform
        .run(&[
            // The server's model, which every project shares, and the project's own self-hosted
            // one, which is not its default.
            &format!(
                r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType",
                                              "modelName", "isGlobalLlm", "isDefault")
                   VALUES ('{global}', 1, NULL, 'OneUptime AI', 'oneuptime-ai-{global}', 'Anthropic',
                           'claude-sonnet', true, false),
                          ('{own}', 1, '{{project}}', 'Our Ollama', 'our-ollama-{own}', 'Ollama',
                           'llama3', false, false)"#
            ),
            r#"UPDATE "Project" SET "aiContext" = 'Card data lives in the vault.'
               WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "region")
                   VALUES ('{store}', 1, '{{project}}', 'exports', 'a', 'AWS S3 Bucket', 'aws',
                           'eu-west-1')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                                                    "issueKey", "checkId", "title", "severity",
                                                    "status", "riskScore")
                   VALUES ('{riskiest}', 1, '{{project}}', '{store}', 'i1', 'public-read',
                           'Anyone on the internet can read it', 'Critical', 'Open', 90),
                          ('{other}', 1, '{{project}}', '{store}', 'i2', 'not-encrypted-at-rest',
                           '', 'High', 'Resolved', 10)"#
            ),
        ])
        .await?;

    // The models: Explain runs on the server's (the project has no default), Fix with AI's
    // coding agent on the project's own. No example unless asked for.
    let (status, answer) = platform
        .post_api(&admin, "/data-security/ai-input", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isAiEnabled"], true);
    assert_eq!(answer["canReadModels"], true);
    assert_eq!(
        answer["projectModel"],
        json!({ "name": "OneUptime AI", "llmType": "Anthropic", "modelName": "claude-sonnet",
                "isProjectProvider": false, "isSelfHosted": false })
    );
    assert_eq!(
        answer["codeAgentModel"],
        json!({ "name": "Our Ollama", "llmType": "Ollama", "modelName": "llama3",
                "isProjectProvider": true, "isSelfHosted": true })
    );
    assert_eq!(answer["example"], Value::Null);
    assert!(answer.get("exampleUnavailableReason").is_none(), "{answer}");

    // The example: the riskiest open issue, as Explain and Fix with AI would send it.
    let (status, answer) = platform
        .post_api(
            &viewer,
            "/data-security/ai-input",
            json!({ "withExample": true }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Who may not read the project's providers is told none of them.
    assert_eq!(answer["canReadModels"], false);
    assert_eq!(answer["projectModel"], Value::Null);
    assert_eq!(answer["codeAgentModel"], Value::Null);
    let example = &answer["example"];
    assert_eq!(example["dataSecurityIssueId"], riskiest.to_string());
    assert_eq!(example["issueTitle"], "Anyone on the internet can read it");
    let system = example["system"].as_str().unwrap_or_default();
    assert!(
        system.starts_with("You are OneUptime's data security analyst."),
        "{system}"
    );
    // The system message is shown without the AI context, which is counted.
    assert!(
        !system.contains("Card data lives in the vault."),
        "{system}"
    );
    assert_eq!(example["aiContextCharacterCount"], 29);
    assert!(example["data"].is_object(), "{example}");
    let fix = example["fixRequest"].as_str().unwrap_or_default();
    assert!(
        fix.starts_with("Fix this data security issue in the infrastructure code"),
        "{fix}"
    );
    assert!(fix.contains("\"public-read\""), "{fix}");

    // One issue asked for by id, open or not.
    let (_, answer) = platform
        .post_api(
            &viewer,
            "/data-security/ai-input",
            json!({ "withExample": true, "issueId": other.to_string() }),
        )
        .await?;
    assert_eq!(answer["example"]["dataSecurityIssueId"], other.to_string());
    // An issue with an empty title goes by its check.
    assert_eq!(answer["example"]["issueTitle"], "not-encrypted-at-rest");

    // Who reads the stores but not their issues is told why there is no example.
    let (status, answer) = platform
        .post_api(
            &store_reader,
            "/data-security/ai-input",
            json!({ "withExample": true }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["example"], Value::Null);
    assert_eq!(answer["exampleUnavailableReason"], "NoPermission");

    // With no open issue there is none to show; with the project's AI off, that is said.
    platform
        .run(&[
            r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved' WHERE "projectId" = '{project}'"#,
            r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = '{project}'"#,
        ])
        .await?;
    let (_, answer) = platform
        .post_api(
            &viewer,
            "/data-security/ai-input",
            json!({ "withExample": true }),
        )
        .await?;
    assert_eq!(answer["isAiEnabled"], false);
    assert_eq!(answer["example"], Value::Null);
    assert_eq!(answer["exampleUnavailableReason"], "NoIssue");
    Ok(())
}
