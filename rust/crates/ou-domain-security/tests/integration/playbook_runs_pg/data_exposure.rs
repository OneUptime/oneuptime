//! The template *Close a Data Exposure* (`SecurityPlaybookTemplates.ts`) on a case that names
//! people and hosts in any script beside its data store.

use super::{email_of, step, world, TestResult};
use ou_domain_platform::data_security::exposure::checklist::{ChecklistItem, CHECKLIST_ITEMS};
use serde_json::{json, Value};
use uuid::Uuid;

/// The template's steps, as the Dashboard saves them.
fn template() -> Value {
    let of_a_store = |id: &str, action: &str, needs_approval: bool| {
        let mut step = step(id, action, json!({}));
        step["requiresApproval"] = json!(needs_approval);
        step["continueOnFailure"] = json!(true);
        step
    };
    let tasks = CHECKLIST_ITEMS.map(ChecklistItem::task);
    json!([
        of_a_store("tell", "Notify Data Store Owners", false),
        of_a_store("block", "Block Data Store Public Access", true),
        of_a_store("revoke", "Revoke Data Store Sharing", true),
        step("tasks", "Add Case Tasks", json!({ "tasks": tasks })),
    ])
}

/// The store's owner is told, and the run waits for whoever may approve that its public access is
/// blocked.
#[tokio::test]
async fn a_case_whose_names_are_in_any_script_comes_to_its_first_approval() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore"
           ("_id", "version", "projectId", "name", "storeKey", "kind", "sensitivity", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Kundenakten', 's3:kundenakten', 'AWS S3 Bucket', 'Restricted', NOW(), NOW())"#,
    )
    .bind(store)
    .bind(w.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreOwnerUser" ("_id", "version", "projectId", "dataStoreId", "userId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, NOW(), NOW())"#,
    )
    .bind(w.project)
    .bind(store)
    .bind(w.ana)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "SecurityCase" SET "entities" = $2 WHERE "_id" = $1"#)
        .bind(w.case)
        .bind(json!([
            { "type": "User", "value": "José García" },
            { "type": "User", "value": r"NT-AUTORITÄT\SYSTEM" },
            { "type": "User", "value": r"WIN-7\Администратор" },
            { "type": "Host", "value": "デスクトップ-01" },
            { "type": "Data Store", "value": "data-store:s3:kundenakten" }
        ]))
        .execute(&pool)
        .await?;

    let playbook = w.playbook("Close a Data Exposure", template()).await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    let (status, index, results, error) = w.run_row(run).await?;
    let came_to = (status.as_str(), index, error);
    assert_eq!(came_to, ("Waiting for Approval", 1, None), "{results}");
    let told = "Emailed 1 owner of 1 data store.";
    assert_eq!(results[0]["message"], json!(told));
    assert_eq!(
        w.step_statuses(run).await?,
        ["Succeeded", "Waiting for Approval", "Pending", "Pending"]
    );
    let mail = w.mail_with("[SEC-1] Odd [sign-ins] on *db-1*");
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].0, email_of("ana"));
    assert!(mail[0].1.contains("Kundenakten"), "{}", mail[0].1);
    assert_eq!(
        w.lines("ApprovalRequested").await?,
        ["⏸️ Playbook **Close a Data Exposure** is waiting for approval to run step 2 (Block public access to data stores)."]
    );
    Ok(())
}
