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

#[tokio::test]
async fn an_example_leaves_out_what_its_reader_may_not_read() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let label = Uuid::new_v4().to_string();
    let viewer = platform.member("SecurityViewer").await?;
    // One whose role reaches the stores labelled Shop, and one who reads every issue, but only the
    // stores of another label.
    let (of_the_shop, _) = platform
        .member_with(&[("SecurityViewer", &[label.clone()][..])])
        .await?;
    let (issue_reader, _) = platform
        .member_with(&[
            ("ReadDataSecurityIssue", &[][..]),
            ("ReadDataStore", &[Uuid::new_v4().to_string()][..]),
        ])
        .await?;
    let (exports, payroll, issue) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'Shop', 'shop', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "region")
                   VALUES ('{exports}', 1, '{{project}}', 'shop-exports', 'a', 'AWS S3 Bucket', 'aws',
                           'eu-west-1'),
                          ('{payroll}', 1, '{{project}}', 'payroll-archive', 'b', 'AWS S3 Bucket',
                           'aws', 'us-east-1')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{exports}', '{label}')"#
            ),
            // The archive holds a copy of the exports.
            &format!(
                r#"INSERT INTO "DataSecurityFlow" ("_id", "version", "projectId", "flowKey", "kind",
                                                   "sourceDataStoreId", "destinationDataStoreId",
                                                   "overlapPercent")
                   VALUES ('{}', 1, '{{project}}', 'copy', 'Copy', '{exports}', '{payroll}', 80)"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                                                    "issueKey", "checkId", "title", "severity",
                                                    "status", "riskScore")
                   VALUES ('{issue}', 1, '{{project}}', '{exports}', 'i1', 'public-read',
                           'Anyone on the internet can read it', 'Critical', 'Open', 90)"#
            ),
        ])
        .await?;

    let not_shown = |example: &Value| -> Vec<String> {
        example["data"]["facts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|fact| fact["fact"].as_str())
            .filter(|fact| fact.starts_with("not shown"))
            .map(str::to_string)
            .collect()
    };
    let path = "/data-security/ai-input";
    let ask = json!({ "withExample": true });

    // A role over the whole project: every fact.
    let (status, answer) = platform.post_api(&viewer, path, ask.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let example = &answer["example"];
    assert_eq!(not_shown(example), Vec::<String>::new(), "{example}");
    assert!(
        example["data"].to_string().contains("payroll-archive"),
        "{example}"
    );

    // One that reaches the exports only: where they were copied to is not named, and that a fact
    // is missing is said.
    let (status, answer) = platform.post_api(&of_the_shop, path, ask.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let example = &answer["example"];
    assert_eq!(
        not_shown(example),
        vec![
            "not shown, because it rests on what you may not read: where the store's data flows"
                .to_string()
        ],
        "{example}"
    );
    let told = answer.to_string();
    assert!(told.contains("shop-exports"), "{told}");
    assert!(!told.contains("payroll-archive"), "{told}");

    // The issue without its store: neither the facts nor what Fix with AI would ask name it.
    let (status, answer) = platform.post_api(&issue_reader, path, ask).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let example = &answer["example"];
    assert_eq!(example["dataSecurityIssueId"], issue.to_string());
    assert!(not_shown(example)
        .contains(&"not shown, because it rests on what you may not read: the store".to_string()));
    let told = answer.to_string();
    assert!(!told.contains("shop-exports"), "{told}");
    assert!(!told.contains("payroll-archive"), "{told}");
    Ok(())
}
