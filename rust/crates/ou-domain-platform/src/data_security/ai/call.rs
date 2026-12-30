//! The one way a Data Security feature asks OneUptime AI (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityAiCall.ts` at `9d77202ce4e`).
//!
//! Every model call of Data Security is made here, and only from a prompt [`super::input`] made
//! ([`Prompt`]), so what every call keeps and where it runs is decided once:
//!
//! - nothing of what it sent or got is kept in the AI Logs, which every Project Member and Viewer
//!   reads while Data Security's records are the Security roles' - nor a provider's error, which
//!   can quote the prompt - nor on its span in OneUptime's own telemetry. Its AI Logs row says
//!   which feature called which model, its tokens and its cost;
//! - its feature label is the feature's ([`Feature::label`]): a call cannot be filed under
//!   another feature;
//! - it runs on the provider the AI rule for the work picked, when the project may use it, else
//!   the project's own, else the server's global one;
//! - it reads the notes of the AI rules it is made for after the project's ([`ForRules`]), before
//!   its instructions as every feature of OneUptime AI does, and the timeline of the record it is
//!   about says which notes it read;
//! - the project's AI switch, credits and daily limits stop it as they stop every AI call.

use super::analysis::PURPLE_500;
use super::input::{is_valid_uuid, Prompt};
use super::plan::WorkRules;
use ou_ai::ai_context::AiContextActivity;
use ou_ai::governance::{
    AI_DATA_SECURITY_AUDIT_EVIDENCE_FEATURE, AI_DATA_SECURITY_DATA_TYPE_DESCRIBE_FEATURE,
    AI_DATA_SECURITY_DATA_TYPE_DRAFT_FEATURE, AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_FEATURE,
    AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_REQUEST_FEATURE,
    AI_DATA_SECURITY_FIELD_SUGGESTION_FEATURE, AI_DATA_SECURITY_FINDING_VERDICTS_FEATURE,
    AI_DATA_SECURITY_IMPACT_ASSESSMENT_FEATURE, AI_DATA_SECURITY_ISSUE_ANALYSIS_FEATURE,
    AI_DATA_SECURITY_ISSUE_EXPLANATION_FEATURE, AI_DATA_SECURITY_ISSUE_GROUP_NAME_FEATURE,
    AI_DATA_SECURITY_PULL_REQUEST_REVIEW_FEATURE, AI_DATA_SECURITY_RECORD_DRAFT_FEATURE,
    AI_DATA_SECURITY_RECORD_DRAFT_REQUEST_FEATURE, AI_DATA_SECURITY_RULE_DRAFT_FEATURE,
    AI_DATA_SECURITY_SCRUB_RULES_FEATURE, AI_DATA_SECURITY_STORE_OWNERS_FEATURE,
};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_db_pg::{DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use sqlx::PgPool;
use uuid::Uuid;

/// The kind of a timeline's line that says which notes OneUptime AI read
/// (`DataSecurityIssueFeedEventType.AiContext`, and the same of a store's and a case's).
const AI_CONTEXT_EVENT: &str = "AiContext";

/// A Data Security feature that calls a model itself (`DataSecurityAiFeature`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// Suggesting data types for unplaced fields of a store (`SuggestFieldTypes`).
    SuggestFieldTypes,
    /// Judging a store's undecided findings (`JudgeFindings`).
    JudgeFindings,
    /// OneUptime AI's analysis of an issue that opened (`AnalyzeIssue`).
    AnalyzeIssue,
    /// A person asked to explain/analyze an issue (`ExplainIssue`).
    ExplainIssue,
    /// Who owns a store that has no owners (`ProposeStoreOwners`).
    ProposeStoreOwners,
    /// A group of issues one mistake made, named (`NameIssueGroup`).
    NameIssueGroup,
    /// Scrub rules written for telemetry findings Scrub It cannot cover (`WriteScrubRules`).
    WriteScrubRules,
    /// OneUptime AI's read of a pull request's Sensitive data section (`ReviewPullRequests`).
    ReviewPullRequests,
    /// A store's record of processing drafted on its own (`DraftRecord`).
    DraftRecord,
    /// A store's record of processing drafted when a person asks (`DraftRecordOnRequest`).
    DraftRecordOnRequest,
    /// A store's data protection impact assessment drafted when a person asks (`DraftImpactAssessment`).
    DraftImpactAssessment,
    /// A framework's audit evidence drafted when a person asks (`DraftAuditEvidence`).
    DraftAuditEvidence,
    /// Discovering a project's own custom data types (`DraftDataTypes`).
    DraftDataTypes,
    /// Describing a custom data type from a sentence (`DescribeDataType`).
    DescribeDataType,
    /// An exposure's assessment written up on its own, as Data Security opens a case for a
    /// Critical exposure (`DraftExposureAssessment`).
    DraftExposureAssessment,
    /// The same write-up when a person asks for it (`DraftExposureAssessmentOnRequest`).
    DraftExposureAssessmentOnRequest,
    /// A residency, owner or label rule drafted from a sentence (`DraftRuleFromSentence`).
    DraftRuleFromSentence,
}

impl Feature {
    /// The AI Logs label its calls are filed under (`DATA_SECURITY_AI_CALL_LABELS`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::SuggestFieldTypes => AI_DATA_SECURITY_FIELD_SUGGESTION_FEATURE,
            Self::JudgeFindings => AI_DATA_SECURITY_FINDING_VERDICTS_FEATURE,
            Self::AnalyzeIssue => AI_DATA_SECURITY_ISSUE_ANALYSIS_FEATURE,
            Self::ExplainIssue => AI_DATA_SECURITY_ISSUE_EXPLANATION_FEATURE,
            Self::ProposeStoreOwners => AI_DATA_SECURITY_STORE_OWNERS_FEATURE,
            Self::NameIssueGroup => AI_DATA_SECURITY_ISSUE_GROUP_NAME_FEATURE,
            Self::WriteScrubRules => AI_DATA_SECURITY_SCRUB_RULES_FEATURE,
            Self::ReviewPullRequests => AI_DATA_SECURITY_PULL_REQUEST_REVIEW_FEATURE,
            Self::DraftRecord => AI_DATA_SECURITY_RECORD_DRAFT_FEATURE,
            Self::DraftRecordOnRequest => AI_DATA_SECURITY_RECORD_DRAFT_REQUEST_FEATURE,
            Self::DraftImpactAssessment => AI_DATA_SECURITY_IMPACT_ASSESSMENT_FEATURE,
            Self::DraftAuditEvidence => AI_DATA_SECURITY_AUDIT_EVIDENCE_FEATURE,
            Self::DraftDataTypes => AI_DATA_SECURITY_DATA_TYPE_DRAFT_FEATURE,
            Self::DescribeDataType => AI_DATA_SECURITY_DATA_TYPE_DESCRIBE_FEATURE,
            Self::DraftExposureAssessment => AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_FEATURE,
            Self::DraftExposureAssessmentOnRequest => {
                AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_REQUEST_FEATURE
            }
            Self::DraftRuleFromSentence => AI_DATA_SECURITY_RULE_DRAFT_FEATURE,
        }
    }

    /// Whether its call is short and bounded and runs on the provider's fast model
    /// (`DATA_SECURITY_FAST_MODEL_FEATURES`).
    pub const fn uses_fast_model(self) -> bool {
        match self {
            Self::SuggestFieldTypes | Self::ProposeStoreOwners | Self::NameIssueGroup => true,
            Self::JudgeFindings
            | Self::AnalyzeIssue
            | Self::ExplainIssue
            | Self::WriteScrubRules
            | Self::ReviewPullRequests
            | Self::DraftRecord
            | Self::DraftRecordOnRequest
            | Self::DraftImpactAssessment
            | Self::DraftAuditEvidence
            | Self::DraftDataTypes
            | Self::DescribeDataType
            | Self::DraftExposureAssessment
            | Self::DraftExposureAssessmentOnRequest
            | Self::DraftRuleFromSentence => false,
        }
    }
}

/// One call (`DataSecurityAiCallRequest`).
#[derive(Debug, Clone)]
pub struct CallRequest<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The person who asked, when a person did.
    pub user_id: Option<Uuid>,
    /// The feature that asks.
    pub feature: Feature,
    /// What it asks.
    pub prompt: &'a Prompt,
    /// The most the answer may be.
    pub max_tokens: u32,
    /// How it is sampled.
    pub temperature: Option<f64>,
    /// The call's own messages and bounds win over a provider's additional parameters: for work
    /// no person started.
    pub protect_request_parameters: bool,
    /// The AI rules it is made for: none when a person asks, and for work no rule is about.
    pub for_rules: Option<ForRules<'a>>,
}

/// The AI rules a call is made for, and the record whose timeline says which notes it read.
#[derive(Debug, Clone, Copy)]
pub struct ForRules<'a> {
    /// The rules, with the LLM provider they pick: an empty or unusable pick uses the project's.
    pub rules: &'a WorkRules,
    /// Whether it reads the project's notes also where no rule has any.
    pub always_reads_notes: bool,
    /// The records' service, which writes the timeline.
    pub service: &'a PgService,
    /// Where the project's notes are.
    pub pool: &'a PgPool,
    /// The timeline.
    pub feed: FeedTable,
    /// The record: an issue, a store or a security case.
    pub record_id: Uuid,
}

impl<'a> ForRules<'a> {
    /// Of a call about the record `record_id`, whose timeline is in `feed`.
    pub fn new(
        rules: &'a WorkRules,
        service: &'a PgService,
        pool: &'a PgPool,
        feed: FeedTable,
        record_id: Uuid,
    ) -> Self {
        Self {
            rules,
            always_reads_notes: false,
            service,
            pool,
            feed,
            record_id,
        }
    }

    /// The project's notes and then the rules', as an AI rule's run reads them. None where no
    /// rule has any, unless the call always reads the project's: such a call is as it would be
    /// without a rule.
    async fn notes(&self, project_id: Uuid) -> Option<AiContextActivity> {
        if !self.always_reads_notes && !self.rules.have_notes() {
            return None;
        }
        AiContextActivity::read(self.pool, project_id, &self.rules.rules).await
    }

    /// Says on the record's timeline which notes the call of `feature` read.
    async fn say_read(&self, project_id: Uuid, feature: Feature, notes: &AiContextActivity) {
        let line = FeedMarkdown::template(
            &["**", ":** ", ""],
            &[
                MarkdownArg::Text(feature.label()),
                MarkdownArg::Text(&notes.describe()),
            ],
        );
        create_feed_item(
            self.service,
            self.feed,
            FeedItem {
                record_id: self.record_id.to_string(),
                project_id: project_id.to_string(),
                event_type: AI_CONTEXT_EVENT.to_string(),
                feed_info_in_markdown: line.into_string(),
                display_color: Some(PURPLE_500.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }
}

/// The provider a rule picked, when it names one (`readLlmProviderId`).
pub fn picked_provider(picked: &str) -> Option<Uuid> {
    let picked = picked.trim();
    if !is_valid_uuid(picked) {
        return None;
    }
    Uuid::parse_str(picked).ok()
}

/// What bounds a call beyond what bounds every one: the run it is part of (`aiRunId`), its time
/// (`requestTimeoutInMs`) and its tries (`requestRetries`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunBounds {
    /// The run the call is part of: its AI Logs row then names it.
    pub ai_run_id: Option<Uuid>,
    /// The LLM provider picked for the run.
    pub llm_provider_id: Option<Uuid>,
    /// How long one request may take, where a person waits for it.
    pub request_timeout_in_ms: Option<u64>,
    /// How long one may take on a provider without a Response Timeout, where nobody does.
    pub default_timeout_in_ms: Option<u64>,
    /// How often a failed request is sent again.
    pub request_retries: Option<u32>,
}

/// `DataSecurityAiCall.ask`.
pub async fn ask(llm: &dyn ProjectLlm, call: CallRequest<'_>) -> Result<AiLogResponse, DbError> {
    ask_within(llm, call, RunBounds::default()).await
}

/// `DataSecurityAiCall.ask`, bounded as `bounds` say.
pub async fn ask_within(
    llm: &dyn ProjectLlm,
    call: CallRequest<'_>,
    bounds: RunBounds,
) -> Result<AiLogResponse, DbError> {
    let notes = match call.for_rules {
        Some(for_rules) => for_rules.notes(call.project_id).await,
        None => None,
    };
    let mut request = AiLogRequest::new(
        call.project_id,
        call.feature.label(),
        call.prompt.messages_after(notes.as_ref()),
    );
    request.user_id = call.user_id;
    request.ai_run_id = bounds.ai_run_id;
    request.request_timeout_in_ms = bounds.request_timeout_in_ms;
    request.default_timeout_in_ms = bounds.default_timeout_in_ms;
    request.request_retries = bounds.request_retries;
    let picked = call.for_rules.map(|by| by.rules.llm_provider_id.as_str());
    request.llm_provider_id = bounds
        .llm_provider_id
        .or_else(|| picked_provider(picked.unwrap_or_default()));
    request.store_content_previews = false;
    request.store_error_details = false;
    request.record_content_in_telemetry = Some(false);
    request.use_fast_model = call.feature.uses_fast_model();
    request.max_tokens = Some(call.max_tokens);
    request.temperature = call.temperature;
    request.protect_request_parameters = call.protect_request_parameters;
    let response = llm.execute_with_logging(request).await?;
    if let Some((for_rules, notes)) = call.for_rules.zip(notes) {
        for_rules
            .say_read(call.project_id, call.feature, &notes)
            .await;
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_picks_a_provider_only_by_its_id() {
        let id = Uuid::new_v4();
        assert_eq!(picked_provider(&format!(" {id} ")), Some(id));
        assert_eq!(picked_provider(""), None);
        assert_eq!(picked_provider("the fast one"), None);
        assert_eq!(
            Feature::AnalyzeIssue.label(),
            "AI Data Security Issue Analysis"
        );
        assert_eq!(
            Feature::ProposeStoreOwners.label(),
            "AI Data Security Store Owners"
        );
        assert!(Feature::ProposeStoreOwners.uses_fast_model());
        assert_eq!(
            Feature::NameIssueGroup.label(),
            "AI Data Security Issue Group Name"
        );
        assert!(Feature::NameIssueGroup.uses_fast_model());
        assert!(!Feature::AnalyzeIssue.uses_fast_model());
        assert_eq!(
            Feature::ReviewPullRequests.label(),
            "AI Data Security Pull Request Review"
        );
        assert!(!Feature::ReviewPullRequests.uses_fast_model());
        assert_eq!(
            Feature::DraftExposureAssessment.label(),
            "AI Data Security Exposure Assessment"
        );
        assert_eq!(
            Feature::DraftExposureAssessmentOnRequest.label(),
            "AI Data Security Exposure Assessment Request"
        );
        // Written on its own, it counts toward the daily budget; asked for by a person, it does not.
        assert!(ou_ai::is_autonomous_ai_feature(
            Feature::DraftExposureAssessment.label()
        ));
        assert!(!ou_ai::is_autonomous_ai_feature(
            Feature::DraftExposureAssessmentOnRequest.label()
        ));
        assert!(!Feature::DraftExposureAssessment.uses_fast_model());
        assert!(!Feature::DraftExposureAssessmentOnRequest.uses_fast_model());
    }
}
