//! Public Note approval adapter (`PublicNoteApprovalAdapter`, `#16118`): lists waiting public
//! notes across `IncidentPublicNote`, `IncidentEpisodePublicNote`, and
//! `ScheduledMaintenancePublicNote` and decides them through
//! [`ou_domain_incidents::postmortem::PublicNoteApprovalEngine`].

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
use ou_db_pg::{find_table, DatabaseRequestType, PgService};
use ou_domain_incidents::pg::PgIncidentsStore;
use ou_domain_incidents::postmortem::{PublicNoteApprovalEngine, PublicNoteApprovalState};
use ou_domain_incidents::state::NoteKind;
use ou_domain_incidents::state::{DomainError, SystemClock};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const WAITING_FOR_APPROVAL: &str = "WaitingForApproval";
const TEXT_DIGEST_LENGTH: usize = 22;
const INVALID_SOURCE_ID_MESSAGE: &str =
    r#"Public note approval sourceRecordId must have the format "<PublicNoteKind>:<noteId>"."#;

/// Which public note host a source record belongs to (`PublicNoteKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PublicNoteHostKind {
    Incident,
    IncidentEpisode,
    ScheduledMaintenance,
}

impl PublicNoteHostKind {
    const ALL: [Self; 3] = [
        Self::Incident,
        Self::IncidentEpisode,
        Self::ScheduledMaintenance,
    ];

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "Incident" => Some(Self::Incident),
            "IncidentEpisode" => Some(Self::IncidentEpisode),
            "ScheduledMaintenance" => Some(Self::ScheduledMaintenance),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    fn table_name(self) -> &'static str {
        match self {
            Self::Incident => "IncidentPublicNote",
            Self::IncidentEpisode => "IncidentEpisodePublicNote",
            Self::ScheduledMaintenance => "ScheduledMaintenancePublicNote",
        }
    }

    fn parent_id_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::IncidentEpisode => "incidentEpisodeId",
            Self::ScheduledMaintenance => "scheduledMaintenanceId",
        }
    }

    fn event_type(self) -> &'static str {
        match self {
            Self::Incident | Self::IncidentEpisode => "Incident",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    fn note_kind(self) -> NoteKind {
        match self {
            Self::Incident => NoteKind::IncidentPublicNote,
            Self::IncidentEpisode => NoteKind::IncidentEpisodePublicNote,
            Self::ScheduledMaintenance => NoteKind::ScheduledMaintenancePublicNote,
        }
    }

    fn product(self) -> ProductKey {
        match self {
            Self::Incident | Self::IncidentEpisode => ProductKey::Incidents,
            Self::ScheduledMaintenance => ProductKey::ScheduledMaintenance,
        }
    }

    fn kind_label(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::IncidentEpisode => "Incident Episode",
            Self::ScheduledMaintenance => "Scheduled Maintenance",
        }
    }

    fn subject_type(self) -> &'static str {
        match self {
            Self::Incident => subject_type::INCIDENT,
            Self::IncidentEpisode => subject_type::INCIDENT_EPISODE,
            Self::ScheduledMaintenance => subject_type::SCHEDULED_MAINTENANCE,
        }
    }

    fn deep_link_path(self, project_id: &str, parent_id: Option<&str>) -> Option<String> {
        let parent_id = parent_id?;
        Some(match self {
            Self::Incident => format!("/dashboard/{project_id}/incidents/{parent_id}/public-notes"),
            Self::IncidentEpisode => {
                format!("/dashboard/{project_id}/incidents/episodes/{parent_id}/public-notes")
            }
            Self::ScheduledMaintenance => format!(
                "/dashboard/{project_id}/scheduled-maintenance-events/{parent_id}/public-notes"
            ),
        })
    }
}

/// Parses `"<PublicNoteKind>:<noteId>"` (`parsePublicNoteSourceRecordId`).
fn parse_public_note_source_record_id(
    source_record_id: &str,
) -> Option<(PublicNoteHostKind, Uuid)> {
    let (kind_raw, note_id_raw) = source_record_id.split_once(':')?;
    let kind = PublicNoteHostKind::parse(kind_raw)?;
    let note_id = Uuid::parse_str(note_id_raw.trim()).ok()?;
    Some((kind, note_id))
}

/// Base64url encoding without padding (RFC 4648 §5) for SHA-256 text digests.
fn base64url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((triple >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((triple >> 6) & 0x3f) as usize]));
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(triple & 0x3f) as usize]));
        }
    }
    out
}

/// Matches Node's `WorkspacePublicNoteApproval.getTextDigest`: first 22 base64url chars of SHA-256.
fn text_digest(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let encoded = base64url_no_pad(&digest);
    encoded.chars().take(TEXT_DIGEST_LENGTH).collect()
}

#[derive(Debug, Clone)]
struct ApprovalStepRule {
    id: String,
    name: String,
    user_ids: Vec<String>,
    team_ids: Vec<String>,
}

struct StepPosition<'a> {
    step: Option<&'a ApprovalStepRule>,
    number: usize,
    count: usize,
    is_final: bool,
}

#[derive(Debug, Clone, Default)]
struct ParsedRound {
    submitted_by_user_id: Option<String>,
    submitted_at: Option<String>,
    approvals: Vec<(String, String)>, // (step_id, user_id)
}

fn parse_round(value: Option<&Value>) -> ParsedRound {
    let Some(obj) = value.and_then(Value::as_object) else {
        return ParsedRound::default();
    };
    let submitted_by_user_id = obj
        .get("submittedByUserId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let submitted_at = obj
        .get("submittedAt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let approvals = obj
        .get("approvals")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|entry| {
                    let step_id = entry
                        .get("stepId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let user_id = entry
                        .get("userId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?
                        .to_string();
                    Some((step_id, user_id))
                })
                .collect()
        })
        .unwrap_or_default();
    ParsedRound {
        submitted_by_user_id,
        submitted_at,
        approvals,
    }
}

fn compute_position<'a>(round: &ParsedRound, steps: &'a [ApprovalStepRule]) -> StepPosition<'a> {
    let count = steps.len();
    if count == 0 {
        return StepPosition {
            step: None,
            number: 0,
            count: 0,
            is_final: true,
        };
    }
    let last_approved_index = round
        .approvals
        .iter()
        .filter_map(|(step_id, _)| {
            steps
                .iter()
                .position(|s| s.id.eq_ignore_ascii_case(step_id))
        })
        .max();
    let index = match last_approved_index {
        Some(last) => (last + 1).min(count - 1),
        None => 0,
    };
    StepPosition {
        step: steps.get(index),
        number: index + 1,
        count,
        is_final: index + 1 >= count,
    }
}

fn step_label(position: &StepPosition<'_>) -> String {
    let name = position.step.map_or("", |s| s.name.trim());
    match (position.count <= 1, name.is_empty()) {
        (true, true) => "the approval step".to_string(),
        (true, false) => format!("the approval step \"{name}\""),
        (false, true) => format!("step {}", position.number),
        (false, false) => format!("step {} (\"{name}\")", position.number),
    }
}

fn decision_refusal_for_approve(
    position: &StepPosition<'_>,
    round: &ParsedRound,
    created_by: Option<&str>,
    user_id: &str,
    user_team_ids: &[String],
) -> Option<String> {
    let Some(step) = position.step else {
        return Some(
            "No approval step is set up for this project. Add one in Settings so public notes can be approved."
                .to_string(),
        );
    };
    let is_approver = step
        .user_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(user_id))
        || step.team_ids.iter().any(|team_id| {
            user_team_ids
                .iter()
                .any(|mine| mine.eq_ignore_ascii_case(team_id))
        });
    if !is_approver {
        return Some(format!(
            "You are not an approver of {}, which this public note is waiting for.",
            step_label(position)
        ));
    }
    let sender = round.submitted_by_user_id.as_deref().or(created_by);
    if sender.is_some_and(|s| s.eq_ignore_ascii_case(user_id)) {
        return Some(
            "You sent this public note for approval, so another approver has to review it."
                .to_string(),
        );
    }
    if round
        .approvals
        .iter()
        .any(|(_, by)| by.eq_ignore_ascii_case(user_id))
    {
        return Some(
            "You already approved an earlier step of this note, so another approver has to approve this step."
                .to_string(),
        );
    }
    None
}

fn compute_note_fingerprint(
    kind: PublicNoteHostKind,
    note_id: &str,
    round: &ParsedRound,
    position: &StepPosition<'_>,
    note_text: &str,
) -> String {
    compute_approval_fingerprint(&json!({
        "engine": UnifiedApprovalEngine::PublicNote.as_str(),
        "kind": kind.as_str(),
        "noteId": note_id.to_ascii_lowercase(),
        "submittedAt": round.submitted_at.as_deref().unwrap_or(""),
        "stepId": position.step.map_or("", |s| s.id.as_str()),
        "isFinal": position.is_final,
        "textDigest": text_digest(note_text),
    }))
}

fn normalize_note(
    kind: PublicNoteHostKind,
    row: &Map<String, Value>,
    steps: &[ApprovalStepRule],
    user_team_ids: &[String],
    context: &ApprovalContext,
) -> Option<UnifiedApprovalItem> {
    if row_text(row, "approvalStatus").as_deref() != Some(WAITING_FOR_APPROVAL) {
        return None;
    }
    let note_id = row_text(row, "_id")?;
    let project_id = row_text(row, "projectId").unwrap_or_else(|| context.project_id.clone());
    let is_published = row
        .get("isPublished")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_edit = is_published;
    let note_text = if is_edit {
        row_text(row, "pendingNote").unwrap_or_default()
    } else {
        row_text(row, "note").unwrap_or_default()
    };
    let round = parse_round(row.get("approval"));
    let position = compute_position(&round, steps);
    let approver_user_ids: Vec<String> = round
        .approvals
        .iter()
        .map(|(_, user_id)| user_id.clone())
        .collect();
    let required_approvals = position.count.max(1);
    let received_approvals = approver_user_ids.len();
    let status = if received_approvals > 0 && required_approvals > received_approvals {
        UnifiedApprovalStatus::AwaitingSecondApproval
    } else {
        UnifiedApprovalStatus::Pending
    };

    let fingerprint = compute_note_fingerprint(kind, &note_id, &round, &position, &note_text);
    let created_by = row_text(row, "createdByUserId");
    let refusal = decision_refusal_for_approve(
        &position,
        &round,
        created_by.as_deref(),
        &context.user_id,
        user_team_ids,
    );

    let parent_id = row_text(row, kind.parent_id_column());
    let step_suffix = if position.count > 1 {
        let name_part = position
            .step
            .map(|s| s.name.trim())
            .filter(|n| !n.is_empty())
            .map(|n| format!(": {n}"))
            .unwrap_or_default();
        format!(
            " (Step {} of {}{name_part})",
            position.number, position.count
        )
    } else {
        String::new()
    };
    let title = format!(
        "{}{} public note{step_suffix}",
        if is_edit { "Edit to " } else { "" },
        kind.kind_label(),
    );
    let summary = {
        let truncated = truncate_text(&note_text, PREVIEW_MAX_LENGTH);
        if truncated.is_empty() {
            "Public note waiting for approval before publishing to Status Page.".to_string()
        } else {
            truncated
        }
    };
    let created_at = round
        .submitted_at
        .as_deref()
        .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .or_else(|| row_time(row, "createdAt"))
        .unwrap_or(context.now);
    let source_record_id = format!("{}:{note_id}", kind.as_str());

    let mut metadata = Map::new();
    metadata.insert("publicNoteKind".to_string(), json!(kind.as_str()));
    metadata.insert("noteId".to_string(), json!(note_id));
    metadata.insert("isEdit".to_string(), json!(is_edit));
    metadata.insert("isFinalStep".to_string(), json!(position.is_final));
    metadata.insert("stepNumber".to_string(), json!(position.number));
    metadata.insert("stepCount".to_string(), json!(position.count));
    if let Some(step) = position.step {
        if !step.id.is_empty() {
            metadata.insert("stepId".to_string(), json!(step.id));
        }
        if !step.name.trim().is_empty() {
            metadata.insert("stepName".to_string(), json!(step.name.trim()));
        }
    }

    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::PublicNote,
        &source_record_id,
        &project_id,
        title,
        created_at,
    );
    item.summary = summary;
    item.risk_level = if position.is_final {
        UnifiedApprovalRiskLevel::High
    } else {
        UnifiedApprovalRiskLevel::Medium
    };
    item.status = status;
    item.required_approvals = u32::try_from(required_approvals).unwrap_or(u32::MAX);
    item.received_approvals = u32::try_from(received_approvals).unwrap_or(u32::MAX);
    item.approver_user_ids = approver_user_ids;
    item.requested_by_user_id = round.submitted_by_user_id.or(created_by);
    item.plan_fingerprint = Some(fingerprint);
    item.subject_type = Some(kind.subject_type().to_string());
    item.subject_id = parent_id.clone();
    item.action_preview = Some(truncate_text(&note_text, PREVIEW_MAX_LENGTH));
    item.deep_link_path = kind.deep_link_path(&project_id, parent_id.as_deref());
    item.can_current_user_approve = refusal.is_none();
    item.cannot_approve_reason = refusal;
    item.enforce_separation_of_duties = true;
    item.separation_of_duties_applies_to_dismiss = true;
    item.requires_plan_fingerprint = false;
    item.requires_dismiss_reason = true;
    item.metadata = Some(metadata);
    Some(item)
}

fn map_domain_error(err: DomainError) -> ApprovalError {
    match err {
        DomainError::BadData(msg) => ApprovalError::bad_data(msg),
        DomainError::NotFound(msg) => ApprovalError::not_found(msg),
        DomainError::Forbidden(msg) | DomainError::NotAuthorized(msg) => {
            ApprovalError::not_authorized(msg)
        }
        DomainError::Internal(why) => ApprovalError::from(AiError::Internal(why)),
        said => ApprovalError::from(AiError::Failed(said.to_string())),
    }
}

/// Public notes waiting for approval across incidents, incident episodes, and scheduled
/// maintenance events, decided through [`PublicNoteApprovalEngine`].
pub struct PublicNoteApprovals {
    pool: PgPool,
    service: Arc<PgService>,
    engine: Arc<PublicNoteApprovalEngine>,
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
    /// Creates a new Public Note approval adapter backed by PostgreSQL.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        let store = Arc::new(PgIncidentsStore::new(pool.clone()));
        let engine = Arc::new(PublicNoteApprovalEngine::new(store, Arc::new(SystemClock)));
        Self {
            pool,
            service,
            engine,
            products: None,
        }
    }

    /// Refuses decisions while the note's product is switched off on this server.
    #[must_use]
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.products = Some(products);
        self
    }

    fn can_read_host(context: &ApprovalContext, kind: PublicNoteHostKind) -> bool {
        context.holds_table_permission(kind.table_name(), DatabaseRequestType::Read)
    }

    async fn user_team_ids(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<String>, ApprovalError> {
        let (Ok(project_uuid), Ok(user_uuid)) =
            (Uuid::parse_str(project_id), Uuid::parse_str(user_id))
        else {
            return Ok(Vec::new());
        };
        sqlx::query_scalar::<_, String>(
            r#"SELECT DISTINCT "teamId"::text
               FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "userId" = $2
                 AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .bind(user_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| {
            ApprovalError::from(AiError::Internal(format!("TeamMember query failed: {e}")))
        })
    }

    async fn load_steps(
        &self,
        project_id: &str,
        event_type: &str,
    ) -> Result<Vec<ApprovalStepRule>, ApprovalError> {
        let Ok(project_uuid) = Uuid::parse_str(project_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT s."_id"::text AS "id",
                      COALESCE(s."name", '') AS "name",
                      COALESCE((SELECT array_agg(u."userId"::text ORDER BY u."userId")
                                FROM "PublicNoteApprovalStepUser" u
                                WHERE u."publicNoteApprovalStepId" = s."_id"), ARRAY[]::text[]) AS "user_ids",
                      COALESCE((SELECT array_agg(t."teamId"::text ORDER BY t."teamId")
                                FROM "PublicNoteApprovalStepTeam" t
                                WHERE t."publicNoteApprovalStepId" = s."_id"), ARRAY[]::text[]) AS "team_ids"
               FROM "PublicNoteApprovalStep" s
               WHERE s."projectId" = $1
                 AND s."eventType" = $2
                 AND s."deletedAt" IS NULL
               ORDER BY s."order" NULLS LAST, s."createdAt", s."_id""#,
        )
        .bind(project_uuid)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| {
            ApprovalError::from(AiError::Internal(format!(
                "PublicNoteApprovalStep query failed: {e}"
            )))
        })?;
        let mut steps = Vec::with_capacity(rows.len());
        for row in rows {
            steps.push(ApprovalStepRule {
                id: row.try_get("id").unwrap_or_default(),
                name: row.try_get("name").unwrap_or_default(),
                user_ids: row.try_get("user_ids").unwrap_or_default(),
                team_ids: row.try_get("team_ids").unwrap_or_default(),
            });
        }
        Ok(steps)
    }

    async fn read_note_rows(
        &self,
        kind: PublicNoteHostKind,
        context: &ApprovalContext,
        query: Map<String, Value>,
        limit: u32,
    ) -> Result<Vec<Map<String, Value>>, ApprovalError> {
        let table = find_table(kind.table_name()).ok_or_else(|| {
            AiError::Internal(format!("{} is not a known table", kind.table_name()))
        })?;
        let select_cols = [
            "_id",
            "projectId",
            "note",
            "pendingNote",
            "isPublished",
            "approvalStatus",
            "approval",
            "createdByUserId",
            "createdAt",
            kind.parent_id_column(),
        ];
        let select: Map<String, Value> = select_cols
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
        let readable_hosts: Vec<PublicNoteHostKind> = PublicNoteHostKind::ALL
            .into_iter()
            .filter(|kind| Self::can_read_host(context, *kind))
            .collect();
        if readable_hosts.is_empty() {
            return Ok(Vec::new());
        }
        let user_team_ids = self
            .user_team_ids(&context.project_id, &context.user_id)
            .await?;
        let mut steps_by_event: HashMap<&'static str, Vec<ApprovalStepRule>> = HashMap::new();
        let mut items = Vec::new();
        let row_limit = u32::try_from(limit).unwrap_or(u32::MAX);

        for kind in readable_hosts {
            let event_type = kind.event_type();
            if !steps_by_event.contains_key(event_type) {
                let steps = self.load_steps(&context.project_id, event_type).await?;
                steps_by_event.insert(event_type, steps);
            }
            let steps = steps_by_event
                .get(event_type)
                .map_or(&[][..], Vec::as_slice);
            let mut query = Map::new();
            query.insert("projectId".to_string(), json!(context.project_id));
            query.insert("approvalStatus".to_string(), json!(WAITING_FOR_APPROVAL));
            let rows = self.read_note_rows(kind, context, query, row_limit).await?;
            for row in &rows {
                if let Some(item) = normalize_note(kind, row, steps, &user_team_ids, context) {
                    items.push(item);
                }
            }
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
        if !Self::can_read_host(context, kind) {
            return Ok(None);
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(note_id.to_string()));
        query.insert("projectId".to_string(), json!(context.project_id));
        let Some(row) = self
            .read_note_rows(kind, context, query, 1)
            .await?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let steps = self
            .load_steps(&context.project_id, kind.event_type())
            .await?;
        let user_team_ids = self
            .user_team_ids(&context.project_id, &context.user_id)
            .await?;
        Ok(normalize_note(kind, &row, &steps, &user_team_ids, context))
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
            if let Some(off) = products.first_off(&[kind.product()]).await {
                return Err(ApprovalError::not_authorized(product_off_message(off)));
            }
        }
        let is_approve = request.action == UnifiedApprovalDecisionAction::Approve;
        let text = clean_reason(request.reason.as_deref()).unwrap_or_default();
        let user_team_ids = self
            .user_team_ids(&context.project_id, &context.user_id)
            .await?;
        let outcome = self
            .engine
            .decide(
                kind.note_kind(),
                &note_id.to_string(),
                is_approve,
                &text,
                &context.props,
                &user_team_ids,
            )
            .await
            .map_err(map_domain_error)?;

        let is_still_waiting = is_approve
            && matches!(
                outcome.state,
                PublicNoteApprovalState::WaitingForApproval
                    | PublicNoteApprovalState::EditWaitingForApproval
            );
        let prior_received = current.received_approvals;
        let expected_required = current.required_approvals.max(1);
        let required_approvals = if is_still_waiting {
            expected_required.max(prior_received + 2)
        } else {
            expected_required
        };
        let received_approvals = if is_approve {
            if is_still_waiting {
                prior_received + 1
            } else {
                (prior_received + 1).max(required_approvals)
            }
        } else {
            prior_received
        };
        let status = if !is_approve {
            UnifiedApprovalStatus::Dismissed
        } else if is_still_waiting {
            UnifiedApprovalStatus::AwaitingSecondApproval
        } else {
            UnifiedApprovalStatus::Approved
        };
        let message = if !is_approve {
            "Public note rejected."
        } else if is_still_waiting {
            "Public note step approved. Waiting for the next approval step."
        } else {
            "Public note approved and published."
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
        result.engine_result = serde_json::to_value(&outcome).ok();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ou_db_pg::{InteractionProps, PgServiceConfig, SqlxPgExecutor};
    use sqlx::postgres::PgPoolOptions;
    use std::time::Duration;

    fn lazy_pool() -> Result<PgPool, sqlx::Error> {
        PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")
    }

    #[test]
    fn text_digest_matches_node_sha256_base64url_22_chars() {
        // Node: crypto.createHash("sha256").update("", "utf8").digest("base64url").slice(0, 22)
        assert_eq!(text_digest(""), "47DEQpj8HBSa-_TImW-5JC");
        assert_eq!(text_digest("Outage mitigated").len(), TEXT_DIGEST_LENGTH);
    }

    #[test]
    fn source_record_id_parses_all_three_public_note_kinds() {
        let id = Uuid::new_v4();
        assert_eq!(
            parse_public_note_source_record_id(&format!("Incident:{id}")),
            Some((PublicNoteHostKind::Incident, id))
        );
        assert_eq!(
            parse_public_note_source_record_id(&format!("IncidentEpisode:{id}")),
            Some((PublicNoteHostKind::IncidentEpisode, id))
        );
        assert_eq!(
            parse_public_note_source_record_id(&format!("ScheduledMaintenance:{id}")),
            Some((PublicNoteHostKind::ScheduledMaintenance, id))
        );
        assert_eq!(
            parse_public_note_source_record_id(&format!("Alert:{id}")),
            None
        );
        assert_eq!(
            parse_public_note_source_record_id("Incident:not-uuid"),
            None
        );
    }

    #[test]
    fn public_note_helpers_cover_rounds_positions_labels_refusals_normalization_and_errors() {
        let project_id = Uuid::new_v4().to_string();
        let parent_id = Uuid::new_v4().to_string();
        let note_id = Uuid::new_v4().to_string();
        let sender = Uuid::new_v4().to_string();
        let approver1 = Uuid::new_v4().to_string();
        let approver2 = Uuid::new_v4().to_string();
        let team_id = Uuid::new_v4().to_string();

        for kind in PublicNoteHostKind::ALL {
            assert!(kind.deep_link_path(&project_id, Some(&parent_id)).is_some());
            assert!(kind.deep_link_path(&project_id, None).is_none());
            let _ = (
                kind.table_name(),
                kind.event_type(),
                kind.note_kind(),
                kind.product(),
                kind.kind_label(),
                kind.subject_type(),
            );
        }

        // Empty round & 0 steps
        assert_eq!(parse_round(None).approvals.len(), 0);
        let empty_pos = compute_position(&ParsedRound::default(), &[]);
        assert_eq!(empty_pos.count, 0);
        assert!(empty_pos.is_final);
        assert_eq!(step_label(&empty_pos), "the approval step");
        assert!(decision_refusal_for_approve(
            &empty_pos,
            &ParsedRound::default(),
            None,
            &approver1,
            &[]
        )
        .is_some());

        // Single named step
        let one_step = vec![ApprovalStepRule {
            id: "s1".into(),
            name: "Comms".into(),
            user_ids: vec![approver1.clone()],
            team_ids: Vec::new(),
        }];
        let p1 = compute_position(&ParsedRound::default(), &one_step);
        assert_eq!(step_label(&p1), "the approval step \"Comms\"");

        // Multi-step: unnamed step 1 -> named step 2 with team approver
        let two_steps = vec![
            ApprovalStepRule {
                id: "s1".into(),
                name: String::new(),
                user_ids: vec![approver1.clone()],
                team_ids: Vec::new(),
            },
            ApprovalStepRule {
                id: "s2".into(),
                name: "Legal".into(),
                user_ids: Vec::new(),
                team_ids: vec![team_id.clone()],
            },
        ];
        let p2_first = compute_position(&ParsedRound::default(), &two_steps);
        assert_eq!(step_label(&p2_first), "step 1");
        let round_val = json!({
            "submittedByUserId": sender,
            "submittedAt": "2026-01-01T00:00:00Z",
            "approvals": [{ "stepId": "s1", "userId": approver1 }]
        });
        let parsed = parse_round(Some(&round_val));
        let p2_second = compute_position(&parsed, &two_steps);
        assert_eq!(p2_second.number, 2);
        assert!(p2_second.is_final);
        assert_eq!(step_label(&p2_second), "step 2 (\"Legal\")");

        // Refusal reasons: not approver, sender SoD, earlier step approver, team approver OK
        assert!(decision_refusal_for_approve(&p2_second, &parsed, None, &approver2, &[]).is_some());
        assert!(decision_refusal_for_approve(
            &p2_second,
            &parsed,
            None,
            &sender,
            std::slice::from_ref(&team_id)
        )
        .is_some());
        assert!(decision_refusal_for_approve(
            &p2_second,
            &parsed,
            None,
            &approver1,
            std::slice::from_ref(&team_id)
        )
        .is_some());
        assert_eq!(
            decision_refusal_for_approve(
                &p2_second,
                &parsed,
                None,
                &approver2,
                std::slice::from_ref(&team_id)
            ),
            None
        );

        // normalize_note: non-waiting -> None, published edit with empty pendingNote + 2 steps
        let ctx = ApprovalContext::new(
            &project_id,
            &approver2,
            &InteractionProps::root(),
            Utc::now(),
        );
        let non_waiting = json!({ "_id": note_id, "approvalStatus": "Approved" });
        assert!(normalize_note(
            PublicNoteHostKind::Incident,
            non_waiting.as_object().unwrap_or(&Map::new()),
            &two_steps,
            &[],
            &ctx,
        )
        .is_none());

        let waiting_edit = json!({
            "_id": note_id,
            "projectId": project_id,
            "incidentEpisodeId": parent_id,
            "isPublished": true,
            "pendingNote": "",
            "approvalStatus": WAITING_FOR_APPROVAL,
            "approval": round_val,
            "createdByUserId": sender
        });
        let item = normalize_note(
            PublicNoteHostKind::IncidentEpisode,
            waiting_edit.as_object().unwrap_or(&Map::new()),
            &two_steps,
            &[team_id],
            &ctx,
        );
        assert!(item.is_some());
        if let Some(it) = item {
            assert_eq!(it.status, UnifiedApprovalStatus::AwaitingSecondApproval);
            assert!(it.title.contains("Edit to Incident Episode public note"));
            assert!(it.title.contains("Step 2 of 2: Legal"));
            assert!(it.can_current_user_approve);
        }

        // map_domain_error all variants
        let _ = map_domain_error(DomainError::BadData("b".into()));
        let _ = map_domain_error(DomainError::NotFound("n".into()));
        let _ = map_domain_error(DomainError::Forbidden("f".into()));
        let _ = map_domain_error(DomainError::NotAuthorized("a".into()));
        let _ = map_domain_error(DomainError::Internal("i".into()));
    }

    #[tokio::test]
    async fn public_note_approvals_handles_debug_unreadable_invalid_id_and_product_off(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = lazy_pool()?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let off_products = ServerProducts::new(Arc::clone(&service), "none", false);
        let adapter = PublicNoteApprovals::new(pool, service).with_server_products(off_products);
        assert!(format!("{adapter:?}").contains("PublicNoteApprovals"));
        assert_eq!(adapter.engine(), UnifiedApprovalEngine::PublicNote);

        let project_id = Uuid::new_v4().to_string();
        let user_id = Uuid::new_v4().to_string();
        let no_perm_ctx = ApprovalContext::new(
            &project_id,
            &user_id,
            &InteractionProps::for_user(&user_id, Some(&project_id)),
            Utc::now(),
        );
        assert!(adapter.list_pending(&no_perm_ctx, 10).await?.is_empty());
        assert!(adapter.find(&no_perm_ctx, "bad-id").await?.is_none());
        assert!(adapter
            .find(&no_perm_ctx, &format!("Incident:{}", Uuid::new_v4()))
            .await?
            .is_none());

        let dummy_item = UnifiedApprovalItem::new(
            UnifiedApprovalEngine::PublicNote,
            "bad-id",
            &project_id,
            "Title".into(),
            Utc::now(),
        );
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
            .decide(&no_perm_ctx, "bad-id", &req, &dummy_item)
            .await
            .is_err());
        assert!(adapter
            .decide(
                &no_perm_ctx,
                &format!("Incident:{}", Uuid::new_v4()),
                &req,
                &dummy_item
            )
            .await
            .is_err());
        Ok(())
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
