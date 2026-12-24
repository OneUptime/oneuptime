//! Row decoders, SQL query builders, and JSON serializers for [`PgIncidentsStore`].

use super::*;
use crate::postmortem_note_action_items::is_closed_action_item;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectRow {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) enable_ai: bool,
    pub(super) ai_context: Option<String>,
    pub(super) limit_incidents_to_one_episode: bool,
    pub(super) limit_alerts_to_one_episode: bool,
    pub(super) disable_on_call_notification_fallback: bool,
    pub(super) require_phone_method_for_on_call: bool,
    pub(super) sequences: HashMap<String, (i64, Option<i64>, Option<String>)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PrivacyRow {
    pub(super) is_private: bool,
    pub(super) owner_user_ids: Vec<String>,
    pub(super) owner_team_ids: Vec<String>,
}

impl From<PrivacyRow> for PrivacyScope {
    fn from(row: PrivacyRow) -> Self {
        Self {
            is_private: row.is_private,
            owner_user_ids: row.owner_user_ids,
            owner_team_ids: row.owner_team_ids,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct IncidentRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) current_incident_state_id: String,
    pub(super) incident_severity_id: Option<String>,
    pub(super) incident_number: Option<i64>,
    pub(super) incident_number_with_prefix: Option<String>,
    pub(super) declared_at: Option<DateTime<Utc>>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) root_cause: Option<String>,
    pub(super) postmortem_note: Option<String>,
    pub(super) postmortem_attachment_ids: Vec<String>,
    pub(super) monitor_ids: Vec<String>,
    pub(super) label_ids: Vec<String>,
    pub(super) service_ids: Vec<String>,
    pub(super) status_page_ids: Vec<String>,
    pub(super) status_pages_notified_on_creation: Option<Value>,
    pub(super) privacy: PrivacyRow,
    pub(super) is_visible_on_status_page: bool,
}

/// The ids a JSON column holds as a list of strings (`statusPagesNotifiedOnCreation`):
/// anything else in it is not an id.
pub(super) fn id_list(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_lowercase))
            .collect(),
        _ => Vec::new(),
    }
}

impl From<IncidentRow> for IncidentRecord {
    fn from(row: IncidentRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            title: row.title,
            description: row.description.unwrap_or_default(),
            current_incident_state_id: row.current_incident_state_id,
            incident_severity_id: row.incident_severity_id,
            incident_number: row.incident_number.unwrap_or_default(),
            incident_number_with_prefix: row.incident_number_with_prefix.unwrap_or_default(),
            declared_at: row.declared_at,
            created_at: row.created_at,
            root_cause: row.root_cause,
            postmortem_note: row.postmortem_note.unwrap_or_default(),
            postmortem_attachment_ids: row.postmortem_attachment_ids,
            monitor_ids: row.monitor_ids,
            label_ids: row.label_ids,
            service_ids: row.service_ids,
            status_page_ids: row.status_page_ids,
            status_pages_notified_on_creation: id_list(row.status_pages_notified_on_creation),
            privacy: row.privacy.into(),
            is_visible_on_status_page: row.is_visible_on_status_page,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AlertRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) current_alert_state_id: String,
    pub(super) alert_severity_id: Option<String>,
    pub(super) alert_number: Option<i64>,
    pub(super) alert_number_with_prefix: Option<String>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) monitor_id: Option<String>,
    pub(super) label_ids: Vec<String>,
    pub(super) service_ids: Vec<String>,
    pub(super) affected_resource_id: Option<String>,
    pub(super) series_fingerprint: Option<String>,
    pub(super) privacy: PrivacyRow,
}

impl From<AlertRow> for AlertRecord {
    fn from(row: AlertRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            title: row.title,
            description: row.description.unwrap_or_default(),
            current_alert_state_id: row.current_alert_state_id,
            alert_severity_id: row.alert_severity_id,
            alert_number: row.alert_number.unwrap_or_default(),
            alert_number_with_prefix: row.alert_number_with_prefix.unwrap_or_default(),
            created_at: row.created_at,
            monitor_id: row.monitor_id,
            label_ids: row.label_ids,
            service_ids: row.service_ids,
            affected_resource_id: row.affected_resource_id,
            series_fingerprint: row.series_fingerprint,
            privacy: row.privacy.into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NoteRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) parent_id: String,
    pub(super) note: String,
    pub(super) pending_note: Option<String>,
    pub(super) attachment_ids: Vec<String>,
    pub(super) is_published: bool,
    pub(super) created_by_user_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovalStepRow {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) order: u32,
    pub(super) user_ids: Vec<String>,
    pub(super) team_ids: Vec<String>,
}

/// A note's approval as Node keeps it (`approvalStatus`, `approval`: the round it is in).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NoteApprovalRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) approval_status: String,
    pub(super) approval: Option<Value>,
}

/// One step's approval of a note in a round (`PublicNoteApprovalGiven`). One given in chat was
/// written with its time as `approvedAt`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovalGiven {
    pub(super) step_id: String,
    pub(super) user_id: String,
    #[serde(alias = "approvedAt")]
    pub(super) at: DateTime<Utc>,
    pub(super) comment: Option<String>,
}

/// A round's rejection (`PublicNoteApprovalRejection`). One made in chat was written as
/// `rejected`, with its time as `rejectedAt`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovalRejection {
    pub(super) step_id: Option<String>,
    pub(super) user_id: String,
    #[serde(alias = "rejectedAt")]
    pub(super) at: DateTime<Utc>,
    pub(super) reason: String,
}

/// A note's round (`PublicNoteApprovalRound`): what this crate reads of it.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ApprovalRound {
    pub(super) submitted_by_user_id: Option<String>,
    pub(super) approvals: Vec<ApprovalGiven>,
    #[serde(alias = "rejected")]
    pub(super) rejection: Option<ApprovalRejection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FeedRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) record_id: String,
    pub(super) feed_info_in_markdown: String,
    pub(super) user_id: Option<String>,
    pub(super) event_type: String,
    pub(super) created_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ActionItemRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) incident_id: String,
    pub(super) title: String,
    pub(super) due_date: Option<DateTime<Utc>>,
    pub(super) status: Option<String>,
}

impl From<ActionItemRow> for PostmortemActionItemRecord {
    fn from(row: ActionItemRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            incident_id: row.incident_id,
            title: row.title,
            due_date: row.due_date.map(|due| due.to_rfc3339()),
            is_completed: row.status.as_deref().is_some_and(is_closed_action_item),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct VideoCallRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) incident_id: String,
    pub(super) provider: String,
    pub(super) title: Option<String>,
    pub(super) transcript: Option<String>,
    pub(super) transcript_source: Option<String>,
    pub(super) call_summary_status: Option<String>,
    pub(super) call_summary: Option<Value>,
    pub(super) root_cause_suggestion_status: Option<String>,
    pub(super) root_cause_suggestion_reviewed_at: Option<DateTime<Utc>>,
    pub(super) root_cause_suggestion_reviewed_by_user_id: Option<String>,
    pub(super) call_summary_posts: Option<Value>,
}

/// The status of a call's summary as Node words it (`CallSummaryStatus`): none until one is
/// asked for, `Pending` while it is read.
pub(super) fn call_summary_status_text(status: CallSummaryStatus) -> Option<&'static str> {
    match status {
        CallSummaryStatus::NotStarted => None,
        CallSummaryStatus::Running => Some("Pending"),
        CallSummaryStatus::Ready => Some("Ready"),
        CallSummaryStatus::Failed => Some("Failed"),
    }
}

pub(super) fn call_summary_status_of(text: Option<&str>) -> CallSummaryStatus {
    match text {
        Some("Pending") => CallSummaryStatus::Running,
        Some("Ready") => CallSummaryStatus::Ready,
        Some("Failed") => CallSummaryStatus::Failed,
        _ => CallSummaryStatus::NotStarted,
    }
}

pub(super) fn root_cause_status_text(status: RootCauseSuggestionStatus) -> &'static str {
    match status {
        RootCauseSuggestionStatus::Suggested => "Suggested",
        RootCauseSuggestionStatus::Accepted => "Accepted",
        RootCauseSuggestionStatus::Dismissed => "Dismissed",
    }
}

pub(super) fn root_cause_status_of(text: Option<&str>) -> Option<RootCauseSuggestionStatus> {
    match text {
        Some("Suggested") => Some(RootCauseSuggestionStatus::Suggested),
        Some("Accepted") => Some(RootCauseSuggestionStatus::Accepted),
        Some("Dismissed") => Some(RootCauseSuggestionStatus::Dismissed),
        _ => None,
    }
}

/// A call's summary as Node keeps it (`CallSummary`, version 1): prefers the structured
/// transcript-cited `call.call_summary` JSON when present; falls back to legacy fields only
/// when `call.call_summary` was not provided.
pub(super) fn call_summary_json(
    call: &IncidentVideoCallRecord,
    generated_at: DateTime<Utc>,
) -> Option<Value> {
    if let Some(ref structured) = call.call_summary {
        return Some(structured.clone());
    }
    if call.call_summary_text.is_none() && call.suggested_root_cause.is_none() {
        return None;
    }
    let root_cause = match &call.suggested_root_cause {
        Some(cause) => json!({"outcome": "Suggested", "summary": cause, "citations": []}),
        None => json!({"outcome": "NotEnoughDiscussion", "citations": []}),
    };
    let findings: Vec<Value> = call
        .call_summary_text
        .iter()
        .map(|text| json!({"text": text, "citations": [], "kind": "Confirmed"}))
        .collect();
    Some(json!({
        "version": 1,
        "runId": call.id,
        "generatedAt": generated_at.to_rfc3339(),
        "rootCause": root_cause,
        "findings": findings,
        "stepsTried": [],
        "decisions": [],
        "actions": [],
        "openQuestions": [],
        "linesRead": 0,
        "partsRead": 0,
    }))
}

/// The workspaces a call's summary may be posted in (`WorkspaceType`).
pub(super) const WORKSPACE_TYPES: [&str; 4] = ["Slack", "MicrosoftTeams", "Mattermost", "Matrix"];

/// The posts a call's column keeps (`CallSummaryPosts.read`): none unless it holds a list.
pub(super) fn posts_of(posts: Option<&Value>) -> impl Iterator<Item = &Value> {
    posts
        .and_then(|posts| posts.get("posts"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// A post's messages that are messages (`readWorkspacePostedMessage`): in a workspace
/// OneUptime knows, in a channel it names.
pub(super) fn messages_of(post: &Value) -> impl Iterator<Item = &Value> {
    post.get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| {
            let text = |key: &str| message.get(key).and_then(Value::as_str);
            text("workspaceType").is_some_and(|w| WORKSPACE_TYPES.contains(&w))
                && text("channelId").is_some_and(|id| !id.is_empty())
        })
}

/// The channel a message was posted in, by its name, else its id; and whether OneUptime can
/// delete the message there, which it can only by the id the workspace gave it
/// (`WorkspacePostedMessage.messageId`).
pub(super) fn channel_of(message: &Value) -> (String, bool) {
    let text = |key: &str| {
        message
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let channel = text("channelName").or_else(|| text("channelId"));
    (
        channel.unwrap_or_default().to_string(),
        text("messageId").is_some(),
    )
}

/// The channels of a call's posts: those OneUptime can take its message back from, and
/// those where its message stays.
pub(super) fn channels_of_posts(posts: Option<&Value>) -> (Vec<String>, Vec<String>) {
    let mut posted = Vec::new();
    let mut undeletable = Vec::new();
    for message in posts_of(posts).flat_map(messages_of) {
        let (channel, deletable) = channel_of(message);
        if deletable {
            posted.push(channel);
        } else {
            undeletable.push(channel);
        }
    }
    (posted, undeletable)
}

/// The call's posts as Node keeps them (`CallSummaryPosts`), from those `stored`. This crate
/// posts in no workspace, so it only takes posts back: each message stays while the call
/// names its channel among those of its kind, and a post with no message stays while the
/// call has its transcript. None when no post is left (`CallSummaryPosts.toValue`).
pub(super) fn call_summary_posts_json(
    call: &IncidentVideoCallRecord,
    stored: Option<&Value>,
) -> Option<Value> {
    let kept = |message: &&Value| {
        let (channel, deletable) = channel_of(message);
        let named = if deletable {
            &call.posted_channel_names
        } else {
            &call.undeletable_channel_names
        };
        named.contains(&channel)
    };
    let posts: Vec<Value> = posts_of(stored)
        .filter_map(|post| {
            let had_messages = messages_of(post).next().is_some();
            let messages: Vec<Value> = messages_of(post).filter(kept).cloned().collect();
            if messages.is_empty() && (had_messages || call.transcript.is_none()) {
                return None;
            }
            let mut post = post.as_object()?.clone();
            post.insert("messages".to_string(), Value::Array(messages));
            Some(Value::Object(post))
        })
        .collect();
    (!posts.is_empty()).then(|| json!({ "posts": posts }))
}

impl From<VideoCallRow> for IncidentVideoCallRecord {
    fn from(row: VideoCallRow) -> Self {
        let summary = row.call_summary.as_ref();
        let call_summary_text = summary
            .and_then(|s| s.pointer("/findings/0/text"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let suggested_root_cause = summary
            .filter(|s| {
                s.pointer("/rootCause/outcome").and_then(Value::as_str) == Some("Suggested")
            })
            .and_then(|s| s.pointer("/rootCause/summary"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let (posted_channel_names, undeletable_channel_names) =
            channels_of_posts(row.call_summary_posts.as_ref());
        Self {
            id: row.id,
            project_id: row.project_id,
            incident_id: row.incident_id,
            provider: row.provider,
            title: row.title.unwrap_or_default(),
            transcript: row.transcript,
            transcript_source: row.transcript_source,
            call_summary_status: call_summary_status_of(row.call_summary_status.as_deref()),
            call_summary: row.call_summary,
            call_summary_text,
            suggested_root_cause,
            root_cause_suggestion_status: root_cause_status_of(
                row.root_cause_suggestion_status.as_deref(),
            ),
            root_cause_suggestion_reviewed_at: row.root_cause_suggestion_reviewed_at,
            root_cause_suggestion_reviewed_by_user_id: row
                .root_cause_suggestion_reviewed_by_user_id,
            posted_channel_names,
            undeletable_channel_names,
        }
    }
}

// ---------------------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------------------

/// The ids a join table links a record to, as a JSON list.
pub(super) fn links(table: &str, owner: &str, link: &str, alias: &str) -> String {
    format!(
        r#"COALESCE((SELECT jsonb_agg(l."{link}" ORDER BY l."{link}") FROM "{table}" l WHERE l."{owner}" = {alias}."_id"), '[]'::jsonb)"#
    )
}

/// The ids an owner table (`IncidentOwnerUser`...) names for a record, as a JSON list.
pub(super) fn owners(table: &str, owner: &str, link: &str, alias: &str) -> String {
    format!(
        r#"COALESCE((SELECT jsonb_agg(o."{link}" ORDER BY o."createdAt", o."_id") FROM "{table}" o WHERE o."{owner}" = {alias}."_id" AND o."deletedAt" IS NULL), '[]'::jsonb)"#
    )
}

pub(super) fn incident_select(filter: &str) -> String {
    format!(
        r#"SELECT jsonb_build_object(
            'id', i."_id", 'projectId', i."projectId", 'title', i."title",
            'description', i."description", 'currentIncidentStateId', i."currentIncidentStateId",
            'incidentSeverityId', i."incidentSeverityId", 'incidentNumber', i."incidentNumber",
            'incidentNumberWithPrefix', i."incidentNumberWithPrefix", 'declaredAt', i."declaredAt",
            'createdAt', i."createdAt", 'rootCause', i."rootCause", 'postmortemNote', i."postmortemNote",
            'postmortemAttachmentIds', {attachments}, 'monitorIds', {monitors},
            'labelIds', {labels}, 'serviceIds', {services}, 'statusPageIds', {pages},
            'statusPagesNotifiedOnCreation', i."statusPagesNotifiedOnCreation",
            'isVisibleOnStatusPage', i."isVisibleOnStatusPage",
            'privacy', jsonb_build_object('isPrivate', i."isPrivate", 'ownerUserIds', {users},
                'ownerTeamIds', {teams}))
        FROM "Incident" i WHERE {filter} AND i."deletedAt" IS NULL"#,
        attachments = links(
            "IncidentPostmortemAttachmentFile",
            "incidentId",
            "fileId",
            "i"
        ),
        monitors = links("IncidentMonitor", "incidentId", "monitorId", "i"),
        labels = links("IncidentLabel", "incidentId", "labelId", "i"),
        services = links("IncidentService", "incidentId", "serviceId", "i"),
        pages = links("IncidentStatusPage", "incidentId", "statusPageId", "i"),
        users = owners("IncidentOwnerUser", "incidentId", "userId", "i"),
        teams = owners("IncidentOwnerTeam", "incidentId", "teamId", "i"),
    )
}

/// The resource an alert is about, of the kinds an alert names one by (its host, network
/// device, Kubernetes cluster, Docker host or cloud resource), the first of them.
pub(super) const ALERT_RESOURCE: &str = r#"COALESCE(
    (SELECT r."hostId"::text FROM "AlertHost" r WHERE r."alertId" = a."_id" ORDER BY r."hostId" LIMIT 1),
    (SELECT r."networkDeviceId"::text FROM "AlertNetworkDevice" r WHERE r."alertId" = a."_id" ORDER BY r."networkDeviceId" LIMIT 1),
    (SELECT r."kubernetesClusterId"::text FROM "AlertKubernetesCluster" r WHERE r."alertId" = a."_id" ORDER BY r."kubernetesClusterId" LIMIT 1),
    (SELECT r."dockerHostId"::text FROM "AlertDockerHost" r WHERE r."alertId" = a."_id" ORDER BY r."dockerHostId" LIMIT 1),
    (SELECT r."cloudResourceId"::text FROM "AlertCloudResource" r WHERE r."alertId" = a."_id" ORDER BY r."cloudResourceId" LIMIT 1))"#;

pub(super) fn alert_select(filter: &str) -> String {
    format!(
        r#"SELECT jsonb_build_object(
            'id', a."_id", 'projectId', a."projectId", 'title', a."title",
            'description', a."description", 'currentAlertStateId', a."currentAlertStateId",
            'alertSeverityId', a."alertSeverityId", 'alertNumber', a."alertNumber",
            'alertNumberWithPrefix', a."alertNumberWithPrefix", 'createdAt', a."createdAt",
            'monitorId', a."monitorId", 'labelIds', {labels}, 'serviceIds', {services},
            'affectedResourceId', {ALERT_RESOURCE}, 'seriesFingerprint', a."seriesFingerprint",
            'privacy', jsonb_build_object('isPrivate', a."isPrivate", 'ownerUserIds', {users},
                'ownerTeamIds', {teams}))
        FROM "Alert" a WHERE {filter} AND a."deletedAt" IS NULL"#,
        labels = links("AlertLabel", "alertId", "labelId", "a"),
        services = links("AlertService", "alertId", "serviceId", "a"),
        users = owners("AlertOwnerUser", "alertId", "userId", "a"),
        teams = owners("AlertOwnerTeam", "alertId", "teamId", "a"),
    )
}

/// An episode as this crate reads it. Node keeps no list of the times an episode was opened
/// again: they are the times its state timeline went back to a created state after its
/// first row. An incident episode is on the status pages its incidents are on, and is never
/// flapping (Node flags flapping on alert episodes only).
pub(super) fn episode_select(kind: EpisodeKind, filter: &str) -> String {
    let t = episode_table(kind);
    let tl = timeline_table(t.timeline);
    let st = state_table(t.timeline);
    let (postmortem, visible, flapping, pages) = match kind {
        EpisodeKind::Incident => (
            r#"COALESCE(e."postmortemNote", '')"#,
            r#"e."isVisibleOnStatusPage""#,
            "false",
            r#"COALESCE((SELECT jsonb_agg(DISTINCT p."statusPageId") FROM "IncidentEpisodeMember" m
                JOIN "IncidentStatusPage" p ON p."incidentId" = m."incidentId"
                WHERE m."incidentEpisodeId" = e."_id" AND m."deletedAt" IS NULL), '[]'::jsonb)"#,
        ),
        EpisodeKind::Alert => ("''", "false", r#"e."isFlapping""#, "'[]'::jsonb"),
    };
    let kind_name = match kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    format!(
        r#"SELECT jsonb_build_object(
            'id', e."_id", 'projectId', e."projectId", 'kind', '{kind_name}', 'title', e."title",
            'description', e."description", 'titleTemplate', e."titleTemplate",
            'descriptionTemplate', e."descriptionTemplate",
            'currentStateId', e."{state}", 'groupingRuleId', e."{rule}",
            'groupingKey', e."groupingKey", 'episodeNumber', COALESCE(e."episodeNumber", 0),
            'episodeNumberWithPrefix', COALESCE(e."episodeNumberWithPrefix", ''),
            'postmortemNote', {postmortem}, 'statusPageIds', {pages},
            'isVisibleOnStatusPage', {visible}, 'createdAt', e."createdAt",
            'lastActivityAt', COALESCE(e."{last}", e."createdAt"), 'resolvedAt', e."resolvedAt",
            'reopenTimestamps', COALESCE((SELECT jsonb_agg(r."startsAt" ORDER BY r."startsAt")
                FROM "{tl_table}" r JOIN "{st_table}" s ON s."_id" = r."{tl_state}"
                WHERE r."{tl_record}" = e."_id" AND r."deletedAt" IS NULL AND s."{created}"
                AND r."startsAt" > (SELECT MIN(f."startsAt") FROM "{tl_table}" f
                    WHERE f."{tl_record}" = e."_id" AND f."deletedAt" IS NULL)), '[]'::jsonb),
            'isFlapping', {flapping},
            'privacy', jsonb_build_object('isPrivate', e."isPrivate", 'ownerUserIds', {users},
                'ownerTeamIds', {teams}))
        FROM "{table}" e WHERE {filter} AND e."deletedAt" IS NULL"#,
        state = t.state,
        rule = t.rule,
        last = t.last_added,
        table = t.table,
        tl_table = tl.table,
        tl_state = tl.state,
        tl_record = tl.record,
        st_table = st.table,
        created = st.created,
        users = owners(t.owner_users, t.member_episode, "userId", "e"),
        teams = owners(t.owner_teams, t.member_episode, "teamId", "e"),
    )
}

/// Replaces the ids a join table links a record to with `ids`.
pub(super) async fn replace_links(
    tx: &mut Transaction<'static, Postgres>,
    table: &str,
    owner: &str,
    link: &str,
    owner_id: Uuid,
    ids: &[Uuid],
) -> Result<(), DomainError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "{table}" WHERE "{owner}" = $1 AND NOT ("{link}" = ANY($2))"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("{owner}", "{link}") SELECT $1, x FROM unnest($2::uuid[]) x
           ON CONFLICT DO NOTHING"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(())
}

/// Replaces the users or teams an owner table (`IncidentOwnerUser`...) names for a record
/// with `ids`: those no longer named are deleted, as Node deletes them, and each one newly
/// named gets its row.
pub(super) async fn replace_owners(
    tx: &mut Transaction<'static, Postgres>,
    table: &str,
    owner: &str,
    link: &str,
    project_id: Uuid,
    owner_id: Uuid,
    ids: &[Uuid],
) -> Result<(), DomainError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "{table}" WHERE "{owner}" = $1 AND NOT ("{link}" = ANY($2))"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "{link}", "{owner}", "version",
               "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), $3, x.id, $1, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
           FROM unnest($2::uuid[]) WITH ORDINALITY AS x(id, n)
           WHERE NOT EXISTS (SELECT 1 FROM "{table}" o WHERE o."{owner}" = $1 AND o."{link}" = x.id
               AND o."deletedAt" IS NULL)"#
    )))
    .bind(owner_id)
    .bind(ids)
    .bind(project_id)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(())
}

/// An action item's due date as a time: an instant, or a day (its start, in UTC).
pub(super) fn due_date_of(raw: Option<&str>) -> Result<Option<DateTime<Utc>>, DomainError> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Ok(Some(at.with_timezone(&Utc)));
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|at| Some(at.and_utc()))
        .ok_or_else(|| DomainError::BadData(format!("\"{raw}\" is not a valid due date.")))
}

/// An episode's members of a kind, in the order they were added.
pub(super) fn member_select(kind: EpisodeKind, filter: &str) -> String {
    let t = episode_table(kind);
    let kind_name = match kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    let filter = filter
        .replace("{record}", t.member_record)
        .replace("{episode}", t.member_episode);
    format!(
        r#"SELECT jsonb_build_object('id', m."_id", 'projectId', m."projectId",
               'kind', '{kind_name}', 'episodeId', m."{episode}", 'recordId', m."{record}",
               'addedAt', COALESCE(m."addedAt", m."createdAt"))
           FROM "{members}" m WHERE {filter} AND m."deletedAt" IS NULL
           ORDER BY COALESCE(m."addedAt", m."createdAt"), m."_id""#,
        episode = t.member_episode,
        record = t.member_record,
        members = t.members,
    )
}

/// The project's approval steps of an event type (`PublicNoteApprovalStep`), in their order:
/// those with none last, the older first of two at one place (`Utils/ListOrder`).
pub(super) const APPROVAL_STEPS: &str = r#"SELECT jsonb_build_object('id', s."_id", 'name', s."name",
        'order', s."order",
        'userIds', COALESCE((SELECT jsonb_agg(u."userId" ORDER BY u."userId")
            FROM "PublicNoteApprovalStepUser" u WHERE u."publicNoteApprovalStepId" = s."_id"), '[]'::jsonb),
        'teamIds', COALESCE((SELECT jsonb_agg(t."teamId" ORDER BY t."teamId")
            FROM "PublicNoteApprovalStepTeam" t WHERE t."publicNoteApprovalStepId" = s."_id"), '[]'::jsonb))
    FROM "PublicNoteApprovalStep" s
    WHERE s."projectId" = $1 AND s."eventType" = $2 AND s."deletedAt" IS NULL
    ORDER BY s."order" NULLS LAST, s."createdAt", s."_id""#;

pub(super) const ACTION_ITEMS: &str = r#"SELECT jsonb_build_object('id', a."_id", 'projectId', a."projectId",
        'incidentId', a."incidentId", 'title', a."title", 'dueDate', a."dueDate",
        'status', a."status")
    FROM "IncidentPostmortemActionItem" a"#;

/// A note's approval as this crate reads it, from the round Node keeps: the approvals and
/// rejection of the round, each at the place its step has now; the step it waits for, the first
/// one in the steps' order now that has not approved it in the round (the last, asked again,
/// when every one has: `PublicNoteApproval.getPosition`); or the step that rejected it, or the
/// last one that approved a note that is approved.
pub(super) fn request_of(
    row: NoteApprovalRow,
    note_kind: NoteKind,
    steps: &[ApprovalStepRow],
    round: ApprovalRound,
) -> PublicNoteApprovalRequestRecord {
    let order_of = |step_id: &str| {
        steps
            .iter()
            .find(|step| step.id.eq_ignore_ascii_case(step_id))
            .map_or(0, |step| step.order)
    };
    let mut step_records: Vec<PublicNoteApprovalStepRecord> = round
        .approvals
        .iter()
        .map(|given| PublicNoteApprovalStepRecord {
            step_id: Some(given.step_id.to_lowercase()),
            order: order_of(&given.step_id),
            status: "Approved".to_string(),
            decided_by_user_id: Some(given.user_id.to_lowercase()),
            text: given.comment.clone(),
            decided_at: Some(given.at),
        })
        .collect();
    let status = match row.approval_status.as_str() {
        "Approved" => PublicNoteApprovalStatus::Approved,
        "Rejected" => PublicNoteApprovalStatus::Rejected,
        _ => PublicNoteApprovalStatus::PendingApproval,
    };
    let is_approved_by = |step: &&ApprovalStepRow| {
        round
            .approvals
            .iter()
            .any(|given| given.step_id.eq_ignore_ascii_case(&step.id))
    };
    let mut current_step_order = match status {
        PublicNoteApprovalStatus::Approved => steps.iter().rfind(is_approved_by),
        _ => steps.iter().find(|step| !is_approved_by(step)),
    }
    .or(steps.last())
    .map_or(0, |step| step.order);
    if let Some(rejection) = round.rejection {
        current_step_order = rejection
            .step_id
            .as_deref()
            .map_or(current_step_order, order_of);
        step_records.push(PublicNoteApprovalStepRecord {
            step_id: rejection.step_id.map(|id| id.to_lowercase()),
            order: current_step_order,
            status: "Rejected".to_string(),
            decided_by_user_id: Some(rejection.user_id.to_lowercase()),
            text: Some(rejection.reason),
            decided_at: Some(rejection.at),
        });
    }
    PublicNoteApprovalRequestRecord {
        id: row.id.clone(),
        project_id: row.project_id,
        note_kind,
        note_id: row.id,
        status,
        current_step_order,
        step_records,
        submitted_by_user_id: round.submitted_by_user_id.map(|id| id.to_lowercase()),
    }
}

/// The round a note's approval is in, as Node keeps it (`PublicNoteApprovalRound`): the
/// decisions since it was last rejected and sent again - a rejected round keeps its
/// rejection - each named by its step.
pub(super) fn round_of(req: &PublicNoteApprovalRequestRecord, steps: &[ApprovalStepRow]) -> Value {
    let records = &req.step_records;
    let last_rejection = records
        .iter()
        .rposition(|record| record.status == "Rejected");
    let round: &[PublicNoteApprovalStepRecord] = match (req.status, last_rejection) {
        (PublicNoteApprovalStatus::Rejected, Some(at)) => {
            let start = records[..at]
                .iter()
                .rposition(|record| record.status == "Rejected")
                .map_or(0, |earlier| earlier + 1);
            &records[start..=at]
        }
        (_, Some(at)) => &records[at + 1..],
        (_, None) => records,
    };
    // A decision keeps the step it names, also one that was taken out since.
    let step_of = |record: &PublicNoteApprovalStepRecord| {
        steps.iter().find(|step| match &record.step_id {
            Some(id) => step.id.eq_ignore_ascii_case(id),
            None => step.order == record.order,
        })
    };
    let step_id_of = |record: &PublicNoteApprovalStepRecord| {
        record
            .step_id
            .clone()
            .or_else(|| step_of(record).map(|step| step.id.clone()))
    };
    let approvals: Vec<Value> = round
        .iter()
        .filter(|record| record.status == "Approved")
        .map(|record| {
            json!({
                "stepId": step_id_of(record).unwrap_or_default(),
                "stepName": step_of(record).and_then(|s| s.name.clone()),
                "userId": record.decided_by_user_id.clone().unwrap_or_default(),
                "at": record.decided_at.unwrap_or_else(Utc::now).to_rfc3339(),
                "comment": record.text,
            })
        })
        .collect();
    let rejection = round
        .iter()
        .filter(|record| record.status == "Rejected")
        .map(|record| {
            json!({
                "stepId": step_id_of(record),
                "stepName": step_of(record).and_then(|s| s.name.clone()),
                "userId": record.decided_by_user_id.clone().unwrap_or_default(),
                "at": record.decided_at.unwrap_or_else(Utc::now).to_rfc3339(),
                "reason": record.text.clone().unwrap_or_default(),
            })
        })
        .next_back();
    let mut value = json!({
        "submittedByUserId": req.submitted_by_user_id.as_deref().map(str::to_lowercase),
        "isEdit": false,
        "approvals": approvals,
    });
    if let (Some(rejection), Some(object)) = (rejection, value.as_object_mut()) {
        object.insert("rejection".to_string(), rejection);
    }
    value
}

/// A monitor as this crate reads it: the status pages it is shown on, its monitor groups,
/// and the on-call policies and first severity its criteria declare incidents with.
pub(super) fn monitor_select(filter: &str) -> String {
    format!(
        r#"SELECT jsonb_build_object('id', m."_id", 'projectId', m."projectId", 'name', m."name",
               'monitorType', m."monitorType",
               'statusPageIds', COALESCE((SELECT jsonb_agg(DISTINCT r."statusPageId")
                   FROM "StatusPageResource" r WHERE r."monitorId" = m."_id"
                   AND r."deletedAt" IS NULL), '[]'::jsonb),
               'onCallPolicyIds', COALESCE((SELECT jsonb_agg(DISTINCT lower(v #>> '{{}}'))
                   FROM jsonb_path_query(COALESCE(m."monitorSteps", '{{}}'::jsonb),
                       'lax $.**.incidents[*].onCallPolicyIds[*].value') v), '[]'::jsonb),
               'defaultSeverityId', (SELECT lower(v #>> '{{}}') FROM jsonb_path_query(
                   COALESCE(m."monitorSteps", '{{}}'::jsonb),
                   'lax $.**.incidents[*].incidentSeverityId.value') v LIMIT 1),
               'monitorGroupIds', COALESCE((SELECT jsonb_agg(DISTINCT g."monitorGroupId")
                   FROM "MonitorGroupResource" g WHERE g."monitorId" = m."_id"
                   AND g."deletedAt" IS NULL), '[]'::jsonb),
               'monitorSteps', m."monitorSteps")
           FROM "Monitor" m WHERE {filter} AND m."deletedAt" IS NULL"#
    )
}

/// A monitor's criteria as Node keeps them (`MonitorSteps`), holding what this crate reads
/// of them: one step whose one criteria declares an incident with the monitor's severity and
/// on-call policies, with what Node's reader asks of a step, a criteria and an incident
/// (`MonitorCriteriaInstance.fromJSON`: its ids, how its filters combine, and its filters).
pub(super) fn monitor_steps_json(monitor: &MonitorSummary) -> Result<Value, DomainError> {
    let object_id = |id: &str| -> Result<Value, DomainError> {
        Ok(json!({"_type": "ObjectID", "value": id_to_write(id)?.to_string()}))
    };
    let policies: Vec<Value> = monitor
        .on_call_policy_ids
        .iter()
        .map(|id| object_id(id))
        .collect::<Result<_, _>>()?;
    if let Some(ref raw_steps) = monitor.monitor_steps {
        return Ok(raw_steps.clone());
    }
    let mut incident = json!({
        "id": Uuid::new_v4().to_string(),
        "title": format!("{} is offline", monitor.name),
        "description": "",
        "onCallPolicyIds": policies,
    });
    if let (Some(severity), Some(object)) = (
        monitor.default_severity_id.as_deref(),
        incident.as_object_mut(),
    ) {
        object.insert("incidentSeverityId".to_string(), object_id(severity)?);
    }
    Ok(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": Uuid::new_v4().to_string(),
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": Uuid::new_v4().to_string(),
                                    "name": "Offline",
                                    "filterCondition": "Any",
                                    "filters": [],
                                    "createIncidents": true,
                                    "incidents": [incident],
                                    "alerts": [],
                                }
                            }]
                        }
                    }
                }
            }]
        }
    }))
}
