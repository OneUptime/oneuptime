use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::plan_limits::PlanLimits;
use super::words::{CardWords, Sentence};
use super::{
    action, arg_bool, arg_optional_number, arg_string_array, check_before_approval, check_gates,
    delete_permissions, execute, read_permissions, setup_action, ActionFailure, ActionResult,
    Prepared, SetupAction, SetupActionContext, SetupRefusal, ToolRefusal,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[derive(Debug)]
struct FakeAction {
    mode: &'static str,
}

#[async_trait]
impl SetupAction for FakeAction {
    fn name(&self) -> &'static str {
        "fake_setup_action"
    }
    fn description(&self) -> &'static str {
        "fake"
    }
    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![vec!["CreateProjectMonitor"]]
    }
    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Monitors]
    }
    fn plan_order(&self) -> u32 {
        1
    }
    fn title(&self, _args: &Map<String, Value>) -> Sentence {
        Sentence::plain("Fake")
    }
    async fn prepare(&self, args: Map<String, Value>, _ctx: &SetupActionContext) -> Prepared {
        Prepared {
            arguments: args,
            ..Prepared::default()
        }
    }
    async fn check(
        &self,
        _args: &Map<String, Value>,
        _ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        (self.mode == "refuse_check").then(|| SetupRefusal::told("check refused"))
    }
    async fn execute(
        &self,
        _args: &Map<String, Value>,
        _ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        match self.mode {
            "ok" => Ok(ActionResult {
                text_for_llm: "done".to_string(),
                row_count: 1,
                citation: Sentence::plain("Done"),
                citation_target: None,
                card: None,
                record_seen: None,
            }),
            "not_auth" => Err(ActionFailure::NotAuthorized("denied".to_string())),
            "payment" => Err(ActionFailure::PaymentRequired("upgrade".to_string())),
            "conflict" => Err(ActionFailure::Conflict("exists".to_string())),
            _ => Err(ActionFailure::BadData("bad input".to_string())),
        }
    }
}

#[test]
fn setup_actions_mod_pure_helpers_and_conversions_are_covered() {
    for r in [
        ToolRefusal::Permission,
        ToolRefusal::TeamBlock,
        ToolRefusal::Plan,
        ToolRefusal::NotAllowed,
        ToolRefusal::ProductOff,
    ] {
        assert!(!r.as_str().is_empty());
    }

    assert!(matches!(
        ActionFailure::from(DbError::NotAuthorized("x".to_string())),
        ActionFailure::NotAuthorized(_)
    ));
    assert!(matches!(
        ActionFailure::from(DbError::NotAuthenticated("x".to_string())),
        ActionFailure::NotAuthorized(_)
    ));
    assert!(matches!(
        ActionFailure::from(DbError::PaymentRequired("x".to_string())),
        ActionFailure::PaymentRequired(_)
    ));
    assert!(matches!(
        ActionFailure::from(DbError::BadData("x".to_string())),
        ActionFailure::BadData(_)
    ));
    // Asking again cannot help somebody who may not write the column.
    assert!(matches!(
        ActionFailure::from(DbError::BadData(
            "User is not allowed to update on name column of Monitor. You need one of these permissions: Project Owner."
                .to_string()
        )),
        ActionFailure::NotAuthorized(_)
    ));
    assert!(matches!(
        ActionFailure::from(DbError::Database("x".to_string())),
        ActionFailure::Failed(_)
    ));

    assert!(action("set_up_monitor").is_some());
    assert!(setup_action("create_workflow").is_none());
    assert!(setup_action("set_up_monitor").is_some());
    let def = FakeAction { mode: "ok" }.definition();
    assert_eq!(def.name, "fake_setup_action");
    assert!(FakeAction { mode: "ok" }.takes_only_its_schema());

    assert!(!read_permissions("Monitor").is_empty());
    assert!(!delete_permissions("Monitor").is_empty());

    let args = obj(json!({
        "arr": ["a", 1, "b"],
        "t": "true",
        "f": "false",
        "b": true,
        "oct": "0o10",
        "bin": "0b101",
        "pos_inf": "Infinity",
        "neg_inf": "-Infinity"
    }));
    assert_eq!(
        arg_string_array(&args, "arr"),
        Some(vec!["a".to_string(), "b".to_string()])
    );
    assert_eq!(arg_bool(&args, "t"), Some(true));
    assert_eq!(arg_bool(&args, "f"), Some(false));
    assert_eq!(arg_bool(&args, "b"), Some(true));
    assert_eq!(arg_bool(&args, "missing"), None);
    assert_eq!(arg_optional_number(&args, "oct"), Some(8.0));
    assert_eq!(arg_optional_number(&args, "bin"), Some(5.0));
    assert_eq!(arg_optional_number(&args, "pos_inf"), Some(f64::INFINITY));
    assert_eq!(
        arg_optional_number(&args, "neg_inf"),
        Some(f64::NEG_INFINITY)
    );
}

#[tokio::test]
async fn setup_action_gates_check_before_approval_and_execute_branches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let mk_ctx = |props: InteractionProps, products: Option<ServerProducts>| SetupActionContext {
        project_id,
        conversation: None,
        props,
        service: service.clone(),
        pool: pool.clone(),
        language: None,
        planned: Vec::new(),
        billing_enabled: false,
        products,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    };

    let fake_ok = FakeAction { mode: "ok" };

    // 1. Multi-tenant request -> not scoped to project
    let mut multi = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    multi.is_multi_tenant_request = true;
    let ctx_multi = mk_ctx(multi, None);
    let dbg = format!("{ctx_multi:?}");
    assert!(dbg.contains("SetupActionContext"));
    assert_eq!(
        check_gates(&fake_ok, &Map::new(), &ctx_multi)
            .await
            .and_then(|o| o.refusal),
        Some(ToolRefusal::NotAllowed)
    );

    // 2. Root request (no signed-in person)
    let ctx_root = mk_ctx(InteractionProps::root(), None);
    assert_eq!(
        check_gates(&fake_ok, &Map::new(), &ctx_root)
            .await
            .and_then(|o| o.refusal),
        Some(ToolRefusal::NotAllowed)
    );

    // 3. Master admin with wrong tenant -> has_person true, tenant mismatch
    let mut wrong_tenant =
        InteractionProps::for_user(user_id.to_string(), Some(Uuid::new_v4().to_string()));
    wrong_tenant.is_master_admin = true;
    assert_eq!(
        check_gates(&fake_ok, &Map::new(), &mk_ctx(wrong_tenant, None))
            .await
            .and_then(|o| o.refusal),
        Some(ToolRefusal::NotAllowed)
    );

    // 4. Signed-in user without required permission -> Permission refusal
    let no_perm = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    assert_eq!(
        check_gates(&fake_ok, &Map::new(), &mk_ctx(no_perm, None))
            .await
            .and_then(|o| o.refusal),
        Some(ToolRefusal::Permission)
    );

    // 5. Signed-in user with permission + Monitors product switched off -> ProductOff
    let mut allowed = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    allowed.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "CreateProjectMonitor".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let products_off = ServerProducts::new(service.clone(), "status-pages", false);
    assert_eq!(
        check_gates(
            &fake_ok,
            &Map::new(),
            &mk_ctx(allowed.clone(), Some(products_off))
        )
        .await
        .and_then(|o| o.refusal),
        Some(ToolRefusal::ProductOff)
    );

    // 6. check_before_approval & execute outcome variants
    let good_ctx = mk_ctx(allowed, None);
    assert!(fake_ok.asks_in_every_mode(&Map::new(), &CardWords::default()));
    assert!(check_before_approval(
        &FakeAction {
            mode: "refuse_check"
        },
        &Map::new(),
        &good_ctx
    )
    .await
    .is_some());
    assert!(check_before_approval(&fake_ok, &Map::new(), &good_ctx)
        .await
        .is_none());

    assert!(execute(&fake_ok, &Map::new(), &good_ctx).await.is_success());
    assert_eq!(
        execute(&FakeAction { mode: "not_auth" }, &Map::new(), &good_ctx)
            .await
            .refusal,
        Some(ToolRefusal::NotAllowed)
    );
    assert_eq!(
        execute(&FakeAction { mode: "payment" }, &Map::new(), &good_ctx)
            .await
            .refusal,
        Some(ToolRefusal::Plan)
    );
    assert!(
        execute(&FakeAction { mode: "conflict" }, &Map::new(), &good_ctx)
            .await
            .text_for_llm
            .starts_with("Not done:")
    );
    assert!(execute(&FakeAction { mode: "bad" }, &Map::new(), &good_ctx)
        .await
        .text_for_llm
        .starts_with("Error executing"));
    Ok(())
}
