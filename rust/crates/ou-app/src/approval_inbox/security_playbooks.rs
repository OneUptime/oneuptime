//! Security Playbook approval adapter (`SecurityPlaybookApprovalAdapter`, `#16118`): lists
//! `SecurityPlaybookRun` rows waiting for approval and decides them through
//! [`ou_domain_platform::security_playbook_decision::decide_step`]. A run is decided here by
//! whoever may decide it on its case's page, and the list says so of each by the same rule
//! ([`changeable_playbook_runs`]).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::unified_approval::{
    clean_reason, row_text, row_time, subject_type, truncate_text, ApprovalContext, ApprovalError,
    ApprovalPage, ApprovalSource, UnifiedApprovalDecisionAction, UnifiedApprovalDecisionRequest,
    UnifiedApprovalDecisionResult, UnifiedApprovalEngine, UnifiedApprovalItem,
    UnifiedApprovalRiskLevel, UnifiedApprovalStatus, PREVIEW_MAX_LENGTH,
};
use ou_ai::AiError;
use ou_db_pg::server_products::{product_off_message, ProductKey, ServerProducts};
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{find_table, DatabaseRequestType, PgService};
use ou_domain_platform::security_playbook_decision::{
    changeable_playbook_runs, decide_step, StepDecision, RUN_CHANGE_REFUSED_MESSAGE,
};
use ou_domain_platform::PlatformError;
use ou_notifications::playbook_approval::{action_title, acts_on_entities, targets_digest};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

const RUN_TABLE: &str = "SecurityPlaybookRun";
const WAITING_FOR_APPROVAL: &str = "Waiting for Approval";
const PROPOSED_TARGET_STATE: &str = "Proposed";
const INVALID_RUN_ID_MESSAGE: &str = "A valid security playbook run ID is required.";
const INVALID_PROJECT_ID_MESSAGE: &str = "A valid project ID is required.";
const DECIDE_PERMISSION_DENIED_MESSAGE: &str =
    "Approving or rejecting a playbook step takes a role that can run playbooks.";

const RUN_SELECT: [&str; 11] = [
    "_id",
    "projectId",
    "status",
    "steps",
    "stepResults",
    "currentStepIndex",
    "triggeredByUserId",
    "securityCaseId",
    "playbookName",
    "startedAt",
    "createdAt",
];

/// Security playbook steps waiting for approval, decided through
/// [`ou_domain_platform::security_playbook_decision::decide_step`].
pub struct SecurityPlaybookApprovals {
    pool: PgPool,
    service: Arc<PgService>,
    workspace_messaging: Arc<dyn WorkspaceMessaging>,
    products: Option<ServerProducts>,
}

impl std::fmt::Debug for SecurityPlaybookApprovals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecurityPlaybookApprovals")
            .field("has_products", &self.products.is_some())
            .finish_non_exhaustive()
    }
}

impl SecurityPlaybookApprovals {
    /// Creates a new Security Playbook approval adapter backed by PostgreSQL.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        workspace_messaging: Arc<dyn WorkspaceMessaging>,
    ) -> Self {
        Self {
            pool,
            service,
            workspace_messaging,
            products: None,
        }
    }

    /// Refuses decisions while Security Events is switched off on this server.
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    fn can_read(context: &ApprovalContext) -> bool {
        context.holds_table_permission(RUN_TABLE, DatabaseRequestType::Read)
    }

    fn can_decide(context: &ApprovalContext) -> bool {
        context.holds_table_permission(RUN_TABLE, DatabaseRequestType::Update)
    }

    async fn read_rows(
        &self,
        context: &ApprovalContext,
        query: Map<String, Value>,
        limit: u32,
    ) -> Result<Vec<Map<String, Value>>, ApprovalError> {
        let table = find_table(RUN_TABLE)
            .ok_or_else(|| AiError::Internal(format!("{RUN_TABLE} is not a known table")))?;
        let select: Map<String, Value> = RUN_SELECT
            .iter()
            .map(|col| ((*col).to_string(), Value::Bool(true)))
            .collect();
        let mut sort = Map::new();
        sort.insert("createdAt".to_string(), json!("DESC"));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                &context.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// `runs` as the list shows them: the step each waits on, and whether the caller may decide
    /// it, which the decision itself asks the same way.
    async fn shown(
        &self,
        context: &ApprovalContext,
        runs: &[Map<String, Value>],
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        let id_of = |run: &Map<String, Value>| Uuid::parse_str(&row_text(run, "_id")?).ok();
        let may_decide = Self::can_decide(context);
        let mut decided_by_them = HashSet::new();
        if may_decide {
            let project_id = Uuid::parse_str(context.project_id.trim())
                .map_err(|_| ApprovalError::bad_data(INVALID_PROJECT_ID_MESSAGE))?;
            let ids: Vec<Uuid> = runs.iter().filter_map(id_of).collect();
            decided_by_them =
                changeable_playbook_runs(&self.service, project_id, &ids, &context.props)
                    .await
                    .map_err(map_platform_error)?;
        }
        Ok(runs
            .iter()
            .filter_map(|run| {
                let refusal = if !may_decide {
                    Some(DECIDE_PERMISSION_DENIED_MESSAGE)
                } else if id_of(run).is_some_and(|id| decided_by_them.contains(&id)) {
                    None
                } else {
                    Some(RUN_CHANGE_REFUSED_MESSAGE)
                };
                normalize_run(run, context, refusal)
            })
            .collect())
    }
}

struct WaitingStepInfo {
    step_index: usize,
    step_id: String,
    action: String,
    step_title: String,
    targets_digest: String,
    proposed_targets: Vec<String>,
}

fn non_empty_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn stored_array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn extract_waiting_step(row: &Map<String, Value>) -> Option<WaitingStepInfo> {
    let steps = stored_array(row.get("steps"));
    let results = stored_array(row.get("stepResults"));
    let raw_index = row
        .get("currentStepIndex")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let step_index = usize::try_from(raw_index).ok()?;
    let step = steps.get(step_index)?;
    let step_id = non_empty_str(step, "id")?.to_string();
    let action = non_empty_str(step, "action")
        .unwrap_or_default()
        .to_string();
    let step_title = non_empty_str(step, "title")
        .unwrap_or_else(|| action_title(&action))
        .to_string();
    let result = results
        .iter()
        .find(|entry| non_empty_str(entry, "stepId") == Some(step_id.as_str()));
    let targets = result
        .and_then(|entry| entry.get("targets"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let digest = targets_digest(&action, step.pointer("/config/connectionId"), targets);
    let proposed_targets: Vec<String> = targets
        .iter()
        .filter(|t| non_empty_str(t, "state") == Some(PROPOSED_TARGET_STATE))
        .filter_map(|t| non_empty_str(t, "value").map(ToString::to_string))
        .collect();
    Some(WaitingStepInfo {
        step_index,
        step_id,
        action,
        step_title,
        targets_digest: digest,
        proposed_targets,
    })
}

/// The run `row` as the list shows it, with `refusal`: why the caller may not decide its step, if
/// they may not.
fn normalize_run(
    row: &Map<String, Value>,
    context: &ApprovalContext,
    refusal: Option<&str>,
) -> Option<UnifiedApprovalItem> {
    if row_text(row, "status").as_deref() != Some(WAITING_FOR_APPROVAL) {
        return None;
    }
    let waiting = extract_waiting_step(row)?;
    let run_id = row_text(row, "_id")?;
    let project_id = row_text(row, "projectId").unwrap_or_else(|| context.project_id.clone());
    let playbook_name = row_text(row, "playbookName");
    let security_case_id = row_text(row, "securityCaseId");
    let triggered_by = row_text(row, "triggeredByUserId");
    let created_at = row_time(row, "startedAt")
        .or_else(|| row_time(row, "createdAt"))
        .unwrap_or(context.now);

    let title = format!(
        "{}: {}",
        playbook_name.as_deref().unwrap_or("Security Playbook"),
        waiting.step_title
    );
    let summary = if waiting.proposed_targets.is_empty() {
        format!(
            "Step {} ({}) is waiting for approval.",
            waiting.step_index + 1,
            waiting.step_title
        )
    } else {
        truncate_text(
            &format!(
                "{} on {}",
                waiting.step_title,
                waiting.proposed_targets.join(", ")
            ),
            PREVIEW_MAX_LENGTH,
        )
    };
    let action_preview = if waiting.proposed_targets.is_empty() {
        waiting.step_title.clone()
    } else {
        truncate_text(
            &format!("Targets: {}", waiting.proposed_targets.join(", ")),
            PREVIEW_MAX_LENGTH,
        )
    };
    let risk_level = if acts_on_entities(&waiting.action) {
        UnifiedApprovalRiskLevel::Critical
    } else {
        UnifiedApprovalRiskLevel::High
    };
    let deep_link_path = security_case_id
        .as_deref()
        .map(|case_id| ApprovalPage::CasePlaybookRuns(case_id).path(&project_id));

    let mut metadata = Map::new();
    metadata.insert("stepIndex".to_string(), json!(waiting.step_index));
    metadata.insert("stepId".to_string(), json!(waiting.step_id));
    metadata.insert("action".to_string(), json!(waiting.action));
    metadata.insert("targetsDigest".to_string(), json!(waiting.targets_digest));
    if let Some(case_id) = &security_case_id {
        metadata.insert("securityCaseId".to_string(), json!(case_id));
    }

    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::SecurityPlaybook,
        &run_id,
        &project_id,
        title,
        created_at,
    );
    item.summary = summary;
    item.risk_level = risk_level;
    item.status = UnifiedApprovalStatus::Pending;
    item.requested_by_user_id = triggered_by.clone();
    item.plan_fingerprint = Some(waiting.targets_digest);
    item.subject_type = Some(subject_type::SECURITY_CASE.to_string());
    item.subject_id = security_case_id;
    item.subject_name = playbook_name;
    item.action_preview = Some(action_preview);
    item.deep_link_path = deep_link_path;
    item.enforce_separation_of_duties = triggered_by.is_some();
    item.separation_of_duties_applies_to_dismiss = false;
    item.requires_plan_fingerprint = false;
    item.requires_dismiss_reason = false;
    item.metadata = Some(metadata);

    item.set_eligibility(context, Some(refusal.is_none()), refusal);
    Some(item)
}

fn map_platform_error(err: PlatformError) -> ApprovalError {
    match err {
        PlatformError::BadData(msg) => ApprovalError::bad_data(msg),
        PlatformError::NotFound(msg) => ApprovalError::not_found(msg),
        PlatformError::NotAuthorized(msg) | PlatformError::Forbidden(msg) => {
            ApprovalError::not_authorized(msg)
        }
        PlatformError::Internal(why) | PlatformError::ThrownInternal(why) => {
            ApprovalError::from(AiError::Internal(why))
        }
        said => ApprovalError::from(AiError::Failed(said.to_string())),
    }
}

#[async_trait]
impl ApprovalSource for SecurityPlaybookApprovals {
    fn engine(&self) -> UnifiedApprovalEngine {
        UnifiedApprovalEngine::SecurityPlaybook
    }

    async fn list_pending(
        &self,
        context: &ApprovalContext,
        limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        if !Self::can_read(context) {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(context.project_id));
        query.insert("status".to_string(), json!(WAITING_FOR_APPROVAL));
        let rows = self
            .read_rows(context, query, u32::try_from(limit).unwrap_or(u32::MAX))
            .await?;
        self.shown(context, &rows).await
    }

    async fn find(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        if Uuid::parse_str(source_record_id.trim()).is_err() || !Self::can_read(context) {
            return Ok(None);
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(source_record_id.trim()));
        query.insert("projectId".to_string(), json!(context.project_id));
        let rows = self.read_rows(context, query, 1).await?;
        Ok(self.shown(context, &rows).await?.pop())
    }

    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        if let Some(products) = &self.products {
            if let Some(off) = products.first_off(&[ProductKey::SecurityEvents]).await {
                return Err(ApprovalError::not_authorized(product_off_message(off)));
            }
        }
        let run_id = Uuid::parse_str(source_record_id.trim())
            .map_err(|_| ApprovalError::bad_data(INVALID_RUN_ID_MESSAGE))?;
        let project_id = Uuid::parse_str(context.project_id.trim())
            .map_err(|_| ApprovalError::bad_data(INVALID_PROJECT_ID_MESSAGE))?;
        let user_id = Uuid::parse_str(context.user_id.trim())
            .map_err(|_| ApprovalError::bad_data("A valid user ID is required."))?;

        if !Self::can_decide(context) {
            return Err(ApprovalError::not_authorized(
                DECIDE_PERMISSION_DENIED_MESSAGE,
            ));
        }

        let expected_step_id = current
            .metadata
            .as_ref()
            .and_then(|meta| meta.get("stepId"))
            .and_then(Value::as_str);
        let expected_digest = request
            .plan_fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|fp| !fp.is_empty());
        let expected = expected_step_id.zip(expected_digest);

        let is_approve = request.action == UnifiedApprovalDecisionAction::Approve;
        let comment = clean_reason(request.reason.as_deref()).unwrap_or_default();

        decide_step(
            &self.pool,
            Some(&self.workspace_messaging),
            &StepDecision {
                project_id,
                run_id,
                user_id,
                approved: is_approve,
                comment: &comment,
                targets: request.targets.as_deref(),
                expected,
                from: request.from.as_deref(),
                audit: Some((self.service.as_ref(), &context.props)),
            },
        )
        .await
        .map_err(map_platform_error)?;

        let status = if is_approve {
            UnifiedApprovalStatus::Approved
        } else {
            UnifiedApprovalStatus::Dismissed
        };
        let message = if is_approve {
            "Security playbook step approved and queued to execute."
        } else {
            "Security playbook step rejected and run cancelled."
        };
        let mut result = UnifiedApprovalDecisionResult::new(
            UnifiedApprovalEngine::SecurityPlaybook,
            source_record_id,
            request,
            context,
            status,
            message,
        );
        result.received_approvals = u32::from(is_approve);
        result.required_approvals = 1;
        result.is_awaiting_more_approvals = false;
        result.engine_result = Some(json!({
            "runId": run_id.to_string(),
            "decision": if is_approve { "Approved" } else { "Rejected" },
        }));
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ou_db_pg::{
        InteractionProps, NotPortedWorkspaceMessaging, PgServiceConfig, SqlxPgExecutor,
    };
    use ou_wire::ExceptionCode;
    use sqlx::postgres::PgPoolOptions;
    use std::time::Duration;

    #[tokio::test]
    async fn security_playbook_approvals_covers_debug_errors_normalization_and_guards(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let adapter = SecurityPlaybookApprovals::new(
            pool,
            Arc::clone(&service),
            Arc::new(NotPortedWorkspaceMessaging),
        );
        assert!(format!("{adapter:?}").contains("SecurityPlaybookApprovals"));
        assert_eq!(adapter.engine(), UnifiedApprovalEngine::SecurityPlaybook);

        // Error mappings
        let _ = map_platform_error(PlatformError::BadData("b".into()));
        let _ = map_platform_error(PlatformError::NotFound("n".into()));
        let _ = map_platform_error(PlatformError::NotAuthorized("a".into()));
        let _ = map_platform_error(PlatformError::Forbidden("f".into()));
        assert!(matches!(
            map_platform_error(PlatformError::Internal("i".into())),
            ApprovalError::Ai(AiError::Internal(_))
        ));
        assert!(matches!(
            map_platform_error(PlatformError::Refused {
                code: ExceptionCode::ServerException,
                message: "said".into(),
            }),
            ApprovalError::Ai(AiError::Failed(said)) if said == "said"
        ));

        // normalize_run: non-waiting -> None, empty targets vs proposed targets
        let project_id = Uuid::new_v4().to_string();
        let user_id = Uuid::new_v4().to_string();
        let ctx =
            ApprovalContext::new(&project_id, &user_id, &InteractionProps::root(), Utc::now());
        let non_waiting = json!({ "_id": Uuid::new_v4().to_string(), "status": "Running" });
        assert!(
            normalize_run(non_waiting.as_object().unwrap_or(&Map::new()), &ctx, None).is_none()
        );

        let waiting_empty = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id,
            "status": WAITING_FOR_APPROVAL,
            "currentStepIndex": 0,
            "steps": [{ "id": "st-1", "action": "notify" }],
            "stepResults": [{ "stepId": "st-1", "targets": [] }]
        });
        let run = waiting_empty.as_object().ok_or("a run")?;
        let item_empty =
            normalize_run(run, &ctx, None).ok_or("expected normalized waiting playbook")?;
        assert_eq!(item_empty.risk_level, UnifiedApprovalRiskLevel::High);
        assert!(item_empty.summary.contains("is waiting for approval"));
        assert!(item_empty.can_current_user_approve);
        let refused = normalize_run(run, &ctx, Some(RUN_CHANGE_REFUSED_MESSAGE)).ok_or("listed")?;
        assert!(!refused.can_current_user_approve);
        assert_eq!(
            refused.cannot_approve_reason.as_deref(),
            Some(RUN_CHANGE_REFUSED_MESSAGE)
        );

        // Guards without permission & invalid IDs
        let no_perm_ctx = ApprovalContext::new(
            &project_id,
            &user_id,
            &InteractionProps::for_user(&user_id, Some(&project_id)),
            Utc::now(),
        );
        assert!(adapter.list_pending(&no_perm_ctx, 10).await?.is_empty());
        assert!(adapter.find(&no_perm_ctx, "not-uuid").await?.is_none());
        let req = UnifiedApprovalDecisionRequest {
            action: UnifiedApprovalDecisionAction::Approve,
            plan_fingerprint: None,
            reason: None,
            expected_approval_step: None,
            targets: None,
            tool_decisions: None,
            from: None,
        };
        assert!(adapter
            .decide(&no_perm_ctx, "not-uuid", &req, &item_empty)
            .await
            .is_err());
        assert!(adapter
            .decide(&no_perm_ctx, &Uuid::new_v4().to_string(), &req, &item_empty)
            .await
            .is_err());

        // Product switched off guard
        let off_adapter = adapter.with_server_products(ServerProducts::new(service, "none", false));
        assert!(off_adapter
            .decide(&ctx, &Uuid::new_v4().to_string(), &req, &item_empty)
            .await
            .is_err());
        Ok(())
    }
}
