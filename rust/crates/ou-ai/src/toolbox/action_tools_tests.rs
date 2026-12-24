use std::sync::Arc;

use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn an_id_that_is_given_has_to_be_one() {
    let id = Uuid::new_v4();
    assert_eq!(opt_arg_uuid(&json!({}), "x"), Ok(None));
    assert!(opt_arg_uuid(&json!({"x": "not-a-uuid"}), "x").is_err());
    assert_eq!(
        opt_arg_uuid(&json!({"x": id.to_string()}), "x"),
        Ok(Some(id))
    );
}

#[tokio::test]
async fn action_tools_cover_validation_not_found_and_empty_project_paths() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'ActToolsProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("at-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Owner', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("o-{}@example.com", user_id.simple()))
    .bind(format!("o-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let props = owner_props(project_id, user_id);
    let exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(Arc::clone(&service), props);

    // list_command_targets on empty project
    let targets = exec.tool_list_command_targets().await?;
    assert!(targets.success);

    // run_kubectl / run_infrastructure_command / cloud_live_read missing args
    assert!(exec.tool_run_kubectl(&json!({})).await.is_err());
    assert!(exec
        .tool_run_infrastructure_command(&json!({}))
        .await
        .is_err());
    let (aws, account) = (
        ou_resource_policy::AiResourceType::AwsAccount,
        Uuid::new_v4(),
    );
    let place = Place::resource(aws, account, None);
    let read = "aws ec2 describe-instances";
    assert!(exec
        .cloud_live_read(aws, account, &place, read)
        .await
        .is_err());

    Ok(())
}
