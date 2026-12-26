//! Public notes in the approval inbox (`PublicNoteApprovalAdapter`, `#16118`): the ones that wait
//! for approval on incidents, incident episodes and scheduled maintenance events. What a note
//! waits for, who may decide and what a decision does are the engine's its page uses
//! ([`PublicNoteAsks`]).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::unified_approval::{
    clean_reason, compute_approval_fingerprint, row_text, row_time, subject_type, truncate_text,
    ApprovalContext, ApprovalError, ApprovalSource, UnifiedApprovalDecisionAction,
    UnifiedApprovalDecisionRequest, UnifiedApprovalDecisionResult, UnifiedApprovalEngine,
    UnifiedApprovalItem, UnifiedApprovalRiskLevel, UnifiedApprovalStatus, PREVIEW_MAX_LENGTH,
};
use ou_ai::AiError;
use ou_db_pg::server_products::{product_off_message, ProductKey, ServerProducts};
use ou_db_pg::{find_table, DatabaseRequestType, PgRow, PgService};
use ou_domain_incidents::public_note_approvals::{Approvers, NoteDecision, PublicNoteAsks};
use ou_domain_incidents::state::DomainError;
use ou_notifications::public_note_approval::{public_note_text_digest, PublicNoteKind};
use serde_json::{json, Map, Value};
use uuid::Uuid;

const WAITING_FOR_APPROVAL: &str = "WaitingForApproval";
const INVALID_SOURCE_ID_MESSAGE: &str =
    r#"Public note approval sourceRecordId must have the format "<PublicNoteKind>:<noteId>"."#;
const KINDS: [PublicNoteKind; 3] = [
    PublicNoteKind::Incident,
    PublicNoteKind::IncidentEpisode,
    PublicNoteKind::ScheduledMaintenance,
];

fn product_of(kind: PublicNoteKind) -> ProductKey {
    match kind {
        PublicNoteKind::Incident | PublicNoteKind::IncidentEpisode => ProductKey::Incidents,
        PublicNoteKind::ScheduledMaintenance => ProductKey::ScheduledMaintenance,
    }
}

fn label_of(kind: PublicNoteKind) -> &'static str {
    match kind {
        PublicNoteKind::Incident => "Incident",
        PublicNoteKind::IncidentEpisode => "Incident Episode",
        PublicNoteKind::ScheduledMaintenance => "Scheduled Maintenance",
    }
}

fn subject_type_of(kind: PublicNoteKind) -> &'static str {
    match kind {
        PublicNoteKind::Incident => subject_type::INCIDENT,
        PublicNoteKind::IncidentEpisode => subject_type::INCIDENT_EPISODE,
        PublicNoteKind::ScheduledMaintenance => subject_type::SCHEDULED_MAINTENANCE,
    }
}

/// The page of the notes on the record `record_id`.
fn page_of(kind: PublicNoteKind, project_id: &str, record_id: &str) -> String {
    let records = match kind {
        PublicNoteKind::Incident => "incidents",
        PublicNoteKind::IncidentEpisode => "incidents/episodes",
        PublicNoteKind::ScheduledMaintenance => "scheduled-maintenance-events",
    };
    format!("/dashboard/{project_id}/{records}/{record_id}/public-notes")
}

/// Parses `"<PublicNoteKind>:<noteId>"` (`parsePublicNoteSourceRecordId`).
fn parse_public_note_source_record_id(source_record_id: &str) -> Option<(PublicNoteKind, Uuid)> {
    let (kind, note_id) = source_record_id.split_once(':')?;
    Some((
        PublicNoteKind::parse(kind.trim())?,
        Uuid::parse_str(note_id.trim()).ok()?,
    ))
}

/// The note `row` as the inbox lists it for the person who asks; none for a note that does not
/// wait.
fn normalize_note(
    kind: PublicNoteKind,
    row: &PgRow,
    approvers: &Approvers,
    context: &ApprovalContext,
) -> Option<UnifiedApprovalItem> {
    let standing = approvers.standing(row, Uuid::parse_str(&context.user_id).ok())?;
    let note_id = row_text(row, "_id")?;
    let project_id = row_text(row, "projectId").unwrap_or_else(|| context.project_id.clone());
    let text_column = if standing.is_edit {
        "pendingNote"
    } else {
        "note"
    };
    let note_text = row
        .get(text_column)
        .and_then(Value::as_str)
        .unwrap_or_default();
    let required_approvals = standing.step_count.max(1);
    let received_approvals = standing.approved_by_user_ids.len();
    let step_id = standing.step_id.as_deref().unwrap_or_default();
    let step_name = standing
        .step_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());

    let step_suffix = match (standing.step_count > 1, step_name) {
        (true, Some(name)) => format!(
            " (Step {} of {}: {name})",
            standing.step_number, standing.step_count
        ),
        (true, None) => format!(
            " (Step {} of {})",
            standing.step_number, standing.step_count
        ),
        (false, _) => String::new(),
    };
    let title = format!(
        "{}{} public note{step_suffix}",
        if standing.is_edit { "Edit to " } else { "" },
        label_of(kind),
    );
    let sent_at = chrono::DateTime::parse_from_rfc3339(&standing.submitted_at)
        .ok()
        .map(|at| at.with_timezone(&chrono::Utc))
        .or_else(|| row_time(row, "createdAt"))
        .unwrap_or(context.now);

    let mut metadata = Map::new();
    metadata.insert("publicNoteKind".to_string(), json!(kind.as_str()));
    metadata.insert("noteId".to_string(), json!(note_id));
    metadata.insert("isEdit".to_string(), json!(standing.is_edit));
    metadata.insert("isFinalStep".to_string(), json!(standing.is_final));
    metadata.insert("stepNumber".to_string(), json!(standing.step_number));
    metadata.insert("stepCount".to_string(), json!(standing.step_count));
    if !step_id.is_empty() {
        metadata.insert("stepId".to_string(), json!(step_id));
    }
    if let Some(name) = step_name {
        metadata.insert("stepName".to_string(), json!(name));
    }

    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::PublicNote,
        &format!("{}:{note_id}", kind.as_str()),
        &project_id,
        title,
        sent_at,
    );
    let preview = truncate_text(note_text, PREVIEW_MAX_LENGTH);
    item.summary = if preview.is_empty() {
        "Public note waiting for approval before publishing to Status Page.".to_string()
    } else {
        preview.clone()
    };
    item.risk_level = if standing.is_final {
        UnifiedApprovalRiskLevel::High
    } else {
        UnifiedApprovalRiskLevel::Medium
    };
    item.status = if received_approvals > 0 && required_approvals > received_approvals {
        UnifiedApprovalStatus::AwaitingSecondApproval
    } else {
        UnifiedApprovalStatus::Pending
    };
    item.required_approvals = u32::try_from(required_approvals).unwrap_or(u32::MAX);
    item.received_approvals = u32::try_from(received_approvals).unwrap_or(u32::MAX);
    item.approver_user_ids = standing
        .approved_by_user_ids
        .iter()
        .map(Uuid::to_string)
        .collect();
    item.requested_by_user_id = standing
        .submitted_by_user_id
        .map(|user_id| user_id.to_string());
    item.plan_fingerprint = Some(compute_approval_fingerprint(&json!({
        "engine": UnifiedApprovalEngine::PublicNote.as_str(),
        "kind": kind.as_str(),
        "noteId": note_id.to_ascii_lowercase(),
        "submittedAt": standing.submitted_at,
        "stepId": step_id,
        "isFinal": standing.is_final,
        "textDigest": public_note_text_digest(note_text),
    })));
    let record_id = row_text(row, kind.record_kind().key());
    item.subject_type = Some(subject_type_of(kind).to_string());
    item.deep_link_path = record_id
        .as_deref()
        .map(|record_id| page_of(kind, &project_id, record_id));
    item.subject_id = record_id;
    item.action_preview = Some(preview);
    item.can_current_user_approve = standing.refusal.is_none();
    item.cannot_approve_reason = standing.refusal;
    item.enforce_separation_of_duties = true;
    item.separation_of_duties_applies_to_dismiss = true;
    item.requires_plan_fingerprint = false;
    item.requires_dismiss_reason = true;
    item.metadata = Some(metadata);
    Some(item)
}

fn map_domain_error(error: DomainError) -> ApprovalError {
    match error {
        DomainError::BadData(message) => ApprovalError::bad_data(message),
        DomainError::NotFound(message) => ApprovalError::not_found(message),
        DomainError::Forbidden(message) | DomainError::NotAuthorized(message) => {
            ApprovalError::not_authorized(message)
        }
        DomainError::Internal(why) => ApprovalError::from(AiError::Internal(why)),
        said => ApprovalError::from(AiError::Failed(said.to_string())),
    }
}

/// The public notes that wait for approval on incidents, incident episodes and scheduled
/// maintenance events, decided as their pages decide them.
pub struct PublicNoteApprovals {
    service: Arc<PgService>,
    asks: PublicNoteAsks,
    products: Option<ServerProducts>,
}

impl std::fmt::Debug for PublicNoteApprovals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicNoteApprovals")
            .field("has_products", &self.products.is_some())
            .finish_non_exhaustive()
    }
}

impl PublicNoteApprovals {
    /// Reads notes with `service`, as whoever asks may read them, and decides them with `asks`.
    pub fn new(service: Arc<PgService>, asks: PublicNoteAsks) -> Self {
        Self {
            service,
            asks,
            products: None,
        }
    }

    /// Refuses decisions while the note's product is switched off on this server.
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    fn can_read(context: &ApprovalContext, kind: PublicNoteKind) -> bool {
        context.holds_table_permission(kind.note_table(), DatabaseRequestType::Read)
    }

    async fn approvers(
        &self,
        kind: PublicNoteKind,
        context: &ApprovalContext,
    ) -> Result<Approvers, ApprovalError> {
        let project_id = Uuid::parse_str(&context.project_id)
            .map_err(|_| ApprovalError::bad_data("The project ID is not valid."))?;
        self.asks
            .approvers(kind, project_id)
            .await
            .map_err(map_domain_error)
    }

    async fn read_notes(
        &self,
        kind: PublicNoteKind,
        context: &ApprovalContext,
        query: Map<String, Value>,
        limit: u32,
    ) -> Result<Vec<PgRow>, ApprovalError> {
        let table = find_table(kind.note_table()).ok_or_else(|| {
            AiError::Internal(format!("{} is not a known table", kind.note_table()))
        })?;
        let select: Map<String, Value> = [
            "_id",
            "projectId",
            "note",
            "pendingNote",
            "isPublished",
            "approvalStatus",
            "approval",
            "createdByUserId",
            "createdAt",
            kind.record_kind().key(),
        ]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
        let sort = Map::from_iter([("createdAt".to_string(), json!("DESC"))]);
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
}

#[async_trait]
impl ApprovalSource for PublicNoteApprovals {
    fn engine(&self) -> UnifiedApprovalEngine {
        UnifiedApprovalEngine::PublicNote
    }

    async fn list_pending(
        &self,
        context: &ApprovalContext,
        limit: usize,
    ) -> Result<Vec<UnifiedApprovalItem>, ApprovalError> {
        // Incidents and their episodes share their approval steps.
        let mut approvers_of: HashMap<&'static str, Approvers> = HashMap::new();
        let mut items = Vec::new();
        for kind in KINDS {
            if !Self::can_read(context, kind) {
                continue;
            }
            let query = Map::from_iter([
                ("projectId".to_string(), json!(context.project_id)),
                ("approvalStatus".to_string(), json!(WAITING_FOR_APPROVAL)),
            ]);
            let limit = u32::try_from(limit).unwrap_or(u32::MAX);
            let rows = self.read_notes(kind, context, query, limit).await?;
            if rows.is_empty() {
                continue;
            }
            let event_type = kind.approval_event_type();
            let approvers = match approvers_of.remove(event_type) {
                Some(approvers) => approvers,
                None => self.approvers(kind, context).await?,
            };
            items.extend(
                rows.iter()
                    .filter_map(|row| normalize_note(kind, row, &approvers, context)),
            );
            approvers_of.insert(event_type, approvers);
        }
        Ok(items)
    }

    async fn find(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
    ) -> Result<Option<UnifiedApprovalItem>, ApprovalError> {
        let Some((kind, note_id)) = parse_public_note_source_record_id(source_record_id) else {
            return Ok(None);
        };
        if !Self::can_read(context, kind) {
            return Ok(None);
        }
        let query = Map::from_iter([
            ("_id".to_string(), json!(note_id.to_string())),
            ("projectId".to_string(), json!(context.project_id)),
        ]);
        let rows = self.read_notes(kind, context, query, 1).await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let approvers = self.approvers(kind, context).await?;
        Ok(normalize_note(kind, row, &approvers, context))
    }

    async fn decide(
        &self,
        context: &ApprovalContext,
        source_record_id: &str,
        request: &UnifiedApprovalDecisionRequest,
        current: &UnifiedApprovalItem,
    ) -> Result<UnifiedApprovalDecisionResult, ApprovalError> {
        let (kind, note_id) = parse_public_note_source_record_id(source_record_id)
            .ok_or_else(|| ApprovalError::bad_data(INVALID_SOURCE_ID_MESSAGE))?;
        if let Some(products) = &self.products {
            if let Some(off) = products.first_off(&[product_of(kind)]).await {
                return Err(ApprovalError::not_authorized(product_off_message(off)));
            }
        }
        let is_approve = request.action == UnifiedApprovalDecisionAction::Approve;
        let said = clean_reason(request.reason.as_deref()).unwrap_or_default();
        let decision = if is_approve {
            NoteDecision::Approve { comment: &said }
        } else {
            NoteDecision::Reject { reason: &said }
        };
        let outcome = self
            .asks
            .decide(kind, note_id, decision, &context.props)
            .await
            .map_err(map_domain_error)?;

        let is_still_waiting = is_approve && outcome.state.is_waiting();
        let received_before = current.received_approvals;
        let required_before = current.required_approvals.max(1);
        let required_approvals = if is_still_waiting {
            required_before.max(received_before + 2)
        } else {
            required_before
        };
        let received_approvals = match (is_approve, is_still_waiting) {
            (false, _) => received_before,
            (true, true) => received_before + 1,
            (true, false) => (received_before + 1).max(required_approvals),
        };
        let (status, message) = match (is_approve, is_still_waiting) {
            (false, _) => (UnifiedApprovalStatus::Dismissed, "Public note rejected."),
            (true, true) => (
                UnifiedApprovalStatus::AwaitingSecondApproval,
                "Public note step approved. Waiting for the next approval step.",
            ),
            (true, false) => (
                UnifiedApprovalStatus::Approved,
                "Public note approved and published.",
            ),
        };
        let mut result = UnifiedApprovalDecisionResult::new(
            UnifiedApprovalEngine::PublicNote,
            source_record_id,
            request,
            context,
            status,
            message,
        );
        result.received_approvals = received_approvals;
        result.required_approvals = required_approvals;
        result.is_awaiting_more_approvals = is_still_waiting;
        result.engine_result = serde_json::to_value(outcome).ok();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_record_id_names_one_note_of_one_kind() {
        let id = Uuid::new_v4();
        for kind in KINDS {
            assert_eq!(
                parse_public_note_source_record_id(&format!("{}:{id}", kind.as_str())),
                Some((kind, id))
            );
        }
        for nothing in [
            format!("Alert:{id}"),
            "Incident:not-uuid".into(),
            id.to_string(),
        ] {
            assert_eq!(parse_public_note_source_record_id(&nothing), None);
        }
    }

    #[test]
    fn a_failure_in_words_for_the_person_keeps_them() {
        assert!(matches!(
            map_domain_error(DomainError::Internal("why".into())),
            ApprovalError::Ai(AiError::Internal(_))
        ));
        assert!(matches!(
            map_domain_error(DomainError::Failed("said".into())),
            ApprovalError::Ai(AiError::Failed(said)) if said == "said"
        ));
    }
}
