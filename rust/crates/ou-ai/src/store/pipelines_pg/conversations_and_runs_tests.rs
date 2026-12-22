use chrono::Utc;
use ou_db_pg::DbError;
use serde_json::json;
use uuid::Uuid;

use super::PgAiPipelinesStore;
use crate::store::{
    AiPipelineStore, AiRunRecord, ApprovalDecisionInput, CreateConversationMessageInput,
    UpsertConversationInput,
};

#[tokio::test]
async fn pg_record_approval_decision_covers_unscoped_message_run_lookup_and_cross_tenant_rejection(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgAiPipelinesStore::new(pool.clone());

    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    let conv_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let msg_id = Uuid::new_v4();
    let now = Utc::now();

    for (pid, name) in [(project_a, "Conv A"), (project_b, "Conv B")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ($1, $2, $2, 1, $3, $4)"#,
        )
        .bind(pid)
        .bind(now)
        .bind(name)
        .bind(format!("conv-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }

    let conv = store
        .upsert_conversation(UpsertConversationInput {
            conversation_id: conv_id.to_string(),
            project_id: project_a.to_string(),
            title: Some("Incident chat".to_string()),
            ..UpsertConversationInput::default()
        })
        .await?;
    assert_eq!(conv.conversation_id, conv_id.to_string());
    assert!(store
        .get_conversation(&conv_id.to_string())
        .await?
        .is_some());

    store
        .create_run(AiRunRecord::new(
            run_id.to_string(),
            project_a.to_string(),
            "Chat",
            "Running",
        ))
        .await?;

    store
        .create_conversation_message(CreateConversationMessageInput {
            id: Some(msg_id.to_string()),
            project_id: project_a.to_string(),
            conversation_id: conv_id.to_string(),
            role: "Assistant".to_string(),
            status: "Completed".to_string(),
            ai_run_id: Some(run_id.to_string()),
            tool_actions: Some(json!([
                { "approvalId": "appr-1", "status": "Pending", "toolName": "create_monitor" }
            ])),
            ..CreateConversationMessageInput::default()
        })
        .await?;

    // 1. Lookup by message_id WITHOUT project_id (exercises lines 771-780 & AIRun project lookup lines 871-877)
    let rec1 = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-1".to_string(),
            decision: "approve".to_string(),
            project_id: None,
            ai_run_id: None,
            message_id: Some(msg_id.to_string()),
            tool_name: Some("create_monitor".to_string()),
            user_id: None,
        })
        .await?;
    assert!(rec1.message_updated);
    assert_eq!(rec1.event_type, "ActionExecuted");
    assert!(rec1.event_id.is_some());

    // 2. Lookup by ai_run_id WITH project_id (lines 783-796)
    let rec2 = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-2".to_string(),
            decision: "reject".to_string(),
            project_id: Some(project_a.to_string()),
            ai_run_id: Some(run_id.to_string()),
            message_id: None,
            tool_name: Some("create_monitor".to_string()),
            user_id: None,
        })
        .await?;
    assert!(rec2.message_updated);
    assert_eq!(rec2.event_type, "ActionDenied");

    // 3. Lookup by ai_run_id WITHOUT project_id when AIRun exists (resolves project from AIRun)
    let rec3 = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-3".to_string(),
            decision: "approve".to_string(),
            project_id: None,
            ai_run_id: Some(run_id.to_string()),
            message_id: None,
            tool_name: None,
            user_id: None,
        })
        .await?;
    assert!(rec3.message_updated);

    // 3b. Lookup by ai_run_id WITHOUT project_id when AIRun is absent (exercises unscoped fallback query)
    let orphan_run = Uuid::new_v4();
    let rec_orphan = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-3b".to_string(),
            decision: "approve".to_string(),
            project_id: None,
            ai_run_id: Some(orphan_run.to_string()),
            message_id: None,
            tool_name: None,
            user_id: None,
        })
        .await?;
    assert!(!rec_orphan.message_updated);
    assert!(rec_orphan.event_id.is_none());

    // 3c. Message in project_a whose linked aiRunId belongs to project_b -> cross-tenant Forbidden on run check
    let run_b = Uuid::new_v4();
    let cross_msg = Uuid::new_v4();
    store
        .create_run(AiRunRecord::new(
            run_b.to_string(),
            project_b.to_string(),
            "Chat",
            "Running",
        ))
        .await?;
    store
        .create_conversation_message(CreateConversationMessageInput {
            id: Some(cross_msg.to_string()),
            project_id: project_a.to_string(),
            conversation_id: conv_id.to_string(),
            role: "Assistant".to_string(),
            status: "Completed".to_string(),
            ai_run_id: Some(run_b.to_string()),
            tool_actions: Some(json!([])),
            ..CreateConversationMessageInput::default()
        })
        .await?;
    let cross_run_err = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-3c".to_string(),
            decision: "approve".to_string(),
            project_id: None,
            ai_run_id: None,
            message_id: Some(cross_msg.to_string()),
            tool_name: None,
            user_id: None,
        })
        .await;
    assert!(matches!(cross_run_err, Err(DbError::Forbidden(_))));

    // 4. Cross-tenant message_id under project_b -> Forbidden (lines 761-766)
    let err = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-4".to_string(),
            decision: "approve".to_string(),
            project_id: Some(project_b.to_string()),
            ai_run_id: None,
            message_id: Some(msg_id.to_string()),
            tool_name: None,
            user_id: None,
        })
        .await;
    assert!(matches!(err, Err(DbError::Forbidden(_))));

    // 5. Invalid decision -> BadData; cross-tenant explicit ai_run_id -> Forbidden
    assert!(matches!(
        store
            .record_approval_decision(ApprovalDecisionInput {
                approval_id: "appr-5".to_string(),
                decision: "maybe".to_string(),
                project_id: None,
                ai_run_id: None,
                message_id: None,
                tool_name: None,
                user_id: None,
            })
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        store
            .record_approval_decision(ApprovalDecisionInput {
                approval_id: "appr-6".to_string(),
                decision: "approve".to_string(),
                project_id: Some(project_b.to_string()),
                ai_run_id: Some(run_id.to_string()),
                message_id: None,
                tool_name: None,
                user_id: None,
            })
            .await,
        Err(DbError::Forbidden(_))
    ));
    // Explicit message_id + ai_run_id where message belongs to project_a and no project_id passed
    let rec_both = store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "appr-7".to_string(),
            decision: "reject".to_string(),
            project_id: Some(project_a.to_string()),
            ai_run_id: Some(run_id.to_string()),
            message_id: Some(msg_id.to_string()),
            tool_name: Some("create_monitor".to_string()),
            user_id: None,
        })
        .await?;
    assert!(rec_both.message_updated);

    // 6. has_active_investigation: invalid subject_kind & invalid uuid -> false; Incident & Alert false
    assert!(
        !store
            .pg_has_active_investigation("monitor", &Uuid::new_v4().to_string())
            .await?
    );
    assert!(
        !store
            .pg_has_active_investigation("incident", "not-a-uuid")
            .await?
    );
    assert!(
        !store
            .pg_has_active_investigation("incident", &Uuid::new_v4().to_string())
            .await?
    );
    assert!(
        !store
            .pg_has_active_investigation("alert", &Uuid::new_v4().to_string())
            .await?
    );
    Ok(())
}
